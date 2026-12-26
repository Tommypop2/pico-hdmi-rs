//! A spinning 3D box, rendered by Rendy3D on core 0 while core 1 scans it out to
//! an Adafruit Feather RP2350's HSTX port at 640x480p60.
//!
//! Each face is a different flat colour. Double buffered, so it never tears; the
//! rotation follows the display's frame counter, so it turns at the same speed
//! however long a frame takes to render. The LED (GPIO 7) blinks once a second
//! while frames are being shown.
//!
//! Needs the Rendy3D repository checked out next to this one, as
//! `../software-renderer`.
//!
//! ```text
//! cargo build --release --example rendy3d_cube --features examples
//! probe-rs download --chip RP235x --protocol swd target/thumbv8m.main-none-eabihf/release/examples/rendy3d_cube
//! probe-rs reset --chip RP235x --protocol swd
//! ```
//!
//! Then leave the probe alone: starting or ending a probe-rs session while the
//! picture is up stops scanout until the next reset.

#![no_std]
#![no_main]

use core::f64::consts::TAU;

use embedded_hal::digital::OutputPin;
use pico_hdmi_rs::{Config, HstxPinout, StaticFramebufferPair};
use rendy3d::graphics::geometry::clipping::SutherlandHodgman;
use rendy3d::graphics::geometry::point::AbsoluteScreenCoordinate;
use rendy3d::graphics::geometry_3d::cube::Cube;
use rendy3d::graphics::geometry_3d::point::Point;
use rendy3d::graphics::interpolate::Static;
use rendy3d::graphics::pipeline::Pipeline;
use rendy3d::graphics::pipeline::back_face_culling::BackFaceCulling;
use rendy3d::graphics::target::Target;
use rendy3d::maths::geometry::bounding_area::BoundingArea2D;
use rendy3d::maths::matrices::matrix4::Matrix4;
use rendy3d::maths::vector::vector3::Vector3;
use rendy3d::render::render;
use rp235x_hal::multicore::{Multicore, Stack};
use rp235x_hal::{self as hal, Clock, entry, pac};

/// Boot ROM image definition, as every RP2350 binary needs.
#[unsafe(link_section = ".start_block")]
#[used]
pub static IMAGE_DEF: hal::block::ImageDef = hal::block::ImageDef::secure_exe();

const XOSC_CRYSTAL_FREQ: u32 = 12_000_000;

/// Time for a debug probe to detach before scanout starts; see the module docs.
const STARTUP_DELAY_MS: u32 = 2_000;

// Scaled 2x2 to 640x480, so framebuffer pixels are square on the display.
const FB_WIDTH: usize = 320;
const FB_HEIGHT: usize = 240;

/// Two 150 KiB buffers. There is no room for a depth buffer beside them, and a
/// single convex shape does not need one: back-face culling hides the far side.
static FRAMEBUFFERS: StaticFramebufferPair<{ FB_WIDTH * FB_HEIGHT }> =
    StaticFramebufferPair::new();

static mut CORE1_STACK: Stack<4096> = Stack::new();

// ---- Rendering --------------------------------------------------------------

const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 & 0xf8) << 8) | ((g as u16 & 0xfc) << 3) | (b as u16 >> 3)
}

const BACKGROUND: u16 = rgb565(0, 0, 40);

/// One colour per face, in the order `Cube` lists them (two triangles each).
const FACE_COLOURS: [u16; 6] = [
    rgb565(230, 60, 60),  // +z
    rgb565(70, 200, 90),  // +y
    rgb565(70, 120, 240), // -x
    rgb565(250, 200, 40), // +x
    rgb565(200, 80, 220), // -y
    rgb565(60, 210, 220), // -z
];

/// Display frames per full cycle of the animation: 16 s at 60 Hz.
const CYCLE_FRAMES: u32 = 960;

/// Lets Rendy3D draw into an RGB565 framebuffer.
struct Screen<'a> {
    pixels: &'a mut [u16],
    draw_colour: u16,
}

impl Target for Screen<'_> {
    type Item = u16;

    fn set(&mut self, x: usize, y: usize, value: u16) {
        self.pixels[y * FB_WIDTH + x] = value;
    }
    fn get(&self, x: usize, y: usize) -> u16 {
        self.pixels[y * FB_WIDTH + x]
    }
    fn clear(&mut self, fill: u16) {
        self.pixels.fill(fill);
    }
    fn area(&self) -> BoundingArea2D {
        BoundingArea2D::new(0, FB_WIDTH, 0, FB_HEIGHT)
    }
    fn draw_colour(&self) -> u16 {
        self.draw_colour
    }
    fn set_draw_colour(&mut self, colour: u16) {
        self.draw_colour = colour;
    }

    // No depth buffer: every pixel inside the screen passes. The default
    // `point_below_z_buffer` still rejects pixels outside it.
    fn set_depth(&mut self, _x: usize, _y: usize, _value: f32) {}
    fn get_depth(&self, _x: usize, _y: usize) -> f32 {
        f32::INFINITY
    }
    fn clear_depth(&mut self) {}
}

/// Transforms vertices by one matrix and fills each triangle with its colour.
struct FlatColour;

impl Pipeline for FlatColour {
    type VsOut = Static<u16>;
    type VsIn = Matrix4<f64>;
    type Fragment = u16;
    type Vertex = (Point, u16);
    type ClippingStrategy = SutherlandHodgman;

    fn vertex(
        &self,
        _index: usize,
        (position, colour): (Point, u16),
        transform: Matrix4<f64>,
    ) -> (Point, Static<u16>) {
        (position.apply(transform), Static::new(colour))
    }

    fn fragment(&self, _position: AbsoluteScreenCoordinate, colour: Static<u16>) -> u16 {
        colour.get()
    }

    fn backface_culling() -> BackFaceCulling {
        BackFaceCulling::CullClockwise
    }
}

fn draw_cube(pixels: &mut [u16], frame: u32) {
    let mut screen = Screen {
        pixels,
        draw_colour: 0,
    };
    screen.clear(BACKGROUND);

    // Whole turns per cycle, so the animation loops without a jump.
    let cycle = f64::from(frame % CYCLE_FRAMES) / f64::from(CYCLE_FRAMES) * TAU;
    let model = Matrix4::translation(Vector3::new(0.0, 0.0, -3.0))
        * Matrix4::rotation_y(cycle * 2.0)
        * Matrix4::rotation_x(cycle)
        * Matrix4::scale(0.6);
    let transform = Matrix4::new_perspective(1.0, 1.0, 20.0, 0.1)
        * Matrix4::scale_x(FB_HEIGHT as f64 / FB_WIDTH as f64)
        * model;

    let mesh = Cube::new(2.0)
        .into_iter()
        .enumerate()
        .map(|(i, triangle)| triangle.map_vertices(|point| (point, FACE_COLOURS[i / 2])));
    render(mesh, &mut FlatColour, &mut screen, transform);
}

// ---- Board bring-up ---------------------------------------------------------

#[entry]
fn main() -> ! {
    let mut pac = pac::Peripherals::take().unwrap();
    let core = cortex_m::Peripherals::take().unwrap();
    // A debugger reset leaves core 1 running the previous scanout loop.
    pico_hdmi_rs::force_core1_off(&mut pac.PSM);

    let mut watchdog = hal::Watchdog::new(pac.WATCHDOG);
    let mut sio = hal::Sio::new(pac.SIO);

    let clocks = pico_hdmi_rs::clocks::init_clocks_and_plls(
        XOSC_CRYSTAL_FREQ,
        pac.XOSC,
        pac.CLOCKS,
        pac.PLL_SYS,
        pac.PLL_USB,
        &mut pac.RESETS,
        &mut watchdog,
    )
    .unwrap();
    let sys_hz = clocks.system_clock.freq().to_Hz();
    cortex_m::delay::Delay::new(core.SYST, sys_hz).delay_ms(STARTUP_DELAY_MS);

    let pins = hal::gpio::Pins::new(
        pac.IO_BANK0,
        pac.PADS_BANK0,
        sio.gpio_bank0,
        &mut pac.RESETS,
    );
    let mut led = pins.gpio7.into_push_pull_output();

    let (front, back) = FRAMEBUFFERS.take().unwrap();
    // The front buffer is on screen until the first swap.
    draw_cube(front, 0);
    let (mut fb, video) = pico_hdmi_rs::init_double_buffered(
        Config::new(sys_hz).with_pinout(HstxPinout::feather_rp2350()),
        &mut pac.RESETS,
        front,
        back,
        FB_WIDTH as u16,
        FB_HEIGHT as u16,
    )
    .unwrap();

    let mut multicore = Multicore::new(&mut pac.PSM, &mut pac.PPB, &mut sio.fifo);
    // SAFETY: the only reference taken to CORE1_STACK, and `take()` hands out
    // the allocation exactly once.
    let stack = unsafe { (*core::ptr::addr_of!(CORE1_STACK)).take().unwrap() };
    multicore.cores()[1]
        .spawn(stack, move || video.run())
        .unwrap();

    loop {
        let frame = fb.frame_count();
        draw_cube(fb.as_mut_slice(), frame);
        // Shows this frame at the next vsync and waits until it is live.
        fb.swap();
        let _ = led.set_state((frame / 30 % 2 == 0).into());
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {
        cortex_m::asm::wfi();
    }
}

/// Program metadata for `picotool info`.
#[unsafe(link_section = ".bi_entries")]
#[used]
pub static PICOTOOL_ENTRIES: [hal::binary_info::EntryAddr; 3] = [
    hal::binary_info::rp_program_name!(c"pico-hdmi-rs Rendy3D cube"),
    hal::binary_info::rp_cargo_version!(),
    hal::binary_info::rp_program_build_attribute!(),
];

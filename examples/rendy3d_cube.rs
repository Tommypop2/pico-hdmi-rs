//! Double buffering: a spinning cube rendered by Rendy3D.
//!
//! For the Adafruit Feather RP2350. Needs Rendy3D at `../software-renderer`.

#![no_std]
#![no_main]

use core::f64::consts::TAU;

use panic_halt as _;
use pico_hdmi_rs::{Config, HstxPeripherals, HstxPinout, StaticFramebuffer};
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

/// Boot ROM header.
#[unsafe(link_section = ".start_block")]
#[used]
static IMAGE_DEF: hal::block::ImageDef = hal::block::ImageDef::secure_exe();

const FB_WIDTH: usize = 320;
const FB_HEIGHT: usize = 240;

// 300 KiB, leaving no room for a depth buffer. One convex shape needs only
// back-face culling.
static FRONT: StaticFramebuffer<FB_WIDTH, FB_HEIGHT> = StaticFramebuffer::new();
static BACK: StaticFramebuffer<FB_WIDTH, FB_HEIGHT> = StaticFramebuffer::new();
static CORE1_STACK: Stack<4096> = Stack::new();

#[entry]
fn main() -> ! {
    let mut pac = pac::Peripherals::take().unwrap();
    // A debugger reset leaves core 1 running.
    pico_hdmi_rs::force_core1_off(&mut pac.PSM);

    // Sets the clk_sys the video mode needs.
    let mut watchdog = hal::Watchdog::new(pac.WATCHDOG);
    let clocks = pico_hdmi_rs::clocks::init_clocks_and_plls(
        12_000_000,
        pac.XOSC,
        pac.CLOCKS,
        pac.PLL_SYS,
        pac.PLL_USB,
        &mut pac.RESETS,
        &mut watchdog,
    )
    .unwrap();

    let mut sio = hal::Sio::new(pac.SIO);
    let pins = hal::gpio::Pins::new(
        pac.IO_BANK0,
        pac.PADS_BANK0,
        sio.gpio_bank0,
        &mut pac.RESETS,
    );
    let config = Config::new(clocks.system_clock.freq().to_Hz())
        .with_pinout(HstxPinout::feather_rp2350_lanes_reversed())
        .full_range(true);
    let hstx = HstxPeripherals {
        ctrl: pac.HSTX_CTRL,
        fifo: pac.HSTX_FIFO,
        pins: (
            pins.gpio12,
            pins.gpio13,
            pins.gpio14,
            pins.gpio15,
            pins.gpio16,
            pins.gpio17,
            pins.gpio18,
            pins.gpio19,
        ),
    };
    let (mut fb, video) =
        pico_hdmi_rs::init_double_buffered(config, hstx, &mut pac.RESETS, &FRONT, &BACK).unwrap();

    // Core 1 runs scanout from here on.
    let mut multicore = Multicore::new(&mut pac.PSM, &mut pac.PPB, &mut sio.fifo);
    multicore.cores()[1]
        .spawn(CORE1_STACK.take().unwrap(), move || video.run())
        .unwrap();

    loop {
        let frame = fb.frame_count();
        draw_cube(fb.as_mut_slice(), frame);
        fb.swap();
    }
}

// ---- Rendering --------------------------------------------------------------

const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 & 0xf8) << 8) | ((g as u16 & 0xfc) << 3) | (b as u16 >> 3)
}

const BACKGROUND: u16 = rgb565(0, 0, 40);

/// One per face, in `Cube` order.
const FACE_COLOURS: [u16; 6] = [
    rgb565(230, 60, 60),  // +z
    rgb565(70, 200, 90),  // +y
    rgb565(70, 120, 240), // -x
    rgb565(250, 200, 40), // +x
    rgb565(200, 80, 220), // -y
    rgb565(60, 210, 220), // -z
];

/// Frames per animation cycle: 16 s at 60 Hz.
const CYCLE_FRAMES: u32 = 960;

/// RGB565 render target.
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

    // No depth buffer, so every pixel passes.
    fn set_depth(&mut self, _x: usize, _y: usize, _value: f32) {}
    fn get_depth(&self, _x: usize, _y: usize) -> f32 {
        f32::INFINITY
    }
    fn clear_depth(&mut self) {}
}

/// Fills each triangle with one colour.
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

    // Whole turns per cycle, so it loops smoothly.
    let cycle = f64::from(frame % CYCLE_FRAMES) / f64::from(CYCLE_FRAMES) * TAU;
    let model = Matrix4::translation(Vector3::new(0.0, 0.0, -3.0))
        * Matrix4::rotation_y(cycle * 2.0)
        * Matrix4::rotation_x(cycle)
        * Matrix4::scale(0.6);
    let transform = Matrix4::<f64>::new_perspective(1.0, 1.0, 20.0, 0.1)
        * Matrix4::scale_x(FB_HEIGHT as f64 / FB_WIDTH as f64)
        * model;

    let mesh = Cube::new(2.0)
        .into_iter()
        .enumerate()
        .map(|(i, triangle)| triangle.map_vertices(|point| (point, FACE_COLOURS[i / 2])));
    render(mesh, &mut FlatColour, &mut screen, transform);
}

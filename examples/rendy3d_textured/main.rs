//! A textured low-poly model rendered by Rendy3D, with a depth buffer.
//!
//! The vertex shader works in `f32`, which the RP2350 has hardware for.
//!
//! For the Adafruit Feather RP2350. Needs Rendy3D at `../software-renderer`.

#![no_std]
#![no_main]

mod model;

use core::f32::consts::TAU;

use model::{MESH, TEXTURE, TEXTURE_HEIGHT, TEXTURE_WIDTH, Vertex};
use panic_halt as _;
use pico_hdmi_rs::{Config, HstxPeripherals, HstxPinout, StaticFramebuffer};
use rendy3d::graphics::geometry::clipping::SutherlandHodgman;
use rendy3d::graphics::geometry::point::AbsoluteScreenCoordinate;
use rendy3d::graphics::geometry_3d::point::Point;
use rendy3d::graphics::pipeline::Pipeline;
use rendy3d::graphics::pipeline::back_face_culling::BackFaceCulling;
use rendy3d::graphics::target::Target;
use rendy3d::maths::geometry::bounding_area::BoundingArea2D;
use rendy3d::maths::geometry::triangle::Triangle;
use rendy3d::maths::matrices::matrix4::Matrix4;
use rendy3d::maths::vector::vector3::Vector3;
use rendy3d::maths::vector::vector4::Vector4;
use rendy3d::render::render;
use rp235x_hal::multicore::{Multicore, Stack};
use rp235x_hal::{self as hal, Clock, entry, pac};

/// Boot ROM header.
#[unsafe(link_section = ".start_block")]
#[used]
static IMAGE_DEF: hal::block::ImageDef = hal::block::ImageDef::secure_exe();

const FB_WIDTH: usize = 320;
const FB_HEIGHT: usize = 240;

// 300 KiB, plus 150 KiB for the depth buffer in `main`.
static FRONT: StaticFramebuffer<FB_WIDTH, FB_HEIGHT> = StaticFramebuffer::new();
static BACK: StaticFramebuffer<FB_WIDTH, FB_HEIGHT> = StaticFramebuffer::new();
static CORE1_STACK: Stack<4096> = Stack::new();

#[entry]
fn main() -> ! {
    // `entry` turns this into a `&'static mut`.
    static mut DEPTH: [u16; FB_WIDTH * FB_HEIGHT] = [0; FB_WIDTH * FB_HEIGHT];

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
        draw(fb.as_mut_slice(), DEPTH, frame);
        fb.swap();
    }
}

// ---- Rendering --------------------------------------------------------------

const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 & 0xf8) << 8) | ((g as u16 & 0xfc) << 3) | (b as u16 >> 3)
}

const SKY: u16 = rgb565(120, 180, 230);

/// Frames per turn: 16 s at 60 Hz.
const TURN_FRAMES: u32 = 960;

/// RGB565 render target with a 16-bit depth buffer. An `f32` one would not fit.
struct Screen<'a> {
    pixels: &'a mut [u16],
    depth: &'a mut [u16],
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
    // Depths run from -1 (near) to 1 (far).
    fn set_depth(&mut self, x: usize, y: usize, value: f32) {
        self.depth[y * FB_WIDTH + x] = ((value + 1.0) * 32767.5) as u16;
    }
    fn get_depth(&self, x: usize, y: usize) -> f32 {
        f32::from(self.depth[y * FB_WIDTH + x]) * (1.0 / 32767.5) - 1.0
    }
    fn clear_depth(&mut self) {
        self.depth.fill(u16::MAX);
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
}

struct Textured;

impl Pipeline for Textured {
    /// `(u / w, v / w, 1 / w)`: unlike `u` and `v`, these are linear across the
    /// screen, so the texture keeps its perspective.
    type VsOut = (f32, f32, f32);
    type VsIn = Matrix4<f32>;
    type Fragment = u16;
    type Vertex = Vertex;
    type ClippingStrategy = SutherlandHodgman;

    /// The vertex must be in front of the camera.
    fn vertex(
        &self,
        _index: usize,
        vertex: Vertex,
        transform: Matrix4<f32>,
    ) -> (Point, (f32, f32, f32)) {
        let [x, y, z] = vertex.position;
        let [u, v] = vertex.uv;
        let clip = transform * Vector4::new(x, y, z, 1.0);
        let inv_w = 1.0 / clip.w;
        let position = Point::new(
            f64::from(clip.x * inv_w),
            f64::from(clip.y * inv_w),
            f64::from(clip.z * inv_w),
        );
        (position, (u * inv_w, v * inv_w, inv_w))
    }

    fn fragment(&self, _position: AbsoluteScreenCoordinate, (u, v, inv_w): (f32, f32, f32)) -> u16 {
        let w = 1.0 / inv_w;
        let x = (u * w) as usize % TEXTURE_WIDTH;
        let y = (v * w) as usize % TEXTURE_HEIGHT;
        TEXTURE[y * TEXTURE_WIDTH + x]
    }

    fn backface_culling() -> BackFaceCulling {
        BackFaceCulling::CullClockwise
    }
}

fn draw(pixels: &mut [u16], depth: &mut [u16], frame: u32) {
    let mut screen = Screen {
        pixels,
        depth,
        draw_colour: 0,
    };
    screen.clear(SKY);
    screen.clear_depth();

    let angle = (frame % TURN_FRAMES) as f32 / TURN_FRAMES as f32 * TAU;
    // Rendy3D's `rotation_y` turns about the x axis, and `rotation_z` about y.
    let model = Matrix4::translation(Vector3::new(0.0, -0.15, -4.4))
        * Matrix4::rotation_y(0.45)
        * Matrix4::rotation_z(angle);
    let transform = Matrix4::<f32>::new_perspective(0.8, 0.8, 10.0, 1.0)
        * Matrix4::scale_x(FB_HEIGHT as f32 / FB_WIDTH as f32)
        * model;

    let mesh = MESH.iter().map(|&[a, b, c]| Triangle::new(a, b, c));
    render(mesh, &mut Textured, &mut screen, transform);
}

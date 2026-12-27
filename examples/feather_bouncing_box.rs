//! Animation with one framebuffer, drawn during vertical blanking.
//!
//! For the Adafruit Feather RP2350.

#![no_std]
#![no_main]

use panic_halt as _;
use pico_hdmi_rs::{Config, HstxPeripherals, HstxPinout, StaticFramebuffer};
use rp235x_hal::multicore::{Multicore, Stack};
use rp235x_hal::{self as hal, Clock, entry, pac};

/// Boot ROM header.
#[unsafe(link_section = ".start_block")]
#[used]
static IMAGE_DEF: hal::block::ImageDef = hal::block::ImageDef::secure_exe();

const WIDTH: usize = 320;
const HEIGHT: usize = 240;
const BOX_SIZE: u16 = 32;

// RGB565.
const BACKGROUND: u16 = 0x0008;
const BOX_COLOUR: u16 = 0xffe0;

static FRAMEBUFFER: StaticFramebuffer<WIDTH, HEIGHT> = StaticFramebuffer::new();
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
        .with_pinout(HstxPinout::feather_rp2350_lanes_reversed());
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
    let (mut fb, video) = pico_hdmi_rs::init(config, hstx, &mut pac.RESETS, &FRAMEBUFFER).unwrap();
    fb.clear(BACKGROUND);

    // Core 1 runs scanout from here on.
    let mut multicore = Multicore::new(&mut pac.PSM, &mut pac.PPB, &mut sio.fifo);
    multicore.cores()[1]
        .spawn(CORE1_STACK.take().unwrap(), move || video.run())
        .unwrap();

    let (mut x, mut y) = (40, 30);
    let (mut dx, mut dy) = (2, 1);
    loop {
        fb.wait_for_vsync();
        fb.fill_rect(x, y, BOX_SIZE, BOX_SIZE, BACKGROUND);
        (x, dx) = bounce(x, dx, WIDTH as u16 - BOX_SIZE);
        (y, dy) = bounce(y, dy, HEIGHT as u16 - BOX_SIZE);
        fb.fill_rect(x, y, BOX_SIZE, BOX_SIZE, BOX_COLOUR);
    }
}

/// Move by `step`, turning round at 0 and `max`.
fn bounce(position: u16, step: i16, max: u16) -> (u16, i16) {
    match position.checked_add_signed(step) {
        Some(next) if next <= max => (next, step),
        _ => (position, -step),
    }
}

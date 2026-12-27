//! A static picture: the least code that uses this crate.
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

// Scaled 2x2 to 640x480.
static FRAMEBUFFER: StaticFramebuffer<320, 240> = StaticFramebuffer::new();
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

    // Colours are RGB565.
    fb.clear(0x0008);
    fb.fill_rect(120, 80, 80, 80, 0xffe0);

    // Core 1 runs scanout from here on.
    let mut multicore = Multicore::new(&mut pac.PSM, &mut pac.PPB, &mut sio.fifo);
    multicore.cores()[1]
        .spawn(CORE1_STACK.take().unwrap(), move || video.run())
        .unwrap();

    loop {
        cortex_m::asm::wfi();
    }
}

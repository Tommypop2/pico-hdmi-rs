//! Hardware test, not an API example: checks scanout and the framebuffer.
//!
//! Test picture for the Adafruit Feather RP2350: a yellow square centred on dark
//! blue, with a thin white border.
//!
//! LED (GPIO 7):
//!
//! * slow blink - pass; if the screen is blank, suspect the cable or display
//! * two blinks - framebuffer contents are wrong
//! * three blinks - scanout stopped, or at the wrong rate
//! * off - setup failed
//!
//! ```text
//! cargo build --release --example scanout_test --features examples
//! probe-rs download --chip RP235x --protocol swd target/thumbv8m.main-none-eabihf/release/examples/scanout_test
//! probe-rs reset --chip RP235x --protocol swd
//! ```
//!
//! Using the probe while the test runs interrupts scanout, which can fail it.

#![no_std]
#![no_main]

use cortex_m::delay::Delay;
use embedded_hal::digital::OutputPin;
use panic_halt as _;
use pico_hdmi_rs::{
    ACTIVE_HEIGHT, Config, Framebuffer, HstxPeripherals, HstxPinout, REFRESH_MILLIHZ,
    StaticFramebuffer,
};
use rp235x_hal::multicore::{Multicore, Stack};
use rp235x_hal::{self as hal, Clock, entry, pac};

/// Boot ROM header.
#[unsafe(link_section = ".start_block")]
#[used]
static IMAGE_DEF: hal::block::ImageDef = hal::block::ImageDef::secure_exe();

const XOSC_CRYSTAL_FREQ: u32 = 12_000_000;

/// Lets a debug probe detach before scanout starts.
const STARTUP_DELAY_MS: u32 = 2_000;

// Same shape as the picture, so that the box is square in every mode.
const FB_WIDTH: u16 = 320;
const FB_HEIGHT: u16 = if ACTIVE_HEIGHT == 720 { 180 } else { 240 };

const BOX_SIZE: u16 = 80;
const BOX_X: u16 = (FB_WIDTH - BOX_SIZE) / 2;
const BOX_Y: u16 = (FB_HEIGHT - BOX_SIZE) / 2;

// RGB565.
const BACKGROUND: u16 = 0x0008;
const BORDER: u16 = 0xffff;
const BOX_COLOR: u16 = 0xffe0;

static FRAMEBUFFER: StaticFramebuffer<{ FB_WIDTH as usize }, { FB_HEIGHT as usize }> =
    StaticFramebuffer::new();

static CORE1_STACK: Stack<4096> = Stack::new();

fn draw_scene(fb: &mut Framebuffer) {
    fb.clear(BORDER);
    fb.fill_rect(1, 1, FB_WIDTH - 2, FB_HEIGHT - 2, BACKGROUND);
    fb.fill_rect(BOX_X, BOX_Y, BOX_SIZE, BOX_SIZE, BOX_COLOR);
}

/// Expected colour, worked out independently of `fill_rect`.
fn expected_pixel(x: u16, y: u16) -> u16 {
    let in_box = (BOX_X..BOX_X + BOX_SIZE).contains(&x) && (BOX_Y..BOX_Y + BOX_SIZE).contains(&y);
    if in_box {
        BOX_COLOR
    } else if x == 0 || y == 0 || x == FB_WIDTH - 1 || y == FB_HEIGHT - 1 {
        BORDER
    } else {
        BACKGROUND
    }
}

fn scene_is_correct(fb: &Framebuffer) -> bool {
    (0..FB_HEIGHT).all(|y| (0..FB_WIDTH).all(|x| fb.pixel(x, y) == Some(expected_pixel(x, y))))
}

/// Blink `count` times, pause, repeat.
fn report_failure(led: &mut impl OutputPin, delay: &mut Delay, count: u32) -> ! {
    loop {
        for _ in 0..count {
            let _ = led.set_high();
            delay.delay_ms(150);
            let _ = led.set_low();
            delay.delay_ms(250);
        }
        delay.delay_ms(1000);
    }
}

#[entry]
fn main() -> ! {
    let mut pac = pac::Peripherals::take().unwrap();
    let core = cortex_m::Peripherals::take().unwrap();
    // A debugger reset leaves core 1 running.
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
    let mut delay = Delay::new(core.SYST, sys_hz);
    delay.delay_ms(STARTUP_DELAY_MS);

    let pins = hal::gpio::Pins::new(
        pac.IO_BANK0,
        pac.PADS_BANK0,
        sio.gpio_bank0,
        &mut pac.RESETS,
    );
    let mut led = pins.gpio7.into_push_pull_output();

    let (mut fb, video) = pico_hdmi_rs::init(
        Config::new(sys_hz).with_pinout(HstxPinout::feather_rp2350_lanes_reversed()),
        HstxPeripherals {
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
        },
        &mut pac.RESETS,
        &FRAMEBUFFER,
    )
    .unwrap();

    // Draw before scanout starts, so the first frame is complete.
    draw_scene(&mut fb);

    let mut multicore = Multicore::new(&mut pac.PSM, &mut pac.PPB, &mut sio.fifo);
    multicore.cores()[1]
        .spawn(CORE1_STACK.take().unwrap(), move || video.run())
        .unwrap();

    // Check with scanout running, to catch stray writes from core 1.
    delay.delay_ms(100);
    if !scene_is_correct(&fb) {
        report_failure(&mut led, &mut delay, 2);
    }

    // Keep measuring, to catch scanout stopping later.
    loop {
        let before = fb.frame_count();
        let _ = led.set_high();
        delay.delay_ms(500);
        let _ = led.set_low();
        delay.delay_ms(500);
        let frames = fb.frame_count().wrapping_sub(before);
        if frames.abs_diff(REFRESH_MILLIHZ / 1000) > 2 {
            report_failure(&mut led, &mut delay, 3);
        }
    }
}

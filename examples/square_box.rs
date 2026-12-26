//! On-target test: one static square box, centred on a 640x480p60 picture, on an
//! Adafruit Feather RP2350.
//!
//! What you should see: a dark blue screen with a one-pixel white border (two
//! display pixels wide) and a yellow 80x80 box in the exact centre. The box must
//! look square, with no torn, shifted or repeated lines.
//!
//! What the LED (GPIO 7) says, for when there is no picture to look at:
//!
//! * slow blink (1 Hz) - the box is in the framebuffer and scanout runs at
//!   ~60 Hz, so a blank screen is a cable, sink or DDC/HPD problem.
//! * two blinks, pause - the framebuffer contents are wrong.
//! * three blinks, pause - scanout is stopped or at the wrong rate. A debug probe
//!   attaching or detaching mid-picture causes this; see below.
//! * never lights - it did not get as far as the checks.
//!
//! ```text
//! cargo build --release --example square_box --features examples
//! picotool load -u -v -x -t elf target/thumbv8m.main-none-eabihf/release/examples/square_box
//! ```
//!
//! Or with a debug probe:
//!
//! ```text
//! probe-rs download --chip RP235x --protocol swd target/thumbv8m.main-none-eabihf/release/examples/square_box
//! probe-rs reset --chip RP235x --protocol swd
//! ```
//!
//! Then leave the probe alone. Starting or ending a probe-rs session while the
//! picture is up stops the scanout DMA with a bus error, and the display goes
//! blank until the next reset. `STARTUP_DELAY_MS` lets `probe-rs reset` detach
//! before scanout begins.

#![no_std]
#![no_main]

use cortex_m::delay::Delay;
use embedded_hal::digital::OutputPin;
use pico_hdmi_rs::{Config, Framebuffer, HstxPinout, StaticFramebuffer};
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
const FB_WIDTH: u16 = 320;
const FB_HEIGHT: u16 = 240;

const BOX_SIZE: u16 = 80;
const BOX_X: u16 = (FB_WIDTH - BOX_SIZE) / 2;
const BOX_Y: u16 = (FB_HEIGHT - BOX_SIZE) / 2;

// RGB565.
const BACKGROUND: u16 = 0x0008;
const BORDER: u16 = 0xffff;
const BOX_COLOR: u16 = 0xffe0;

static FRAMEBUFFER: StaticFramebuffer<{ FB_WIDTH as usize * FB_HEIGHT as usize }> =
    StaticFramebuffer::new();

static mut CORE1_STACK: Stack<4096> = Stack::new();

fn draw_scene(fb: &mut Framebuffer) {
    fb.clear(BORDER);
    fb.fill_rect(1, 1, FB_WIDTH - 2, FB_HEIGHT - 2, BACKGROUND);
    fb.fill_rect(BOX_X, BOX_Y, BOX_SIZE, BOX_SIZE, BOX_COLOR);
}

/// The colour each pixel should have, worked out independently of `fill_rect`.
fn expected_pixel(x: u16, y: u16) -> u16 {
    let in_box =
        (BOX_X..BOX_X + BOX_SIZE).contains(&x) && (BOX_Y..BOX_Y + BOX_SIZE).contains(&y);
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

/// Blink `count` times then pause, forever.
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
    // SysTick runs from clk_sys, the same clock the pixel rate is derived from.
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
        Config::new(sys_hz).with_pinout(HstxPinout::feather_rp2350()),
        &mut pac.RESETS,
        FRAMEBUFFER.take().unwrap(),
        FB_WIDTH,
        FB_HEIGHT,
    )
    .unwrap();

    // Drawn before scanout starts, so the first frame is already complete.
    draw_scene(&mut fb);

    let mut multicore = Multicore::new(&mut pac.PSM, &mut pac.PPB, &mut sio.fifo);
    // SAFETY: the only reference taken to CORE1_STACK, and `take()` hands out
    // the allocation exactly once.
    let stack = unsafe { (*core::ptr::addr_of!(CORE1_STACK)).take().unwrap() };
    multicore.cores()[1]
        .spawn(stack, move || video.run())
        .unwrap();

    // Checked with scanout live, so stray writes from core 1 would show up too.
    delay.delay_ms(100);
    if !scene_is_correct(&fb) {
        report_failure(&mut led, &mut delay, 2);
    }

    // Re-measured every second: scanout that starts and then stops also fails.
    loop {
        let before = fb.frame_count();
        let _ = led.set_high();
        delay.delay_ms(500);
        let _ = led.set_low();
        delay.delay_ms(500);
        let frames = fb.frame_count().wrapping_sub(before);
        if !(58..=62).contains(&frames) {
            report_failure(&mut led, &mut delay, 3);
        }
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
    hal::binary_info::rp_program_name!(c"pico-hdmi-rs square box test"),
    hal::binary_info::rp_cargo_version!(),
    hal::binary_info::rp_program_build_attribute!(),
];

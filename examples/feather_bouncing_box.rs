//! 640x480p60 DVI out of an Adafruit Feather RP2350's HSTX port, with a
//! 320x240 framebuffer scaled 2x2 by the HSTX expander (zero-copy scanout).
//!
//! Core 1 runs scanout; core 0 owns the pixels and bounces a box around.
//!
//! ```text
//! cargo build --release --example feather_bouncing_box
//! picotool load -u -v -x -t elf target/thumbv8m.main-none-eabihf/release/examples/feather_bouncing_box
//! ```

#![no_std]
#![no_main]

use pico_hdmi_rs::{Config, HstxPinout, StaticFramebuffer};
use rp235x_hal::multicore::{Multicore, Stack};
use rp235x_hal::{self as hal, Clock, entry, pac};

/// Boot ROM image definition, as every RP2350 binary needs.
#[unsafe(link_section = ".start_block")]
#[used]
pub static IMAGE_DEF: hal::block::ImageDef = hal::block::ImageDef::secure_exe();

const XOSC_CRYSTAL_FREQ: u32 = 12_000_000;

const FB_WIDTH: u16 = 320;
const FB_HEIGHT: u16 = 240;

/// 320x240 RGB565 = 150 KiB, comfortably inside the RP2350's 520 KiB.
static FRAMEBUFFER: StaticFramebuffer<{ FB_WIDTH as usize * FB_HEIGHT as usize }> =
    StaticFramebuffer::new();

static mut CORE1_STACK: Stack<4096> = Stack::new();

/// RGB565 helper.
const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 & 0xf8) << 8) | ((g as u16 & 0xfc) << 3) | (b as u16 >> 3)
}

const BACKGROUND: u16 = rgb565(0, 0, 40);
const BOX_COLOR: u16 = rgb565(255, 220, 0);
const BOX_SIZE: u16 = 32;

#[entry]
fn main() -> ! {
    let mut pac = pac::Peripherals::take().unwrap();
    let mut watchdog = hal::Watchdog::new(pac.WATCHDOG);

    // 126 MHz, so the HSTX pixel clock lands on 25.2 MHz. The hal's stock
    // helper would give 150 MHz, which no HDMI timing here is derived from.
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

    let (mut fb, video) = pico_hdmi_rs::init(
        Config::new(clocks.system_clock.freq().to_Hz())
            .with_pinout(HstxPinout::feather_rp2350()),
        &mut pac.RESETS,
        FRAMEBUFFER.take().unwrap(),
        FB_WIDTH,
        FB_HEIGHT,
    )
    .unwrap();

    fb.clear(BACKGROUND);

    // Hand scanout to core 1; it never comes back.
    let mut sio = hal::Sio::new(pac.SIO);
    let mut multicore = Multicore::new(&mut pac.PSM, &mut pac.PPB, &mut sio.fifo);
    // SAFETY: the only reference taken to CORE1_STACK, and `take()` hands out
    // the allocation exactly once.
    let stack = unsafe { (*core::ptr::addr_of!(CORE1_STACK)).take().unwrap() };
    multicore.cores()[1]
        .spawn(stack, move || video.run())
        .unwrap();

    let mut x: i32 = 40;
    let mut y: i32 = 30;
    let mut dx: i32 = 2;
    let mut dy: i32 = 1;

    loop {
        // Draw between frames so an update is never split across two frames.
        fb.wait_for_vsync();

        fb.fill_rect(x as u16, y as u16, BOX_SIZE, BOX_SIZE, BACKGROUND);

        if x + dx < 0 || x + dx + BOX_SIZE as i32 > FB_WIDTH as i32 {
            dx = -dx;
        }
        if y + dy < 0 || y + dy + BOX_SIZE as i32 > FB_HEIGHT as i32 {
            dy = -dy;
        }
        x += dx;
        y += dy;

        fb.fill_rect(x as u16, y as u16, BOX_SIZE, BOX_SIZE, BOX_COLOR);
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
    hal::binary_info::rp_program_name!(c"pico-hdmi-rs bouncing box"),
    hal::binary_info::rp_cargo_version!(),
    hal::binary_info::rp_program_build_attribute!(),
];

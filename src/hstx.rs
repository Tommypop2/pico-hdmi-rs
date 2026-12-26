//! HSTX, DMA and the scanline interrupt. Ported from the DVI path of
//! [pico_hdmi](https://github.com/fliperama86/pico_hdmi)'s `video_output.c`.
//!
//! Two DMA channels chain to each other, feeding HSTX. A blanking line is one
//! transfer (commands); an active line is two (commands, then pixels). When a
//! channel finishes, the interrupt reloads it while the other runs. The deadline
//! is under 1 us at 480p60, because the HSTX FIFO soon swallows the commands.
//!
//! One wait for flash can miss it, and the display may then lose sync. So the
//! interrupt, its vector, core 1's idle loop and all DMA reads must stay in RAM,
//! and the interrupt must not panic.

use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

use cortex_m::peripheral::NVIC;
use cortex_m::peripheral::scb::SystemHandler;
use cortex_m::peripheral::syst::SystClkSource;
use rp235x_hal::dma::WriteTarget;
use rp235x_hal::gpio::bank0::{Gpio12, Gpio13, Gpio14, Gpio15, Gpio16, Gpio17, Gpio18, Gpio19};
use rp235x_hal::gpio::{
    FunctionHstx, FunctionNull, OutputDriveStrength, OutputSlewRate, Pin, PinId, PullDown,
    ValidFunction,
};
use rp235x_hal::hstx::{
    Disabled, EXPANDER_CMD_NOP as NOP, EXPANDER_CMD_RAW_REPEAT as RAW_REPEAT,
    EXPANDER_CMD_TMDS as TMDS, Hstx, HstxBitConfig,
};
use rp235x_hal::typelevel::OptionTSome;
use rp235x_hal::{self as hal, pac};

use crate::Config;
use crate::mode::{REQUIRED_SYS_CLOCK_HZ, TIMING, V_TOTAL};
use crate::pinout::HstxPinout;
use crate::scanout::{self, LINE_WORDS};

// ---- Command lists ----------------------------------------------------------

/// One pixel of blanking: sync on lane 0, idle on lanes 1 and 2.
const fn sync(v_active: bool, h_active: bool) -> u32 {
    let v = v_active == TIMING.v_sync_positive;
    let h = h_active == TIMING.h_sync_positive;
    let lane0 = match (v, h) {
        (false, false) => 0x354,
        (false, true) => 0x0ab,
        (true, false) => 0x154,
        (true, true) => 0x2ab,
    };
    lane0 | (0x354 << 10) | (0x354 << 20)
}

const fn blanking_line(v_active: bool) -> [u32; 9] {
    [
        RAW_REPEAT | TIMING.h_front_porch,
        sync(v_active, false),
        NOP,
        RAW_REPEAT | TIMING.h_sync,
        sync(v_active, true),
        NOP,
        RAW_REPEAT | (TIMING.h_back_porch + TIMING.h_active),
        sync(v_active, false),
        NOP,
    ]
}

// `.data` keeps these out of flash.
#[unsafe(link_section = ".data.pico_hdmi_rs_commands")]
static BLANK_LINE: [u32; 9] = blanking_line(false);

#[unsafe(link_section = ".data.pico_hdmi_rs_commands")]
static VSYNC_LINE: [u32; 9] = blanking_line(true);

/// An active line, up to its pixels.
#[unsafe(link_section = ".data.pico_hdmi_rs_commands")]
static ACTIVE_LINE: [u32; 9] = [
    RAW_REPEAT | TIMING.h_front_porch,
    sync(false, false),
    NOP,
    RAW_REPEAT | TIMING.h_sync,
    sync(false, true),
    NOP,
    RAW_REPEAT | TIMING.h_back_porch,
    sync(false, false),
    TMDS | TIMING.h_active,
];

// ---- State shared with the interrupt ----------------------------------------

/// Line to load next, counted from the start of blanking.
static LINE: AtomicU32 = AtomicU32::new(0);
/// Its pixels, if its commands are already loaded; otherwise null.
static PIXELS: AtomicPtr<u32> = AtomicPtr::new(ptr::null_mut());
/// Channel 1, not 0, finishes next.
static CH1_NEXT: AtomicBool = AtomicBool::new(false);

static FRAME_COUNT: AtomicU32 = AtomicU32::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);
/// The interrupt has run since [`restart_if_stalled`] last checked.
static ALIVE: AtomicBool = AtomicBool::new(false);

/// Vertical syncs since scanout started.
pub(crate) fn frame_count() -> u32 {
    FRAME_COUNT.load(Ordering::Acquire)
}

/// True once scanout has started.
pub(crate) fn is_running() -> bool {
    RUNNING.load(Ordering::Acquire)
}

pub(crate) fn in_vertical_blanking() -> bool {
    LINE.load(Ordering::Relaxed) < TIMING.v_blank()
}

// ---- Setup ------------------------------------------------------------------

/// A GPIO as `Pins::new` returns it.
type Unused<I> = Pin<I, FunctionNull, PullDown>;
type Output<I> = Pin<I, FunctionHstx, PullDown>;
type Outputs = hal::hstx::HstxPins<
    OptionTSome<Output<Gpio12>>,
    OptionTSome<Output<Gpio13>>,
    OptionTSome<Output<Gpio14>>,
    OptionTSome<Output<Gpio15>>,
    OptionTSome<Output<Gpio16>>,
    OptionTSome<Output<Gpio17>>,
    OptionTSome<Output<Gpio18>>,
    OptionTSome<Output<Gpio19>>,
>;

/// HSTX, configured but off.
pub(crate) type Configured = Hstx<Disabled, Outputs>;

/// GPIO 12-19, in order.
pub type HstxGpios = (
    Unused<Gpio12>,
    Unused<Gpio13>,
    Unused<Gpio14>,
    Unused<Gpio15>,
    Unused<Gpio16>,
    Unused<Gpio17>,
    Unused<Gpio18>,
    Unused<Gpio19>,
);

/// Hardware [`crate::init`] takes over.
pub struct HstxPeripherals {
    /// `pac.HSTX_CTRL`
    pub ctrl: pac::HSTX_CTRL,
    /// `pac.HSTX_FIFO`
    pub fifo: pac::HSTX_FIFO,
    /// GPIO 12-19; [`HstxPinout`] assigns their signals.
    pub pins: HstxGpios,
}

/// Set up everything except DMA, leaving HSTX off. Runs on core 0.
pub(crate) fn configure(
    hardware: HstxPeripherals,
    config: &Config,
    resets: &mut pac::RESETS,
) -> Configured {
    // Harmless if already released.
    resets
        .reset()
        .modify(|_, w| w.dma().clear_bit().busctrl().clear_bit());
    loop {
        let done = resets.reset_done().read();
        if done.dma().bit_is_set() && done.busctrl().bit_is_set() {
            break;
        }
    }

    // SAFETY: clk_hstx is reserved for this crate.
    let clocks = unsafe { pac::CLOCKS::steal() };
    // The mux can glitch, so stop the clock first and let it settle.
    clocks.clk_hstx_ctrl().modify(|_, w| w.enable().clear_bit());
    cortex_m::asm::delay(16);
    clocks.clk_hstx_ctrl().modify(|_, w| w.auxsrc().clk_sys());
    clocks.clk_hstx_div().write(|w| unsafe { w.int().bits(1) });
    clocks.clk_hstx_ctrl().modify(|_, w| w.enable().set_bit());

    let pins = hardware.pins;
    let pins = hal::hstx::HstxPins::new()
        .add_bit0_pin(output(pins.0))
        .add_bit1_pin(output(pins.1))
        .add_bit2_pin(output(pins.2))
        .add_bit3_pin(output(pins.3))
        .add_bit4_pin(output(pins.4))
        .add_bit5_pin(output(pins.5))
        .add_bit6_pin(output(pins.6))
        .add_bit7_pin(output(pins.7));
    let mut hstx = Hstx::new(hardware.ctrl, hardware.fifo, pins, resets);

    // Five shifts of two bits: ten bits per lane per pixel.
    hstx.configure_clk(5, 0);
    hstx.configure_shifter(2, 5);
    // Two pixels per word; one control symbol per word.
    hstx.configure_expand_shifter(16, 2, 0, 1);
    // RGB565: blue on lane 0, green on 1, red on 2. Rotations put each top bit at
    // bit 7.
    if config.full_range {
        // Use all eight bits: the low ones are the neighbouring colour's top bits.
        hstx.configure_tmds(29, 7, 3, 7, 8, 7);
    } else {
        hstx.configure_tmds(29, 4, 3, 5, 8, 4);
    }
    hstx.enable_expander();

    let pinout = &config.pinout;
    hstx.configure_bit0(signal(pinout, 12));
    hstx.configure_bit1(signal(pinout, 13));
    hstx.configure_bit2(signal(pinout, 14));
    hstx.configure_bit3(signal(pinout, 15));
    hstx.configure_bit4(signal(pinout, 16));
    hstx.configure_bit5(signal(pinout, 17));
    hstx.configure_bit6(signal(pinout, 18));
    hstx.configure_bit7(signal(pinout, 19));
    hstx
}

fn output<I>(pin: Unused<I>) -> Output<I>
where
    I: PinId + ValidFunction<FunctionHstx>,
{
    let mut pin = pin.into_function();
    if cfg!(feature = "frank-pads") {
        pin.set_slew_rate(OutputSlewRate::Slow);
        pin.set_drive_strength(OutputDriveStrength::TwoMilliAmps);
        pin.set_input_enable(false);
    } else {
        pin.set_slew_rate(OutputSlewRate::Fast);
        pin.set_drive_strength(OutputDriveStrength::TwelveMilliAmps);
    }
    pin
}

/// The signal on `gpio`. `pinout` must be valid.
fn signal(pinout: &HstxPinout, gpio: u8) -> HstxBitConfig {
    for (lane, pair) in (0u8..).zip(&pinout.data) {
        if gpio == pair.positive_gpio || gpio == pair.negative_gpio {
            // One bit per half cycle.
            return HstxBitConfig::Shift {
                sel_p: lane * 10,
                sel_n: lane * 10 + 1,
                inv: gpio == pair.negative_gpio,
            };
        }
    }
    HstxBitConfig::Clk {
        inv: gpio == pinout.clock.negative_gpio,
    }
}

/// Start scanout. Runs on core 1, which then takes the interrupts.
pub(crate) fn start(hstx: Configured) {
    // The hal cannot reload a channel per transfer, so use the registers.
    // SAFETY: these are reserved for this crate.
    let (dma, busctrl) = unsafe { (pac::DMA::steal(), pac::BUSCTRL::steal()) };
    let (fifo, _) = hstx.enable().tx_address_count();
    for ch in 0..2 {
        dma.ch(ch)
            .ch_write_addr()
            .write(|w| unsafe { w.bits(fifo) });
    }
    dma.inte0()
        .modify(|r, w| unsafe { w.bits(r.bits() | CHANNELS) });
    busctrl
        .bus_priority()
        .write(|w| w.dma_r().set_bit().dma_w().set_bit());

    // SAFETY: core 1's interrupts and SysTick are reserved for this crate.
    let mut core = unsafe { cortex_m::Peripherals::steal() };
    unsafe {
        core.NVIC.set_priority(pac::Interrupt::DMA_IRQ_0, 0);
        core.SCB.set_priority(SystemHandler::SysTick, 0xff);
    }
    restart(&dma);
    RUNNING.store(true, Ordering::Release);

    // Check for stalls every 10 ms.
    core.SYST.set_clock_source(SystClkSource::Core);
    core.SYST.set_reload(REQUIRED_SYS_CLOCK_HZ / 100);
    core.SYST.clear_current();
    core.SYST.enable_interrupt();
    core.SYST.enable_counter();
}

/// SysTick handler on core 1: restart scanout if the scanline interrupt has
/// stopped.
///
/// A debugger causes this. While it halts core 1, DMA runs on past the end of
/// RAM and stops with a bus error.
#[unsafe(link_section = ".data.pico_hdmi_rs_scanout")]
pub(crate) extern "C" fn restart_if_stalled() {
    if !ALIVE.swap(false, Ordering::Relaxed) {
        // SAFETY: channels 0 and 1 are reserved for this crate.
        let dma = unsafe { pac::DMA::steal() };
        restart(&dma);
    }
}

/// Start sending from the first line, whatever state the hardware is in.
#[inline(never)]
#[unsafe(link_section = ".data.pico_hdmi_rs_scanout")]
fn restart(dma: &pac::DMA) {
    NVIC::mask(pac::Interrupt::DMA_IRQ_0);

    // Stop DMA. Unchain and disable first, or an abort can start the other
    // channel (erratum RP2350-E5).
    for ch in 0..2 {
        let chain_to_self = (ch as u32) << 13;
        dma.ch(ch)
            .ch_al1_ctrl()
            .write(|w| unsafe { w.bits(chain_to_self) });
    }
    dma.chan_abort().write(|w| unsafe { w.bits(CHANNELS) });
    while dma.chan_abort().read().bits() & CHANNELS != 0 {}

    // Switching HSTX off empties its FIFO.
    // SAFETY: HSTX is reserved for this crate.
    let hstx = unsafe { pac::HSTX_CTRL::steal() };
    hstx.csr().modify(|_, w| w.en().clear_bit());

    LINE.store(0, Ordering::Relaxed);
    PIXELS.store(ptr::null_mut(), Ordering::Relaxed);
    CH1_NEXT.store(false, Ordering::Relaxed);
    for ch in 0..2 {
        load(dma.ch(ch), &BLANK_LINE);
        // This alias does not trigger the channel.
        dma.ch(ch)
            .ch_al1_ctrl()
            .write(|w| unsafe { w.bits(dma_ctrl(ch, SIZE_32) | CLEAR_ERRORS) });
    }
    dma.ints0().write(|w| unsafe { w.bits(CHANNELS) });
    NVIC::unpend(pac::Interrupt::DMA_IRQ_0);
    // SAFETY: the interrupt's state is ready.
    unsafe { NVIC::unmask(pac::Interrupt::DMA_IRQ_0) };

    hstx.csr().modify(|_, w| w.en().set_bit());
    dma.multi_chan_trigger().write(|w| unsafe { w.bits(0b01) });
}

/// Bit mask of the DMA channels used.
const CHANNELS: u32 = 0b11;
/// Clears a channel's read and write error flags when written to CTRL.
const CLEAR_ERRORS: u32 = 0b11 << 29;
const SIZE_16: u32 = 1;
const SIZE_32: u32 = 2;

/// CTRL for channel `ch`: memory to HSTX FIFO, then chain to the other channel.
const fn dma_ctrl(ch: usize, size: u32) -> u32 {
    const ENABLE: u32 = 1;
    const INCR_READ: u32 = 1 << 4;
    const DREQ_HSTX: u32 = 52;
    ENABLE | (size << 2) | INCR_READ | ((1 - ch as u32) << 13) | (DREQ_HSTX << 17)
}

// ---- The scanline interrupt -------------------------------------------------

#[inline(always)]
fn load(channel: &pac::dma::CH, commands: &'static [u32; 9]) {
    load_raw(channel, commands.as_ptr(), commands.len());
}

#[inline(always)]
fn load_raw(channel: &pac::dma::CH, data: *const u32, transfers: usize) {
    channel
        .ch_read_addr()
        .write(|w| unsafe { w.bits(data as u32) });
    channel
        .ch_trans_count()
        .write(|w| unsafe { w.bits(transfers as u32) });
}

/// Scanline interrupt, on core 1. Reserved: use `DMA_IRQ_1` for your own DMA.
///
/// # Safety
/// Only for the NVIC to call.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".data.pico_hdmi_rs_scanout")]
pub unsafe extern "C" fn DMA_IRQ_0() {
    // SAFETY: channels 0 and 1 are reserved for this crate.
    let dma = unsafe { pac::DMA::steal() };
    let ch = usize::from(CH1_NEXT.load(Ordering::Relaxed));
    CH1_NEXT.store(ch == 0, Ordering::Relaxed);
    let channel = dma.ch(ch);
    dma.ints0().write(|w| unsafe { w.bits(1 << ch) });

    ALIVE.store(true, Ordering::Relaxed);

    let line = LINE.load(Ordering::Relaxed);
    let pixels = PIXELS.load(Ordering::Relaxed);

    if scanout::doubles_pixels() {
        // Commands are words; these pixels are halfwords.
        let size = if pixels.is_null() { SIZE_32 } else { SIZE_16 };
        channel
            .ch_al1_ctrl()
            .write(|w| unsafe { w.bits(dma_ctrl(ch, size)) });
    }

    if !pixels.is_null() {
        load_raw(channel, pixels, LINE_WORDS);
        PIXELS.store(ptr::null_mut(), Ordering::Relaxed);
    } else if line >= TIMING.v_blank() {
        load(channel, &ACTIVE_LINE);
        // SAFETY: init called `publish`, and this is an active line.
        let pixels = unsafe { scanout::prepare_line(line - TIMING.v_blank()) };
        PIXELS.store(pixels.cast_mut(), Ordering::Relaxed);
        // Stay on this line for its pixels.
        return;
    } else if (TIMING.v_front_porch..TIMING.v_front_porch + TIMING.v_sync).contains(&line) {
        load(channel, &VSYNC_LINE);
        if line == TIMING.v_front_porch {
            FRAME_COUNT.store(
                FRAME_COUNT.load(Ordering::Relaxed).wrapping_add(1),
                Ordering::Release,
            );
            // Safe to swap: no pixels are being read.
            scanout::flip_now();
        }
    } else {
        load(channel, &BLANK_LINE);
    }

    let next = line + 1;
    LINE.store(if next == V_TOTAL { 0 } else { next }, Ordering::Relaxed);
}

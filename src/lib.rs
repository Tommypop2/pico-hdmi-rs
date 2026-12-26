#![no_std]
#![warn(missing_docs)]
#![doc = include_str!("../README.md")]

use core::sync::atomic::{AtomicBool, Ordering};

use rp235x_hal::pac;

pub mod clocks;
pub mod ffi;
mod framebuffer;
mod pinout;
mod scanout;

pub use framebuffer::{Framebuffer, StaticFramebuffer, StaticFramebufferPair};
pub use pinout::{HstxPair, HstxPinout};
pub use scanout::Scanout;

include!(concat!(env!("OUT_DIR"), "/mode_consts.rs"));

/// DMA channels pico_hdmi claims for the HSTX command/pixel chain. An
/// application must not hand these to `rp235x_hal::dma`.
pub const DMA_CHANNELS_USED: [u8; 2] = [0, 1];

/// Force core 1 into reset. **Call this first in `main`, before anything else.**
///
/// A debugger's "reset" resets core 0 only. Core 1 keeps executing the *previous*
/// firmware - and since this crate parks core 1 in a scanout loop that never
/// returns, that is exactly what it will be doing. Core 0 then restarts and
/// re-initialises `.bss` and `.data` underneath it, so core 1 runs off
/// into garbage and scribbles over RAM. The usual symptom is a baffling panic or
/// hard fault on core 0 long before it ever launches core 1 - for instance
/// defmt's "logger taken reentrantly", because its state got trampled.
///
/// Harmless on a cold boot, where core 1 is already held in reset.
///
/// ```ignore
/// let mut pac = pac::Peripherals::take().unwrap();
/// pico_hdmi_rs::force_core1_off(&mut pac.PSM);   // before the first log
/// ```
pub fn force_core1_off(psm: &mut pac::PSM) {
    psm.frce_off().modify(|_, w| w.proc1().set_bit());
    while !psm.frce_off().read().proc1().bit_is_set() {
        core::hint::spin_loop();
    }
    psm.frce_off().modify(|_, w| w.proc1().clear_bit());
}

/// Everything that can go wrong bringing scanout up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[non_exhaustive]
pub enum Error {
    /// [`init`] has already run. Scanout owns global state; there is one of it.
    AlreadyInitialized,
    /// The slice length does not match `width * height`.
    FrameBufferSize {
        /// Pixels implied by the dimensions passed to [`init`].
        expected: usize,
        /// Pixels actually supplied.
        got: usize,
    },
    /// Zero-sized framebuffers, or an odd width. Two RGB565 pixels share one
    /// 32-bit DMA word, so rows must contain an even number of pixels.
    BadDimensions {
        /// Requested width.
        width: u16,
        /// Requested height.
        height: u16,
    },
    /// The framebuffer must start on a 4-byte boundary. Use
    /// [`StaticFramebuffer`], which guarantees it.
    Misaligned,
    /// The framebuffer width does not divide [`ACTIVE_WIDTH`] exactly, or the
    /// height does not divide [`ACTIVE_HEIGHT`] exactly.
    NotAnIntegerScale {
        /// Active pixels/lines the timing produces.
        active: u32,
        /// Framebuffer pixels/lines offered.
        framebuffer: u32,
    },
    /// The horizontal scale factor is neither 1 nor even. Odd factors above 1
    /// would straddle the two-pixels-per-word packing.
    UnsupportedScale {
        /// The offending factor.
        scale_x: u32,
    },
    /// `clk_sys` is not the frequency this timing was derived from. Set
    /// [`Config::allow_clock_mismatch`] to proceed anyway.
    ClockMismatch {
        /// What [`REQUIRED_SYS_CLOCK_HZ`] says.
        expected: u32,
        /// What was passed to [`Config::new`].
        got: u32,
    },
    /// The pinout does not use each of GPIO 12-19 exactly once.
    InvalidPinout,
    /// The C library refused the pinout, which it does if HSTX output has
    /// already started.
    PinoutRejected,
}

/// Scanout configuration.
///
/// Start from [`Config::new`] and adjust with the builder methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Current `clk_sys` frequency, e.g.
    /// `clocks.system_clock.freq().to_Hz()`. Checked against
    /// [`REQUIRED_SYS_CLOCK_HZ`], because the pixel clock is derived from it.
    pub sys_clock_hz: u32,
    /// GPIO assignment for the four HSTX pairs.
    pub pinout: HstxPinout,
    /// Send no HDMI data islands at all. Defaults to `true`: this crate
    /// provides no audio source. Clear it if you intend to feed
    /// [`ffi::hstx_di_queue_init`] and friends yourself.
    pub dvi_mode: bool,
    /// Audio sample rate to advertise, when `dvi_mode` is false.
    pub audio_sample_rate: Option<u32>,
    /// Proceed even if `sys_clock_hz` disagrees with [`REQUIRED_SYS_CLOCK_HZ`].
    /// The picture will be off-spec; some sinks tolerate it.
    pub allow_clock_mismatch: bool,
    /// Opt in to the zero-copy [`Scanout::DirectPixelDoubled`] path, where the DMA reads
    /// framebuffer rows directly and the HSTX expander doubles each pixel, so
    /// the scanline interrupt does no per-line copying.
    ///
    /// Only affects half-width framebuffers.
    /// A full-width framebuffer gets [`Scanout::Direct`] automatically, since
    /// that needs no special hardware behaviour and is verified working.
    ///
    /// Off by default, and deliberately so: it relies on upstream's native-pixel
    /// mode, where the active-data DMA issues 16-bit transfers that the hardware
    /// is expected to replicate into pixel pairs. On an Adafruit Feather RP2350
    /// that produced no picture; the cause has not been established.
    ///
    /// Requires the `precomposed` feature, DVI mode, and a framebuffer exactly
    /// half the active width; otherwise it is ignored.
    pub zero_copy: bool,
}

impl Config {
    /// Defaults: DVI signalling, the pico-sdk stock pinout, no audio.
    pub const fn new(sys_clock_hz: u32) -> Self {
        Self {
            sys_clock_hz,
            pinout: HstxPinout::pico_sdk_default(),
            dvi_mode: true,
            audio_sample_rate: None,
            allow_clock_mismatch: false,
            zero_copy: false,
        }
    }

    /// Set the HSTX pin assignment, e.g. [`HstxPinout::feather_rp2350`].
    pub const fn with_pinout(mut self, pinout: HstxPinout) -> Self {
        self.pinout = pinout;
        self
    }

    /// Choose DVI signalling (`true`, the default) or HDMI signalling
    /// (`false`).
    ///
    /// HDMI mode transmits data islands, including the AVI InfoFrame that
    /// declares the format's CEA VIC - VIC 1 for 640x480p60.
    ///
    /// With HDMI mode on and no audio queued, silence is transmitted, and the
    /// zero-copy [`Scanout::Direct`] path becomes unavailable because active
    /// lines then have to be composed per line.
    pub const fn dvi_mode(mut self, dvi: bool) -> Self {
        self.dvi_mode = dvi;
        self
    }

    /// Enable HDMI signalling (data islands) at the given audio sample rate.
    ///
    /// The audio queue is yours to feed from core 0 - see the
    /// `hstx_di_queue_*` and `hstx_packet_*` entry points in [`ffi`]. With HDMI
    /// mode on, the zero-copy [`Scanout::Direct`] path is unavailable, because
    /// active lines then have to be composed per line.
    pub const fn with_hdmi_audio(mut self, sample_rate: u32) -> Self {
        self.dvi_mode = false;
        self.audio_sample_rate = Some(sample_rate);
        self
    }

    /// See [`Config::allow_clock_mismatch`].
    pub const fn allow_clock_mismatch(mut self, allow: bool) -> Self {
        self.allow_clock_mismatch = allow;
        self
    }

    /// See [`Config::zero_copy`]. Experimental; verify the frame rate.
    pub const fn zero_copy(mut self, enable: bool) -> Self {
        self.zero_copy = enable;
        self
    }
}

/// Permission to run the scanout loop on core 1, handed over by [`init`].
///
/// Move it into the core-1 entry closure and call [`VideoCore1::run`].
pub struct VideoCore1 {
    _private: (),
}

// SAFETY: the whole point is to move this to the other core. It carries no
// data, and `run` is the only thing you can do with it.
unsafe impl Send for VideoCore1 {}

impl VideoCore1 {
    /// Enter pico_hdmi's core-1 loop: configure HSTX, the pins, both DMA
    /// channels and the per-scanline interrupt, then service scanout forever.
    ///
    /// Never returns. Nothing else may run on core 1 afterwards.
    pub fn run(self) -> ! {
        // SAFETY: `init` completed (this token cannot exist otherwise), and the
        // token is consumed so this can only happen once.
        unsafe { ffi::video_output_core1_run() }
    }
}

static INITIALIZED: AtomicBool = AtomicBool::new(false);

/// Bring up HDMI/DVI scanout over a framebuffer you own.
///
/// Call this on core 0, before launching core 1. `framebuffer` must hold
/// exactly `width * height` RGB565 pixels; both dimensions have to divide the
/// active geometry ([`ACTIVE_WIDTH`], [`ACTIVE_HEIGHT`]) by an integer factor,
/// and the width must be even.
///
/// Returns the core-0 [`Framebuffer`] handle and the [`VideoCore1`] token.
///
/// HSTX, DMA, BUSCTRL and the GPIO banks are released from reset here - which
/// is why `resets` is required. Every RP2350 block powers up held in reset, and
/// unlike the pico-sdk runtime, `rp235x-hal` only releases the ones whose
/// drivers you construct; touching a block still in reset is a bus fault.
/// Blocks already up are left alone.
///
/// Because of that, call `DMA::split()` *before* `init` if the application also
/// wants hal DMA channels: `split` resets the whole DMA block, which would wipe
/// pico_hdmi's channels [`DMA_CHANNELS_USED`].
///
/// ```ignore
/// static FB: StaticFramebuffer<{ 320 * 240 }> = StaticFramebuffer::new();
///
/// let (mut fb, video) = pico_hdmi_rs::init(
///     Config::new(clocks.system_clock.freq().to_Hz())
///         .with_pinout(HstxPinout::feather_rp2350()),
///     &mut pac.RESETS,
///     FB.take().unwrap(),
///     320,
///     240,
/// )?;
/// ```
pub fn init(
    config: Config,
    resets: &mut pac::RESETS,
    framebuffer: &'static mut [u16],
    width: u16,
    height: u16,
) -> Result<(Framebuffer, VideoCore1), Error> {
    init_inner(config, resets, framebuffer, None, width, height)
}

/// Bring up scanout with two framebuffers, so nothing ever tears.
///
/// Core 0 draws into the back buffer while core 1 scans out the front one;
/// [`Framebuffer::swap`] exchanges them, which the vsync interrupt applies
/// between frames. `swap` also blocks until the exchange happens, pacing the
/// render loop to the refresh rate.
///
/// Both slices must be the same size and satisfy everything [`init`] requires.
/// Two buffers cost twice the RAM: 300 KiB for a 320x240 pair, out of 520 KiB.
///
/// ```ignore
/// static FB: StaticFramebufferPair<{ 320 * 240 }> = StaticFramebufferPair::new();
/// let (front, back) = FB.take().unwrap();
///
/// let (mut fb, video) = pico_hdmi_rs::init_double_buffered(
///     Config::new(clocks.system_clock.freq().to_Hz())
///         .with_pinout(HstxPinout::feather_rp2350()),
///     &mut pac.RESETS,
///     front,
///     back,
///     320,
///     240,
/// )?;
/// // ... launch core 1 ...
/// loop {
///     fb.clear(0x0010);
///     fb.fill_rect(x, y, 32, 32, 0xffe0);
///     fb.swap(); // shows this frame, blocks until it is live
/// }
/// ```
pub fn init_double_buffered(
    config: Config,
    resets: &mut pac::RESETS,
    front: &'static mut [u16],
    back: &'static mut [u16],
    width: u16,
    height: u16,
) -> Result<(Framebuffer, VideoCore1), Error> {
    init_inner(config, resets, front, Some(back), width, height)
}

fn init_inner(
    config: Config,
    resets: &mut pac::RESETS,
    framebuffer: &'static mut [u16],
    back: Option<&'static mut [u16]>,
    width: u16,
    height: u16,
) -> Result<(Framebuffer, VideoCore1), Error> {
    // Validate before claiming the one-shot flag, so a caller that fixes a bad
    // framebuffer or clock and calls again gets a real attempt rather than
    // `AlreadyInitialized`.
    let scanout = validate(&config, framebuffer, width, height)?;
    if let Some(back) = back.as_deref() {
        // The back buffer has to satisfy everything the front one does, since
        // they exchange roles on every swap.
        validate(&config, back, width, height)?;
    }

    if INITIALIZED.swap(true, Ordering::AcqRel) {
        return Err(Error::AlreadyInitialized);
    }

    // Front buffer: what core 1 starts scanning out. Back buffer, when present:
    // what core 0 draws into first.
    let front_ptr = framebuffer.as_mut_ptr();
    let double_buffered = back.is_some();
    let fb_ptr = match back {
        Some(back) => back.as_mut_ptr(),
        None => front_ptr,
    };

    // Borrowed to prove no hal driver is mid-reconfiguration; the individual
    // bits belong to no rp235x-hal driver we can go through, so the shim pokes
    // RESETS directly.
    let _ = resets;

    // SAFETY: single-threaded here - core 1 is not running yet - and the order
    // below is the one upstream's examples use: clocks known, queue ready,
    // mode/pins chosen, then init, then callbacks.
    unsafe {
        ffi::pico_hdmi_rs_unreset_blocks();
        ffi::pico_hdmi_rs_set_clock_hz(ffi::clock_num::CLK_SYS, config.sys_clock_hz);

        ffi::hstx_di_queue_init();
        ffi::video_output_set_dvi_mode(config.dvi_mode);

        if !ffi::video_output_set_hstx_pinout(&config.pinout) {
            INITIALIZED.store(false, Ordering::Release);
            return Err(Error::PinoutRejected);
        }

        // Configures clk_hstx from clk_sys and builds the command lists.
        ffi::video_output_init(width, height);

        // Also sets the queue's sample rate and per-line audio pacing.
        if let Some(rate) = config.audio_sample_rate {
            ffi::pico_hdmi_set_audio_sample_rate(rate);
        }

        scanout::publish(
            front_ptr,
            u32::from(width),
            scanout.scale_x(),
            scanout.scale_y(),
        );

        match scanout {
            Scanout::Direct { .. } => {
                // Rows are already the exact packed-pixel payload, so the DMA
                // reads them as-is with 32-bit transfers.
                ffi::video_output_set_scanline_pointer_callback(Some(scanout::scanline_pointer_cb));
            }
            Scanout::DirectPixelDoubled { .. } => {
                // Only exists in `precomposed` builds, the only ones where
                // `validate` chooses this mode.
                #[cfg(feature = "precomposed")]
                ffi::video_output_set_native_pixel_mode(true);
                ffi::video_output_set_scanline_pointer_callback(Some(scanout::scanline_pointer_cb));
            }
            Scanout::Blit { .. } => {
                ffi::video_output_set_scanline_callback(Some(scanout::scanline_fill_cb));
            }
        }

        // Performs the buffer exchange where no active line is mid-fetch.
        ffi::video_output_set_vsync_callback(Some(scanout::vsync_cb));
    }

    Ok((
        Framebuffer::new(fb_ptr, width, height, scanout, double_buffered),
        VideoCore1 { _private: () },
    ))
}

/// Check the framebuffer against the compiled-in timing and pick a scanout
/// strategy.
fn validate(
    config: &Config,
    framebuffer: &[u16],
    width: u16,
    height: u16,
) -> Result<Scanout, Error> {
    if !config.allow_clock_mismatch && config.sys_clock_hz != REQUIRED_SYS_CLOCK_HZ {
        return Err(Error::ClockMismatch {
            expected: REQUIRED_SYS_CLOCK_HZ,
            got: config.sys_clock_hz,
        });
    }
    if !config.pinout.is_valid() {
        return Err(Error::InvalidPinout);
    }
    if width == 0 || height == 0 || !width.is_multiple_of(2) {
        return Err(Error::BadDimensions { width, height });
    }

    let expected = width as usize * height as usize;
    if framebuffer.len() != expected {
        return Err(Error::FrameBufferSize {
            expected,
            got: framebuffer.len(),
        });
    }
    if !framebuffer.as_ptr().cast::<u32>().is_aligned() {
        return Err(Error::Misaligned);
    }

    let (w, h) = (u32::from(width), u32::from(height));
    if !ACTIVE_WIDTH.is_multiple_of(w) {
        return Err(Error::NotAnIntegerScale {
            active: ACTIVE_WIDTH,
            framebuffer: w,
        });
    }
    if !ACTIVE_HEIGHT.is_multiple_of(h) {
        return Err(Error::NotAnIntegerScale {
            active: ACTIVE_HEIGHT,
            framebuffer: h,
        });
    }

    let scale_x = ACTIVE_WIDTH / w;
    let scale_y = ACTIVE_HEIGHT / h;
    if scale_x != 1 && !scale_x.is_multiple_of(2) {
        return Err(Error::UnsupportedScale { scale_x });
    }

    // A full-width framebuffer skips per-line work entirely: the row is already
    // the payload the DMA wants, so the interrupt just returns its address and
    // cannot overrun its deadline. Verified working on an Adafruit Feather
    // RP2350, and preferred whenever the geometry allows it.
    if scale_x == 1 {
        return Ok(Scanout::Direct { scale_y });
    }

    // Half-width framebuffers can still avoid the copy, but only via hardware
    // pixel doubling: `precomposed`, DVI mode, and 16-bit active-data
    // transfers. Opt-in, because that replication is unverified - see
    // `Config::zero_copy`.
    if config.zero_copy && PRECOMPOSED && config.dvi_mode && scale_x == 2 {
        return Ok(Scanout::DirectPixelDoubled { scale_y });
    }

    Ok(Scanout::Blit { scale_x, scale_y })
}

/// DMA interrupt for the scanline chain.
///
/// pico_hdmi installs its handler through the SDK's `irq_set_exclusive_handler`,
/// which in a Rust program has no RAM vector table to patch; the shim records
/// the pointer and this entry - the real `DMA_IRQ_0` vector, owned by
/// cortex-m-rt - dispatches to it.
///
/// Consequence: an application using this crate must not define its own
/// `DMA_IRQ_0` handler (the link would fail with a duplicate symbol) and should
/// use `DMA_IRQ_1` for its own DMA work.
///
/// # Safety
/// Never call this from software; it exists for the NVIC to vector into.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".data.pico_hdmi_rs_scanout")]
pub unsafe extern "C" fn DMA_IRQ_0() {
    // SAFETY: dispatches the handler pico_hdmi installed on core 1; a no-op
    // before it has.
    unsafe { ffi::pico_hdmi_rs_dispatch_dma_irq_0() }
}

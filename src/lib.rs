#![no_std]
#![warn(missing_docs)]
#![doc = include_str!("../README.md")]

use rp235x_hal::pac;

pub mod clocks;
mod core1;
mod framebuffer;
mod hstx;
mod mode;
mod pinout;
mod scanout;

pub use core1::force_core1_off;
pub use framebuffer::{Framebuffer, StaticFramebuffer};
pub use hstx::{HstxGpios, HstxPeripherals};
pub use mode::{
    ACTIVE_HEIGHT, ACTIVE_WIDTH, LOGICAL_WIDTH, MODE_NAME, MODE_PIXEL_REPEAT, REFRESH_MILLIHZ,
    REQUIRED_SYS_CLOCK_HZ, V_TOTAL,
};
pub use pinout::{HstxPair, HstxPinout};
pub use scanout::Scanout;

/// DMA channels reserved by this crate.
pub const DMA_CHANNELS_USED: [u8; 2] = [0, 1];

/// Why [`init`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[non_exhaustive]
pub enum Error {
    /// `clk_sys` is wrong for this mode. See [`Config::allow_clock_mismatch`].
    ClockMismatch {
        /// [`REQUIRED_SYS_CLOCK_HZ`].
        expected: u32,
        /// Value given to [`Config::new`].
        got: u32,
    },
    /// The pinout does not use each of GPIO 12-19 exactly once.
    InvalidPinout,
    /// A [`StaticFramebuffer`] is already in use.
    FramebufferTaken,
}

/// Scanout configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    sys_clock_hz: u32,
    pinout: HstxPinout,
    allow_clock_mismatch: bool,
    zero_copy: bool,
    full_range: bool,
}

impl Config {
    /// `sys_clock_hz` is the current `clk_sys`, which must equal
    /// [`REQUIRED_SYS_CLOCK_HZ`]. The pinout is
    /// [`HstxPinout::pico_sdk_default`].
    pub const fn new(sys_clock_hz: u32) -> Self {
        Self {
            sys_clock_hz,
            pinout: HstxPinout::pico_sdk_default(),
            allow_clock_mismatch: false,
            zero_copy: false,
            full_range: false,
        }
    }

    /// Set the HSTX pin assignment.
    pub const fn with_pinout(mut self, pinout: HstxPinout) -> Self {
        self.pinout = pinout;
        self
    }

    /// Accept any `clk_sys`. The picture will be off-spec.
    pub const fn allow_clock_mismatch(mut self, allow: bool) -> Self {
        self.allow_clock_mismatch = allow;
        self
    }

    /// Use [`Scanout::DirectPixelDoubled`] when the horizontal scale is 2.
    pub const fn zero_copy(mut self, enable: bool) -> Self {
        self.zero_copy = enable;
        self
    }

    /// Send white as `FFFFFF`, not `F8FCF8`. Costs no memory or CPU time.
    ///
    /// Each colour's missing low bits are copied from its neighbour in the
    /// RGB565 pixel. Greys come out exact; other colours can be off by up to 7 in
    /// 255.
    pub const fn full_range(mut self, enable: bool) -> Self {
        self.full_range = enable;
        self
    }
}

/// Core 1's half of the driver. Move it there and call [`VideoCore1::run`].
pub struct VideoCore1 {
    hstx: hstx::Configured,
}

impl VideoCore1 {
    /// Run scanout for ever. Core 1 can do nothing else.
    pub fn run(self) -> ! {
        core1::use_ram_vectors(hstx::restart_if_stalled);
        hstx::start(self.hstx);
        core1::idle()
    }
}

/// Set up scanout of one RGB565 framebuffer. Call on core 0, before starting
/// core 1.
///
/// `W` must be even. `W` and `H` must divide [`ACTIVE_WIDTH`] and
/// [`ACTIVE_HEIGHT`] exactly, with a horizontal scale of 1 or an even number.
/// Other sizes do not compile.
///
/// Switches `clk_hstx` to `clk_sys`. Call the hal's `DMA::split()` before this,
/// not after: it resets every DMA channel.
pub fn init<const W: usize, const H: usize>(
    config: Config,
    hardware: HstxPeripherals,
    resets: &mut pac::RESETS,
    framebuffer: &'static StaticFramebuffer<W, H>,
) -> Result<(Framebuffer, VideoCore1), Error> {
    init_inner(config, hardware, resets, framebuffer, None)
}

/// As [`init`], with two framebuffers to prevent tearing.
///
/// Draw a frame, then show it with [`Framebuffer::swap`]. `front` is on screen
/// until the first swap.
pub fn init_double_buffered<const W: usize, const H: usize>(
    config: Config,
    hardware: HstxPeripherals,
    resets: &mut pac::RESETS,
    front: &'static StaticFramebuffer<W, H>,
    back: &'static StaticFramebuffer<W, H>,
) -> Result<(Framebuffer, VideoCore1), Error> {
    init_inner(config, hardware, resets, front, Some(back))
}

fn init_inner<const W: usize, const H: usize>(
    config: Config,
    hardware: HstxPeripherals,
    resets: &mut pac::RESETS,
    front: &'static StaticFramebuffer<W, H>,
    back: Option<&'static StaticFramebuffer<W, H>>,
) -> Result<(Framebuffer, VideoCore1), Error> {
    let (scale_x, scale_y) = const { scale(W as u32, H as u32) };

    if !config.allow_clock_mismatch && config.sys_clock_hz != REQUIRED_SYS_CLOCK_HZ {
        return Err(Error::ClockMismatch {
            expected: REQUIRED_SYS_CLOCK_HZ,
            got: config.sys_clock_hz,
        });
    }
    if !config.pinout.is_valid() {
        return Err(Error::InvalidPinout);
    }

    let front = front.take()?;
    let back = back.map(StaticFramebuffer::take).transpose()?;

    let scanout = match scale_x {
        1 => Scanout::Direct { scale_y },
        2 if config.zero_copy => Scanout::DirectPixelDoubled { scale_y },
        _ => Scanout::Blit { scale_x, scale_y },
    };
    let hstx = hstx::configure(hardware, &config, resets);
    scanout::publish(front, W as u32, scanout);

    let framebuffer = Framebuffer::new(
        back.unwrap_or(front),
        W as u16,
        H as u16,
        scanout,
        back.is_some(),
    );
    Ok((framebuffer, VideoCore1 { hstx }))
}

/// Horizontal and vertical scale. Panics if the size does not fit the mode.
const fn scale(width: u32, height: u32) -> (u32, u32) {
    assert!(width > 0 && height > 0, "framebuffer is empty");
    assert!(width.is_multiple_of(2), "framebuffer width must be even");
    assert!(
        ACTIVE_WIDTH.is_multiple_of(width),
        "framebuffer width must divide ACTIVE_WIDTH"
    );
    assert!(
        ACTIVE_HEIGHT.is_multiple_of(height),
        "framebuffer height must divide ACTIVE_HEIGHT"
    );
    let scale_x = ACTIVE_WIDTH / width;
    assert!(
        scale_x == 1 || scale_x.is_multiple_of(2),
        "horizontal scale must be 1 or even"
    );
    (scale_x, ACTIVE_HEIGHT / height)
}

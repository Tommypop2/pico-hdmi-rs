//! The bridge between the core-0 framebuffer and pico_hdmi's per-scanline
//! interrupt on core 1.
//!
//! Three strategies, picked by [`crate::init`]:
//!
//! * [`Scanout::Direct`] - the framebuffer is already the full active width, so
//!   the pointer callback hands the DMA the row address and the interrupt does
//!   no per-line work at all.
//! * [`Scanout::DirectPixelDoubled`] - half-width framebuffer, 16-bit transfers,
//!   the HSTX expander doubles each pixel. Also copy-free, but depends on
//!   hardware halfword replication; opt in with [`crate::Config::zero_copy`].
//! * [`Scanout::Blit`] - the fill callback expands one framebuffer row into
//!   pico_hdmi's line buffer, replicating pixels. Works for any supported scale.
//!
//! The hot paths run inside the highest-priority interrupt on core 1 against a
//! hard per-line deadline (~6.3 us of blanking at 480p60), so they must never
//! touch XIP flash - not the code, and not a call out to `memcpy`. They live in
//! `.data`, which cortex-m-rt copies to RAM at startup.

use core::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

/// How pixels reach the HSTX FIFO.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Scanout {
    /// DMA reads framebuffer rows directly with ordinary 32-bit transfers,
    /// because the framebuffer is already the full active width. The scanline
    /// interrupt does no per-line work at all - it only returns a pointer - so
    /// it cannot overrun its deadline and underrun the HSTX FIFO.
    ///
    /// Requires `scale_x == 1`, i.e. a framebuffer as wide as [`crate::ACTIVE_WIDTH`].
    Direct {
        /// Vertical replication factor.
        scale_y: u32,
    },
    /// As [`Scanout::Direct`], but the DMA issues 16-bit transfers and the HSTX
    /// expander doubles each pixel, halving the framebuffer width needed.
    ///
    /// Experimental: opt in with [`crate::Config::zero_copy`]. Relies on the
    /// hardware replicating a halfword write into a pixel pair, and switches the
    /// channel's transfer size per post, which leaves less timing margin.
    DirectPixelDoubled {
        /// Vertical replication factor.
        scale_y: u32,
    },
    /// The framebuffer row is expanded into the library's line buffer.
    Blit {
        /// Horizontal replication factor (1, or any even number).
        scale_x: u32,
        /// Vertical replication factor.
        scale_y: u32,
    },
}

impl Scanout {
    /// Horizontal scale from framebuffer pixels to displayed pixels.
    pub const fn scale_x(&self) -> u32 {
        match self {
            Scanout::Direct { .. } => 1,
            Scanout::DirectPixelDoubled { .. } => 2,
            Scanout::Blit { scale_x, .. } => *scale_x,
        }
    }

    /// Vertical scale from framebuffer rows to displayed lines.
    pub const fn scale_y(&self) -> u32 {
        match self {
            Scanout::Direct { scale_y }
            | Scanout::DirectPixelDoubled { scale_y }
            | Scanout::Blit { scale_y, .. } => *scale_y,
        }
    }

    /// True if the DMA reads the framebuffer without a per-line CPU copy.
    pub const fn is_zero_copy(&self) -> bool {
        !matches!(self, Scanout::Blit { .. })
    }
}

/// The buffer the scanline interrupt is currently reading.
static FRONT: AtomicPtr<u16> = AtomicPtr::new(core::ptr::null_mut());

/// A buffer core 0 has finished drawing and wants shown. The vsync interrupt
/// takes it (leaving null) and makes it the new [`FRONT`], so the change lands
/// between frames and is never visible mid-picture.
static PENDING_FLIP: AtomicPtr<u16> = AtomicPtr::new(core::ptr::null_mut());

/// Completed flips, so core 0 can tell when its buffer went live.
static FLIP_COUNT: AtomicU32 = AtomicU32::new(0);

static FB_WIDTH: AtomicU32 = AtomicU32::new(0);
static SCALE_X: AtomicU32 = AtomicU32::new(1);
static SCALE_Y: AtomicU32 = AtomicU32::new(1);

/// Publish the framebuffer geometry the callbacks read.
///
/// Called once from [`crate::init`], on core 0, before core 1 is launched, so
/// the ISR cannot observe a half-updated set of values.
pub(crate) fn publish(front: *mut u16, width: u32, scale_x: u32, scale_y: u32) {
    FB_WIDTH.store(width, Ordering::Relaxed);
    SCALE_X.store(scale_x, Ordering::Relaxed);
    SCALE_Y.store(scale_y, Ordering::Relaxed);
    // Release: the ISR only ever dereferences a non-null pointer, so making
    // this the last store means it also publishes the geometry above.
    FRONT.store(front, Ordering::Release);
}

/// The buffer being scanned out right now.
pub(crate) fn front() -> *mut u16 {
    FRONT.load(Ordering::Acquire)
}

/// Ask the vsync interrupt to start scanning out `buffer` from the next frame.
pub(crate) fn request_flip(buffer: *mut u16) {
    PENDING_FLIP.store(buffer, Ordering::Release);
}

/// Number of flips the interrupt has completed.
pub(crate) fn flip_count() -> u32 {
    FLIP_COUNT.load(Ordering::Acquire)
}

/// Apply a pending flip without the interrupt's help, for when scanout is not
/// running yet and nothing can race us.
pub(crate) fn flip_now() {
    let pending = PENDING_FLIP.swap(core::ptr::null_mut(), Ordering::AcqRel);
    if !pending.is_null() {
        FRONT.store(pending, Ordering::Release);
        FLIP_COUNT.fetch_add(1, Ordering::Release);
    }
}

/// Vsync callback, always installed.
///
/// Runs in the scanline interrupt on core 1 at the start of vertical sync -
/// before any active line of the coming frame is fetched - so a buffer that goes
/// live here is used for that whole frame.
#[unsafe(link_section = ".data.pico_hdmi_rs_scanout")]
pub(crate) unsafe extern "C" fn vsync_cb() {
    flip_now();
}

/// Pointer callback for [`Scanout::Direct`] and [`Scanout::DirectPixelDoubled`].
///
/// # Safety
/// Installed only by [`crate::init`], which guarantees the framebuffer is
/// `'static` and that its width matches the scanout mode.
#[unsafe(link_section = ".data.pico_hdmi_rs_scanout")]
pub(crate) unsafe extern "C" fn scanline_pointer_cb(
    _v_scanline: u32,
    active_line: u32,
) -> *const u32 {
    let fb = FRONT.load(Ordering::Acquire);
    if fb.is_null() {
        // Pre-init or torn down: null makes pico_hdmi use its own line buffer.
        return core::ptr::null();
    }
    // `.max(1)` is not defensiveness about the value - init always publishes at
    // least 1 - it is to keep a division-by-zero panic out of an interrupt.
    // Without it LLVM emits a panic path here, and a panic inside the scanline
    // ISR is unrecoverable: it fires while core 0 may be mid-log, which double
    // panics through defmt's re-entrancy check and hard faults.
    let scale_y = SCALE_Y.load(Ordering::Relaxed).max(1);
    let row = active_line / scale_y;
    // SAFETY: `row < fb_height` because `active_line < ACTIVE_HEIGHT` and
    // `SCALE_Y == ACTIVE_HEIGHT / fb_height` divides exactly.
    unsafe { fb.add((row * FB_WIDTH.load(Ordering::Relaxed)) as usize) as *const u32 }
}

/// Fill callback for [`Scanout::Blit`].
///
/// `dst` receives `ACTIVE_WIDTH / 2` words, each holding two RGB565 pixels.
///
/// # Safety
/// Installed only by [`crate::init`]; `dst` is pico_hdmi's line buffer.
#[unsafe(link_section = ".data.pico_hdmi_rs_scanout")]
pub(crate) unsafe extern "C" fn scanline_fill_cb(
    _v_scanline: u32,
    active_line: u32,
    dst: *mut u32,
) {
    let fb = FRONT.load(Ordering::Acquire);
    let width = FB_WIDTH.load(Ordering::Relaxed);
    let scale_x = SCALE_X.load(Ordering::Relaxed);
    // See `scanline_pointer_cb`: keeps a division-by-zero panic path out of the
    // interrupt.
    let scale_y = SCALE_Y.load(Ordering::Relaxed).max(1);

    if fb.is_null() {
        // Emit black rather than leaving stale pixels in the line buffer.
        // `write_volatile`, because a plain loop gets recognised and turned back
        // into a call to `memset` in flash - which is what this whole section
        // exists to avoid.
        let words = (crate::ACTIVE_WIDTH / 2) as usize;
        for i in 0..words {
            unsafe { dst.add(i).write_volatile(0) };
        }
        return;
    }

    let row = active_line / scale_y;
    // SAFETY: see `scanline_pointer_cb`; the same divisibility holds.
    let src = unsafe { fb.add((row * width) as usize) };

    match scale_x {
        // Framebuffer width == active width: the row is already the exact
        // packed-pixel payload the DMA wants, so this is a straight copy.
        //
        // Deliberately an open-coded loop rather than `copy_nonoverlapping`:
        // that lowers to a call to `memcpy`, which lives in flash. Calling out
        // to XIP from this interrupt costs enough on a cache miss to blow the
        // per-line deadline and desync the HSTX stream - observed as a total
        // loss of picture. (`Scanout::Direct` avoids the copy altogether and is
        // preferred at this scale; this path exists for HDMI mode, where active
        // lines must be composed per line.)
        1 => unsafe {
            let src32 = src as *const u32;
            let words = (width / 2) as usize;
            for i in 0..words {
                dst.add(i).write(src32.add(i).read());
            }
        },
        // The common case (e.g. 320 -> 640): one source pixel per output word.
        2 => unsafe {
            for i in 0..width as usize {
                let p = u32::from(src.add(i).read());
                dst.add(i).write(p | (p << 16));
            }
        },
        // Any other even factor, e.g. 4 for the 240p quad-clock timing.
        n => unsafe {
            let words_per_pixel = (n / 2) as usize;
            let mut out = 0usize;
            for i in 0..width as usize {
                let p = u32::from(src.add(i).read());
                let word = p | (p << 16);
                for _ in 0..words_per_pixel {
                    dst.add(out).write(word);
                    out += 1;
                }
            }
        },
    }
}

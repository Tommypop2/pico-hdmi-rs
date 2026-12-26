//! The framebuffer as the scanline interrupt sees it.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

use crate::mode::ACTIVE_WIDTH;

/// How pixels reach HSTX.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Scanout {
    /// DMA reads the framebuffer directly. Used when the horizontal scale is 1.
    Direct {
        /// Vertical scale.
        scale_y: u32,
    },
    /// As [`Scanout::Direct`], with HSTX doubling each pixel. Used when the
    /// horizontal scale is 2 and [`crate::Config::zero_copy`] is set.
    /// Experimental.
    DirectPixelDoubled {
        /// Vertical scale.
        scale_y: u32,
    },
    /// The interrupt scales each row into a line buffer. Used otherwise.
    Blit {
        /// Horizontal scale; always even.
        scale_x: u32,
        /// Vertical scale.
        scale_y: u32,
    },
}

impl Scanout {
    /// Horizontal scale.
    pub const fn scale_x(&self) -> u32 {
        match self {
            Scanout::Direct { .. } => 1,
            Scanout::DirectPixelDoubled { .. } => 2,
            Scanout::Blit { scale_x, .. } => *scale_x,
        }
    }

    /// Vertical scale.
    pub const fn scale_y(&self) -> u32 {
        match self {
            Scanout::Direct { scale_y }
            | Scanout::DirectPixelDoubled { scale_y }
            | Scanout::Blit { scale_y, .. } => *scale_y,
        }
    }

    /// True if DMA reads the framebuffer directly.
    pub const fn is_zero_copy(&self) -> bool {
        !matches!(self, Scanout::Blit { .. })
    }
}

/// The buffer on screen.
static FRONT: AtomicPtr<u16> = AtomicPtr::new(core::ptr::null_mut());

/// The buffer to show from the next vsync, or null.
static PENDING_FLIP: AtomicPtr<u16> = AtomicPtr::new(core::ptr::null_mut());

/// Completed flips.
static FLIP_COUNT: AtomicU32 = AtomicU32::new(0);

static FB_WIDTH: AtomicU32 = AtomicU32::new(0);
static SCALE_X: AtomicU32 = AtomicU32::new(1);
static SCALE_Y: AtomicU32 = AtomicU32::new(1);
/// DMA reads the framebuffer directly.
static ZERO_COPY: AtomicBool = AtomicBool::new(false);

/// Words per line, at two pixels each.
pub(crate) const LINE_WORDS: usize = (ACTIVE_WIDTH / 2) as usize;

/// Two scaled rows: DMA reads one while the interrupt fills the other.
struct LineBuffers(UnsafeCell<[[u32; LINE_WORDS]; 2]>);

// SAFETY: only the scanline interrupt uses it.
unsafe impl Sync for LineBuffers {}

static LINE_BUFFERS: LineBuffers = LineBuffers(UnsafeCell::new([[0; LINE_WORDS]; 2]));

/// Set what the interrupt reads. Call before starting core 1.
pub(crate) fn publish(front: *mut u16, width: u32, scanout: Scanout) {
    FB_WIDTH.store(width, Ordering::Relaxed);
    SCALE_X.store(scanout.scale_x(), Ordering::Relaxed);
    SCALE_Y.store(scanout.scale_y(), Ordering::Relaxed);
    ZERO_COPY.store(scanout.is_zero_copy(), Ordering::Relaxed);
    FRONT.store(front, Ordering::Release);
}

/// The buffer on screen.
pub(crate) fn front() -> *mut u16 {
    FRONT.load(Ordering::Acquire)
}

/// Show `buffer` from the next vsync.
pub(crate) fn request_flip(buffer: *mut u16) {
    PENDING_FLIP.store(buffer, Ordering::Release);
}

/// Completed flips.
pub(crate) fn flip_count() -> u32 {
    FLIP_COUNT.load(Ordering::Acquire)
}

/// Apply a pending flip. For the vsync interrupt, or core 0 before scanout runs.
#[inline(always)]
pub(crate) fn flip_now() {
    let pending = PENDING_FLIP.swap(core::ptr::null_mut(), Ordering::AcqRel);
    if !pending.is_null() {
        FRONT.store(pending, Ordering::Release);
        FLIP_COUNT.fetch_add(1, Ordering::Release);
    }
}

/// True for [`Scanout::DirectPixelDoubled`].
#[inline(always)]
pub(crate) fn doubles_pixels() -> bool {
    ZERO_COPY.load(Ordering::Relaxed) && SCALE_X.load(Ordering::Relaxed) == 2
}

/// Prepare active line `line` and return its pixels.
///
/// Inlined into the interrupt to run from RAM. Must not panic or call flash
/// (e.g. `memcpy`).
///
/// # Safety
/// Only for the scanline interrupt, after [`publish`], with
/// `line < ACTIVE_HEIGHT`.
#[inline(always)]
pub(crate) unsafe fn prepare_line(line: u32) -> *const u32 {
    let width = FB_WIDTH.load(Ordering::Relaxed);
    // `max` avoids a divide-by-zero panic.
    let scale_y = SCALE_Y.load(Ordering::Relaxed).max(1);
    let row = line / scale_y;
    // SAFETY: `row` is below the framebuffer height.
    let src = unsafe { FRONT.load(Ordering::Acquire).add((row * width) as usize) };

    if ZERO_COPY.load(Ordering::Relaxed) {
        return src.cast();
    }

    // Alternate buffers: the previous row is still being sent.
    // SAFETY: the offset is 0 or one buffer.
    let dst = unsafe {
        let buffers = LINE_BUFFERS.0.get().cast::<u32>();
        buffers.add((row & 1) as usize * LINE_WORDS)
    };
    // Only once per row.
    if line == row * scale_y {
        // SAFETY: a row expands to `LINE_WORDS` words.
        unsafe { expand_row(src, width as usize, dst) };
    }
    dst
}

/// Repeat each pixel [`SCALE_X`] times, two to a word.
#[inline(always)]
unsafe fn expand_row(src: *const u16, width: usize, dst: *mut u32) {
    let words_per_pixel = (SCALE_X.load(Ordering::Relaxed) / 2) as usize;
    if words_per_pixel == 1 {
        // Common case, e.g. 320 to 640.
        for i in 0..width {
            unsafe {
                let p = u32::from(src.add(i).read());
                dst.add(i).write(p | (p << 16));
            }
        }
    } else {
        let mut out = dst;
        for i in 0..width {
            unsafe {
                let p = u32::from(src.add(i).read());
                for _ in 0..words_per_pixel {
                    // Volatile, or this becomes a `memset` call into flash.
                    out.write_volatile(p | (p << 16));
                    out = out.add(1);
                }
            }
        }
    }
}

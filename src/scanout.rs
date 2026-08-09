//! The bridge between the core-0 framebuffer and pico_hdmi's per-scanline
//! interrupt on core 1.
//!
//! Two strategies, picked by [`crate::init`]:
//!
//! * [`Scanout::Direct`] - the pointer callback hands the DMA the address of
//!   the framebuffer row itself and the HSTX expander doubles each pixel.
//!   No copy, no CPU time per line. Needs the `precomposed` feature, DVI mode,
//!   and a framebuffer exactly half the active width.
//! * [`Scanout::Blit`] - the fill callback expands one framebuffer row into
//!   pico_hdmi's line buffer, replicating pixels horizontally. Works for any
//!   integer scale factor.
//!
//! Both run inside the highest-priority interrupt on core 1 and must finish
//! well within one scanline, so the hot paths live in RAM (`.data`) rather than
//! XIP flash.

use core::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

/// How pixels reach the HSTX FIFO.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Scanout {
    /// DMA reads the framebuffer directly; pixels are doubled by hardware, so
    /// the horizontal scale is always 2.
    Direct {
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
            Scanout::Direct { .. } => 2,
            Scanout::Blit { scale_x, .. } => *scale_x,
        }
    }

    /// Vertical scale from framebuffer rows to displayed lines.
    pub const fn scale_y(&self) -> u32 {
        match self {
            Scanout::Direct { scale_y } | Scanout::Blit { scale_y, .. } => *scale_y,
        }
    }

    /// True if the DMA reads the framebuffer without a per-line CPU copy.
    pub const fn is_zero_copy(&self) -> bool {
        matches!(self, Scanout::Direct { .. })
    }
}

static FB_PTR: AtomicPtr<u16> = AtomicPtr::new(core::ptr::null_mut());
static FB_WIDTH: AtomicU32 = AtomicU32::new(0);
static SCALE_X: AtomicU32 = AtomicU32::new(1);
static SCALE_Y: AtomicU32 = AtomicU32::new(1);

/// Publish the framebuffer geometry the callbacks read.
///
/// Called once from [`crate::init`], on core 0, before core 1 is launched, so
/// the ISR cannot observe a half-updated set of values.
pub(crate) fn publish(fb: *mut u16, width: u32, scale_x: u32, scale_y: u32) {
    FB_WIDTH.store(width, Ordering::Relaxed);
    SCALE_X.store(scale_x, Ordering::Relaxed);
    SCALE_Y.store(scale_y, Ordering::Relaxed);
    // Release: the ISR only ever dereferences a non-null pointer, so making
    // this the last store means it also publishes the geometry above.
    FB_PTR.store(fb, Ordering::Release);
}

/// Pointer callback for [`Scanout::Direct`].
///
/// # Safety
/// Installed only by [`crate::init`], which guarantees the framebuffer is
/// `'static` and `ACTIVE_WIDTH == 2 * fb_width`.
#[unsafe(link_section = ".data.pico_hdmi_rs_scanout")]
pub(crate) unsafe extern "C" fn scanline_pointer_cb(_v_scanline: u32, active_line: u32) -> *const u32 {
    let fb = FB_PTR.load(Ordering::Acquire);
    if fb.is_null() {
        // Pre-init or torn down: null makes pico_hdmi use its own line buffer.
        return core::ptr::null();
    }
    let row = active_line / SCALE_Y.load(Ordering::Relaxed);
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
pub(crate) unsafe extern "C" fn scanline_fill_cb(_v_scanline: u32, active_line: u32, dst: *mut u32) {
    let fb = FB_PTR.load(Ordering::Acquire);
    let width = FB_WIDTH.load(Ordering::Relaxed);
    let scale_x = SCALE_X.load(Ordering::Relaxed);
    let scale_y = SCALE_Y.load(Ordering::Relaxed);

    if fb.is_null() {
        // Emit black rather than leaving stale pixels in the line buffer.
        unsafe { core::ptr::write_bytes(dst, 0, (crate::ACTIVE_WIDTH / 2) as usize) };
        return;
    }

    let row = active_line / scale_y;
    // SAFETY: see `scanline_pointer_cb`; the same divisibility holds.
    let src = unsafe { fb.add((row * width) as usize) };

    match scale_x {
        // Framebuffer width == active width: the row is already the exact
        // packed-pixel payload the DMA wants.
        1 => unsafe { core::ptr::copy_nonoverlapping(src as *const u32, dst, (width / 2) as usize) },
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

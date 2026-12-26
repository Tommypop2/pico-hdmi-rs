//! The core-0 view of video memory.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::ffi;
use crate::scanout;
use crate::scanout::Scanout;

/// Core-0 handle to the framebuffer and to scanout status.
///
/// Obtained from [`crate::init`]. Pixels are RGB565, row-major, with no
/// padding between rows: index `y * width + x`.
///
/// Deliberately not [`Send`]: core 1 is busy running the scanout loop, and the
/// scanline interrupt reads this memory continuously.
///
/// # Tearing
///
/// With [`crate::init_double_buffered`] there is nothing to worry about: you
/// draw into a buffer nobody is scanning out, and [`Framebuffer::swap`] hands it
/// over between frames.
///
/// With single-buffered [`crate::init`], core 1 may be reading a row while core
/// 0 writes it, so an update that lands mid-frame shows partly on this frame and
/// partly on the next. [`Framebuffer::wait_for_vsync`] narrows the window by
/// starting each update at the top of vertical blanking. Either way this is only
/// a visual artefact, never a memory-safety problem: the scanout side only reads.
pub struct Framebuffer {
    /// The buffer core 0 draws into. Single-buffered: also the one being
    /// scanned out. Double-buffered: the back buffer, exchanged by `swap`.
    ptr: *mut u16,
    width: u16,
    height: u16,
    scanout: Scanout,
    double_buffered: bool,
    _not_send: PhantomData<*mut u16>,
}

impl Framebuffer {
    pub(crate) fn new(
        ptr: *mut u16,
        width: u16,
        height: u16,
        scanout: Scanout,
        double_buffered: bool,
    ) -> Self {
        Self {
            ptr,
            width,
            height,
            scanout,
            double_buffered,
            _not_send: PhantomData,
        }
    }

    /// True if [`crate::init_double_buffered`] set this up with two buffers.
    #[inline]
    pub const fn is_double_buffered(&self) -> bool {
        self.double_buffered
    }

    /// Show what you have drawn, and take the other buffer to draw the next
    /// frame into.
    ///
    /// The exchange itself is done by the vsync interrupt at the start of
    /// vertical sync, so a frame is never shown half-updated. This call blocks
    /// until that has happened, which also paces the caller to the refresh rate
    /// - so a render loop needs no [`Framebuffer::wait_for_vsync`] of its own.
    ///
    /// Single-buffered, this does nothing and returns `false`: there is no
    /// second buffer to exchange. It also returns `false` if scanout is not
    /// running yet (core 1 not launched), having swapped immediately, so it can
    /// never hang.
    ///
    /// The buffer you get back holds the frame from *two* frames ago, not the
    /// one just shown. Redraw everything, or keep both buffers in step yourself.
    pub fn swap(&mut self) -> bool {
        if !self.double_buffered {
            return false;
        }

        // Whatever is on screen now becomes ours once the interrupt takes our
        // buffer. Read it before asking, so we cannot observe our own flip.
        let incoming = scanout::front();
        let before = scanout::flip_count();
        scanout::request_flip(self.ptr);

        // SAFETY: reads a flag the shim sets when core 1 installed the handler.
        if !unsafe { ffi::pico_hdmi_rs_dma_irq_0_installed() } {
            // Nothing is scanning out, so nothing can race: do it ourselves.
            scanout::flip_now();
            self.ptr = incoming;
            return false;
        }

        while scanout::flip_count() == before {
            core::hint::spin_loop();
        }
        self.ptr = incoming;
        true
    }

    /// Number of buffer exchanges completed since [`crate::init`].
    #[inline]
    pub fn flip_count(&self) -> u32 {
        scanout::flip_count()
    }

    /// Framebuffer width in pixels.
    #[inline]
    pub const fn width(&self) -> u16 {
        self.width
    }

    /// Framebuffer height in pixels.
    #[inline]
    pub const fn height(&self) -> u16 {
        self.height
    }

    /// Number of pixels.
    #[inline]
    pub const fn len(&self) -> usize {
        self.width as usize * self.height as usize
    }

    /// True only for a degenerate framebuffer; [`crate::init`] rejects those.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How this framebuffer reaches the HSTX FIFO, including the scale factors
    /// applied on the way to the display.
    #[inline]
    pub const fn scanout(&self) -> Scanout {
        self.scanout
    }

    /// The whole framebuffer as one slice, row-major.
    #[inline]
    pub fn as_slice(&self) -> &[u16] {
        // SAFETY: init validated that the caller's `&'static mut [u16]` covers
        // exactly `len()` pixels, and this handle holds the only Rust-side
        // reference to it.
        unsafe { core::slice::from_raw_parts(self.ptr, self.len()) }
    }

    /// The whole framebuffer as one mutable slice, row-major.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [u16] {
        // SAFETY: see `as_slice`.
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len()) }
    }

    /// Raw pointer to pixel 0. Useful for hand-written renderers.
    #[inline]
    pub const fn as_mut_ptr(&mut self) -> *mut u16 {
        self.ptr
    }

    /// One row, or `None` if `y` is out of range.
    #[inline]
    pub fn row(&self, y: u16) -> Option<&[u16]> {
        if y >= self.height {
            return None;
        }
        let start = y as usize * self.width as usize;
        Some(&self.as_slice()[start..start + self.width as usize])
    }

    /// One row, mutably, or `None` if `y` is out of range.
    #[inline]
    pub fn row_mut(&mut self, y: u16) -> Option<&mut [u16]> {
        if y >= self.height {
            return None;
        }
        let start = y as usize * self.width as usize;
        let width = self.width as usize;
        Some(&mut self.as_mut_slice()[start..start + width])
    }

    /// Read one pixel. Out-of-range coordinates return `None`.
    #[inline]
    pub fn pixel(&self, x: u16, y: u16) -> Option<u16> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some(self.as_slice()[y as usize * self.width as usize + x as usize])
    }

    /// Write one pixel. Out-of-range coordinates are ignored.
    #[inline]
    pub fn set_pixel(&mut self, x: u16, y: u16, color: u16) {
        if x >= self.width || y >= self.height {
            return;
        }
        let idx = y as usize * self.width as usize + x as usize;
        self.as_mut_slice()[idx] = color;
    }

    /// Fill the whole framebuffer with one colour.
    pub fn clear(&mut self, color: u16) {
        // Two pixels per store; the framebuffer width is always even.
        let packed = u32::from(color) | (u32::from(color) << 16);
        let words = self.len() / 2;
        let ptr = self.ptr as *mut u32;
        for i in 0..words {
            // SAFETY: `words * 2 == len()`, and the base is 4-byte aligned
            // (checked by init).
            unsafe { ptr.add(i).write(packed) };
        }
    }

    /// Fill an axis-aligned rectangle, clipped to the framebuffer.
    pub fn fill_rect(&mut self, x: u16, y: u16, w: u16, h: u16, color: u16) {
        let x_end = x.saturating_add(w).min(self.width);
        let y_end = y.saturating_add(h).min(self.height);
        if x >= x_end || y >= y_end {
            return;
        }
        for row in y..y_end {
            if let Some(line) = self.row_mut(row) {
                line[x as usize..x_end as usize].fill(color);
            }
        }
    }

    /// Frames completed since scanout started, incremented by the core-1
    /// interrupt at the start of each vertical sync.
    #[inline]
    pub fn frame_count(&self) -> u32 {
        // SAFETY: a `volatile uint32_t` written only by the scanline ISR. A
        // 32-bit aligned load is atomic on this core, so a torn value is not
        // possible.
        unsafe { core::ptr::read_volatile(&raw const ffi::video_frame_count) }
    }

    /// Block until the next frame starts.
    ///
    /// Returns immediately with `false` if scanout is not running (core 1 not
    /// launched yet), so this can never hang a single-core program.
    pub fn wait_for_vsync(&self) -> bool {
        // SAFETY: reads a flag the shim sets when core 1 installed the handler.
        if !unsafe { ffi::pico_hdmi_rs_dma_irq_0_installed() } {
            return false;
        }
        let start = self.frame_count();
        while self.frame_count() == start {
            core::hint::spin_loop();
        }
        true
    }

    /// True while the beam is outside the active picture - a good moment for
    /// RAM-heavy work that would otherwise compete with the scanout DMA.
    #[inline]
    pub fn in_vertical_blanking(&self) -> bool {
        // SAFETY: plain read of library state, safe to call from either core.
        unsafe { ffi::video_output_in_vertical_blanking() }
    }

    /// Restart HSTX and the DMA chain from the top of a frame. Recovers a sink
    /// that lost lock; counts up [`Framebuffer::resync_count`].
    ///
    /// Upstream documents this as safe to call from core 1's thread context.
    /// Calling it from core 0 while core 1 is scanning out races the scanline
    /// interrupt, hence `unsafe`.
    ///
    /// # Safety
    /// Only call when core 1 is not inside the scanline interrupt - in
    /// practice, from a vsync or background-task callback.
    pub unsafe fn force_resync(&mut self) {
        unsafe { ffi::video_output_force_resync() };
    }

    /// Number of resyncs performed so far.
    #[inline]
    pub fn resync_count(&self) -> u32 {
        // SAFETY: as `frame_count`.
        unsafe { core::ptr::read_volatile(&raw const ffi::video_output_resync_count) }
    }
}

/// Storage for a framebuffer with the alignment and lifetime [`crate::init`]
/// requires, handed out exactly once.
///
/// `N` is the pixel count, i.e. `width * height`.
///
/// ```ignore
/// static FB: StaticFramebuffer<{ 320 * 240 }> = StaticFramebuffer::new();
/// let pixels = FB.take().unwrap();
/// ```
#[repr(C, align(4))]
pub struct StaticFramebuffer<const N: usize> {
    // First field, so it inherits the struct's 4-byte alignment. Putting the
    // flag ahead of it would offset the pixels by 2 and `init` would reject
    // the framebuffer as misaligned.
    pixels: UnsafeCell<[u16; N]>,
    taken: AtomicBool,
}

// SAFETY: `take()` hands out the interior exactly once, enforced by `taken`.
unsafe impl<const N: usize> Sync for StaticFramebuffer<N> {}

impl<const N: usize> StaticFramebuffer<N> {
    /// Zeroed (black) framebuffer storage.
    pub const fn new() -> Self {
        Self {
            pixels: UnsafeCell::new([0; N]),
            taken: AtomicBool::new(false),
        }
    }

    /// Take the storage. Returns `None` on every call after the first.
    // Handing a `&mut` out of a `&self` is the point: the storage is a static,
    // and the `taken` flag makes the exclusivity real.
    #[allow(clippy::mut_from_ref)]
    pub fn take(&'static self) -> Option<&'static mut [u16]> {
        if self.taken.swap(true, Ordering::AcqRel) {
            return None;
        }
        // SAFETY: first and only caller; the reference borrows a `'static`
        // item, and nothing else can obtain one.
        Some(unsafe { &mut *self.pixels.get() })
    }
}

impl<const N: usize> Default for StaticFramebuffer<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Storage for a double-buffered pair, handed out exactly once.
///
/// `N` is the pixel count of *one* buffer, so this occupies `4 * N` bytes in
/// total. At 320x240 that is 300 KiB of the RP2350's 520 KiB - check it still
/// fits alongside pico_hdmi's command lists and your own data.
///
/// ```ignore
/// static FB: StaticFramebufferPair<{ 320 * 240 }> = StaticFramebufferPair::new();
/// let (front, back) = FB.take().unwrap();
/// ```
#[repr(C, align(4))]
pub struct StaticFramebufferPair<const N: usize> {
    // Ahead of the flag, so both buffers keep the struct's 4-byte alignment.
    buffers: UnsafeCell<[[u16; N]; 2]>,
    taken: AtomicBool,
}

// SAFETY: `take()` hands out the interior exactly once, enforced by `taken`.
unsafe impl<const N: usize> Sync for StaticFramebufferPair<N> {}

impl<const N: usize> StaticFramebufferPair<N> {
    /// Zeroed (black) storage for both buffers.
    pub const fn new() -> Self {
        Self {
            buffers: UnsafeCell::new([[0; N]; 2]),
            taken: AtomicBool::new(false),
        }
    }

    /// Take both buffers. Returns `None` on every call after the first.
    // Handing `&mut`s out of a `&self` is the point; `taken` makes the
    // exclusivity real, and the two slices are disjoint halves.
    #[allow(clippy::mut_from_ref)]
    pub fn take(&'static self) -> Option<(&'static mut [u16], &'static mut [u16])> {
        if self.taken.swap(true, Ordering::AcqRel) {
            return None;
        }
        // SAFETY: first and only caller. `split_at_mut` proves the two halves
        // do not overlap, and each is exactly one buffer.
        let both = unsafe { &mut *self.buffers.get() };
        let (a, b) = both.split_at_mut(1);
        Some((&mut a[0][..], &mut b[0][..]))
    }
}

impl<const N: usize> Default for StaticFramebufferPair<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "embedded-graphics")]
mod eg {
    use embedded_graphics_core::Pixel;
    use embedded_graphics_core::draw_target::DrawTarget;
    use embedded_graphics_core::geometry::{Dimensions, OriginDimensions, Size};
    use embedded_graphics_core::pixelcolor::Rgb565;
    use embedded_graphics_core::pixelcolor::raw::{RawData, RawU16};
    use embedded_graphics_core::primitives::Rectangle;

    use super::Framebuffer;

    /// Rgb565 in the bit order HSTX expects.
    fn raw(color: Rgb565) -> u16 {
        RawU16::from(color).into_inner()
    }

    impl OriginDimensions for Framebuffer {
        fn size(&self) -> Size {
            Size::new(u32::from(self.width()), u32::from(self.height()))
        }
    }

    impl DrawTarget for Framebuffer {
        type Color = Rgb565;
        /// Drawing cannot fail: out-of-bounds pixels are clipped away.
        type Error = core::convert::Infallible;

        fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            for Pixel(point, color) in pixels {
                if point.x >= 0 && point.y >= 0 {
                    self.set_pixel(point.x as u16, point.y as u16, raw(color));
                }
            }
            Ok(())
        }

        fn fill_solid(&mut self, area: &Rectangle, color: Self::Color) -> Result<(), Self::Error> {
            // Clip first so the row-wise fill below stays in bounds.
            let area = area.intersection(&self.bounding_box());
            if area.size.width == 0 || area.size.height == 0 {
                return Ok(());
            }
            self.fill_rect(
                area.top_left.x as u16,
                area.top_left.y as u16,
                area.size.width as u16,
                area.size.height as u16,
                raw(color),
            );
            Ok(())
        }

        fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
            Framebuffer::clear(self, raw(color));
            Ok(())
        }
    }
}

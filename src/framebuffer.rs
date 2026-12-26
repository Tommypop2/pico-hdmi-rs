//! Core 0's view of the framebuffer.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::Error;
use crate::hstx;
use crate::scanout;
use crate::scanout::Scanout;

/// Core 0's handle to the framebuffer: row-major RGB565.
///
/// With a single buffer, drawing during active scanout can tear.
/// [`Framebuffer::wait_for_vsync`] reduces that; [`crate::init_double_buffered`]
/// prevents it.
pub struct Framebuffer {
    /// The buffer to draw into: the back one, if there are two.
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

    /// True if there are two buffers.
    #[inline]
    pub const fn is_double_buffered(&self) -> bool {
        self.double_buffered
    }

    /// Show the drawn frame and switch to the other buffer. Blocks until vsync.
    ///
    /// The new buffer holds an old frame, so redraw all of it.
    ///
    /// Returns `false` without blocking if there is only one buffer (does nothing)
    /// or scanout is not running (swaps at once).
    pub fn swap(&mut self) -> bool {
        if !self.double_buffered {
            return false;
        }

        // Read before requesting the flip, which changes it.
        let incoming = scanout::front();
        let before = scanout::flip_count();
        scanout::request_flip(self.ptr);

        if !hstx::is_running() {
            // No interrupt to do it, or to race with.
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

    /// Swaps completed.
    #[inline]
    pub fn flip_count(&self) -> u32 {
        scanout::flip_count()
    }

    /// Width in pixels.
    #[inline]
    pub const fn width(&self) -> u16 {
        self.width
    }

    /// Height in pixels.
    #[inline]
    pub const fn height(&self) -> u16 {
        self.height
    }

    /// Number of pixels.
    #[inline]
    pub const fn len(&self) -> usize {
        self.width as usize * self.height as usize
    }

    /// Always false: [`crate::init`] does not accept empty framebuffers.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Scanout method and scale factors.
    #[inline]
    pub const fn scanout(&self) -> Scanout {
        self.scanout
    }

    /// All pixels, row-major.
    #[inline]
    pub fn as_slice(&self) -> &[u16] {
        // SAFETY: `ptr` is a `StaticFramebuffer` of this size, owned by this handle.
        unsafe { core::slice::from_raw_parts(self.ptr, self.len()) }
    }

    /// All pixels, row-major, mutable.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [u16] {
        // SAFETY: see `as_slice`.
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len()) }
    }

    /// Pointer to the first pixel.
    #[inline]
    pub const fn as_mut_ptr(&mut self) -> *mut u16 {
        self.ptr
    }

    /// Row `y`, or `None` if out of range.
    #[inline]
    pub fn row(&self, y: u16) -> Option<&[u16]> {
        let width = self.width as usize;
        let start = y as usize * width;
        self.as_slice().get(start..start + width)
    }

    /// Row `y`, mutable, or `None` if out of range.
    #[inline]
    pub fn row_mut(&mut self, y: u16) -> Option<&mut [u16]> {
        let width = self.width as usize;
        let start = y as usize * width;
        self.as_mut_slice().get_mut(start..start + width)
    }

    /// Read a pixel, or `None` if out of range.
    #[inline]
    pub fn pixel(&self, x: u16, y: u16) -> Option<u16> {
        self.row(y)?.get(x as usize).copied()
    }

    /// Write a pixel. Ignored if out of range.
    #[inline]
    pub fn set_pixel(&mut self, x: u16, y: u16, color: u16) {
        if let Some(pixel) = self.row_mut(y).and_then(|row| row.get_mut(x as usize)) {
            *pixel = color;
        }
    }

    /// Fill with one colour.
    pub fn clear(&mut self, color: u16) {
        // Two pixels per store; the width is even.
        let packed = u32::from(color) | (u32::from(color) << 16);
        let words = self.len() / 2;
        let ptr = self.ptr as *mut u32;
        for i in 0..words {
            // SAFETY: in bounds, and `StaticFramebuffer` is aligned.
            unsafe { ptr.add(i).write(packed) };
        }
    }

    /// Fill a rectangle, clipped to the framebuffer.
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

    /// Vertical syncs since scanout started.
    #[inline]
    pub fn frame_count(&self) -> u32 {
        hstx::frame_count()
    }

    /// Block until the next vsync. Returns `false` at once if scanout is not running.
    pub fn wait_for_vsync(&self) -> bool {
        if !hstx::is_running() {
            return false;
        }
        let start = self.frame_count();
        while self.frame_count() == start {
            core::hint::spin_loop();
        }
        true
    }

    /// True during vertical blanking.
    #[inline]
    pub fn in_vertical_blanking(&self) -> bool {
        hstx::in_vertical_blanking()
    }
}

/// Static storage for a `W` x `H` framebuffer. Pass it to [`crate::init`].
#[repr(C, align(4))]
pub struct StaticFramebuffer<const W: usize, const H: usize> {
    // First, to get the struct's alignment.
    pixels: UnsafeCell<[[u16; W]; H]>,
    taken: AtomicBool,
}

// SAFETY: `take` gives out the pixels only once.
unsafe impl<const W: usize, const H: usize> Sync for StaticFramebuffer<W, H> {}

impl<const W: usize, const H: usize> StaticFramebuffer<W, H> {
    /// Black framebuffer.
    pub const fn new() -> Self {
        Self {
            pixels: UnsafeCell::new([[0; W]; H]),
            taken: AtomicBool::new(false),
        }
    }

    /// The first pixel. Fails after the first call.
    pub(crate) fn take(&'static self) -> Result<*mut u16, Error> {
        if self.taken.swap(true, Ordering::AcqRel) {
            return Err(Error::FramebufferTaken);
        }
        Ok(self.pixels.get().cast())
    }
}

impl<const W: usize, const H: usize> Default for StaticFramebuffer<W, H> {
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

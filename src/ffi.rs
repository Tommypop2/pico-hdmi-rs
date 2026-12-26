//! Raw declarations for the vendored `pico_hdmi` C library.
//!
//! Everything here is exactly as C sees it. Prefer the safe wrappers in the
//! crate root; this module is public so applications can reach the parts of
//! upstream that the safe layer does not cover yet (audio data islands, the
//! background task hook, runtime mode switching).

use crate::pinout::HstxPinout;

/// Fill-a-line callback: writes `ACTIVE_WIDTH / 2` words of packed RGB565.
pub type ScanlineFillFn = unsafe extern "C" fn(v_scanline: u32, active_line: u32, line_buffer: *mut u32);

/// Hand-a-pointer callback: returns already-composed pixel data for a line, or
/// null to fall back to the library's internal line buffer.
pub type ScanlinePtrFn = unsafe extern "C" fn(v_scanline: u32, active_line: u32) -> *const u32;

/// Plain notification callback (vsync, core-1 background task).
pub type TaskFn = unsafe extern "C" fn();

unsafe extern "C" {
    // ---- video_output.h ----------------------------------------------------

    /// Configure `clk_hstx`, claim DMA channels 0/1 and build the static
    /// command lists. Call on core 0 before launching core 1.
    pub fn video_output_init(width: u16, height: u16);

    /// Core 1 entry point. Sets up HSTX, the pins, both DMA channels and the
    /// per-scanline interrupt, then loops forever running the background task.
    pub fn video_output_core1_run() -> !;

    /// Install the fill-a-line callback. Called once per active line from the
    /// scanline interrupt on core 1.
    pub fn video_output_set_scanline_callback(cb: Option<ScanlineFillFn>);

    /// Install the pointer callback, which takes precedence over the fill one.
    pub fn video_output_set_scanline_pointer_callback(cb: Option<ScanlinePtrFn>);

    /// Install a callback invoked at the start of each vertical sync, from the
    /// scanline interrupt on core 1.
    pub fn video_output_set_vsync_callback(cb: Option<TaskFn>);

    /// Install work to run in core 1's idle loop, typically audio generation.
    pub fn video_output_set_background_task(cb: Option<TaskFn>);

    /// Disable every HDMI data island (no audio, no InfoFrames).
    pub fn video_output_set_dvi_mode(enabled: bool);

    /// Whether DVI mode is currently selected.
    pub fn video_output_get_dvi_mode() -> bool;

    /// Requires the `precomposed` feature. Switches the active-data DMA to
    /// 16-bit transfers so the HSTX expander doubles each pixel in hardware.
    pub fn video_output_set_native_pixel_mode(enabled: bool);

    /// True while the beam is outside the active picture.
    pub fn video_output_in_vertical_blanking() -> bool;

    /// Restart HSTX and the DMA chain from the top of a frame.
    pub fn video_output_force_resync();

    /// Recompute ACR, the audio InfoFrame and packet cadence for a new rate.
    pub fn pico_hdmi_set_audio_sample_rate(sample_rate: u32);

    /// Incremented by the scanline ISR at the start of each vertical sync.
    pub static video_frame_count: u32;

    /// Incremented by each completed [`video_output_force_resync`].
    pub static video_output_resync_count: u32;

    /// Logical frame width recorded by [`video_output_init`]; informational.
    pub static frame_width: u16;

    /// Logical frame height recorded by [`video_output_init`]; informational.
    pub static frame_height: u16;

    // ---- hstx_pins.h ------------------------------------------------------

    /// Override the default GPIO 12-19 assignment. Must be called before
    /// [`video_output_core1_run`]; returns false if the pinout is invalid.
    pub fn video_output_set_hstx_pinout(pinout: *const HstxPinout) -> bool;

    // ---- hstx_data_island_queue.h -----------------------------------------

    /// Reset the data-island queue. Call before [`video_output_init`].
    pub fn hstx_di_queue_init();

    /// Number of encoded data islands currently queued.
    pub fn hstx_di_queue_get_level() -> u32;

    /// Tell the queue the audio sample rate, so it can pace islands per line.
    pub fn hstx_di_queue_set_sample_rate(sample_rate: u32);

    // ---- pico-hdmi-rs shim (csrc/pico_hdmi_shim.c) ------------------------

    /// Seed the shim's clock table so `clock_get_hz()` can answer.
    pub fn pico_hdmi_rs_set_clock_hz(clock: u32, hz: u32);

    /// Release HSTX, DMA, BUSCTRL and the GPIO banks from reset, skipping any
    /// block that is already up. All 29 blocks start held in reset, and no Rust
    /// runtime clears them the way the pico-sdk's does.
    pub fn pico_hdmi_rs_unreset_blocks();

    /// Call the DMA handler pico_hdmi installed, if any.
    pub fn pico_hdmi_rs_dispatch_dma_irq_0();

    /// True once core 1 has installed the scanline handler, i.e. scanout is up.
    pub fn pico_hdmi_rs_dma_irq_0_installed() -> bool;

    /// Bit mask of the DMA channels pico_hdmi claimed.
    pub fn pico_hdmi_rs_claimed_dma_mask() -> u32;
}

/// `clock_num_t` values the shim understands.
pub mod clock_num {
    /// `clk_ref`.
    pub const CLK_REF: u32 = 4;
    /// `clk_sys`.
    pub const CLK_SYS: u32 = 5;
    /// `clk_hstx`.
    pub const CLK_HSTX: u32 = 7;
}

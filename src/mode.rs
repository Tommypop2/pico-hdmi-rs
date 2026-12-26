//! Video timing, from pico_hdmi. The pixel clock is always `clk_sys / 5`.

#[cfg(not(any(
    feature = "mode-640x480",
    feature = "mode-320x240",
    feature = "mode-1280x720"
)))]
compile_error!("pico-hdmi-rs: select a video mode feature, e.g. `mode-640x480`");

#[cfg(any(
    all(feature = "mode-640x480", feature = "mode-320x240"),
    all(feature = "mode-640x480", feature = "mode-1280x720"),
    all(feature = "mode-320x240", feature = "mode-1280x720"),
))]
compile_error!(
    "pico-hdmi-rs: select only one video mode. Pass `default-features = false` when choosing a \
     non-default mode"
);

#[cfg(all(
    any(feature = "mode-720p50", feature = "mode-720p-rb"),
    not(feature = "mode-1280x720")
))]
compile_error!("pico-hdmi-rs: `mode-720p50` and `mode-720p-rb` require `mode-1280x720`");

#[cfg(all(feature = "mode-720p50", feature = "mode-720p-rb"))]
compile_error!("pico-hdmi-rs: `mode-720p50` and `mode-720p-rb` are mutually exclusive");

pub(crate) struct Timing {
    name: &'static str,
    sys_clock_hz: u32,
    refresh_millihz: u32,
    pixel_repeat: u32,
    pub h_front_porch: u32,
    pub h_sync: u32,
    pub h_back_porch: u32,
    pub h_active: u32,
    pub v_front_porch: u32,
    pub v_sync: u32,
    pub v_back_porch: u32,
    pub v_active: u32,
    pub h_sync_positive: bool,
    pub v_sync_positive: bool,
}

impl Timing {
    /// Blanking lines, which scanout counts first.
    pub const fn v_blank(&self) -> u32 {
        self.v_front_porch + self.v_sync + self.v_back_porch
    }
}

/// 640x480p60, CEA VIC 1.
const VGA: Timing = Timing {
    name: "640x480p60",
    sys_clock_hz: 126_000_000,
    refresh_millihz: 60_000,
    pixel_repeat: 1,
    h_front_porch: 16,
    h_sync: 96,
    h_back_porch: 48,
    h_active: 640,
    v_front_porch: 10,
    v_sync: 2,
    v_back_porch: 33,
    v_active: 480,
    h_sync_positive: false,
    v_sync_positive: false,
};

/// 320x240p60: 15 kHz lines, each pixel sent four times.
const P240: Timing = Timing {
    name: "320x240p60",
    pixel_repeat: 4,
    h_front_porch: 32,
    h_sync: 192,
    h_back_porch: 96,
    h_active: 1280,
    v_front_porch: 4,
    v_sync: 4,
    v_back_porch: 14,
    v_active: 240,
    ..VGA
};

/// 1280x720p60. 372 MHz makes the pixel clock 0.2% fast.
const P720: Timing = Timing {
    name: "1280x720p60",
    sys_clock_hz: 372_000_000,
    refresh_millihz: 60_000,
    pixel_repeat: 1,
    h_front_porch: 110,
    h_sync: 40,
    h_back_porch: 220,
    h_active: 1280,
    v_front_porch: 5,
    v_sync: 5,
    v_back_porch: 20,
    v_active: 720,
    h_sync_positive: true,
    v_sync_positive: true,
};

const P720_50: Timing = Timing {
    name: "1280x720p50",
    refresh_millihz: 50_000,
    h_front_porch: 440,
    ..P720
};

/// CVT reduced blanking, 64 MHz pixel clock.
const P720_RB: Timing = Timing {
    name: "1280x720p60 (CVT-RB)",
    sys_clock_hz: 320_000_000,
    refresh_millihz: 59_979,
    h_front_porch: 48,
    h_sync: 32,
    h_back_porch: 80,
    v_front_porch: 3,
    v_sync: 5,
    v_back_porch: 13,
    v_sync_positive: false,
    ..P720
};

pub(crate) const TIMING: Timing = if cfg!(feature = "mode-720p-rb") {
    P720_RB
} else if cfg!(feature = "mode-720p50") {
    P720_50
} else if cfg!(feature = "mode-1280x720") {
    P720
} else if cfg!(feature = "mode-320x240") {
    P240
} else {
    VGA
};

/// Name of the video mode.
pub const MODE_NAME: &str = TIMING.name;

/// Pixels sent per line, including repeats.
pub const ACTIVE_WIDTH: u32 = TIMING.h_active;

/// Visible lines per frame.
pub const ACTIVE_HEIGHT: u32 = TIMING.v_active;

/// Lines per frame, including blanking.
pub const V_TOTAL: u32 = TIMING.v_blank() + TIMING.v_active;

/// Times each pixel is sent: 4 for 320x240, otherwise 1.
pub const MODE_PIXEL_REPEAT: u32 = TIMING.pixel_repeat;

/// Distinct pixels per line.
pub const LOGICAL_WIDTH: u32 = ACTIVE_WIDTH / MODE_PIXEL_REPEAT;

/// `clk_sys` this mode needs.
pub const REQUIRED_SYS_CLOCK_HZ: u32 = TIMING.sys_clock_hz;

/// Refresh rate in millihertz.
pub const REFRESH_MILLIHZ: u32 = TIMING.refresh_millihz;

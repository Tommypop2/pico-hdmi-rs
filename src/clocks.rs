//! Clock setup for the compiled-in video timing.
//!
//! The HSTX pixel clock is `clk_sys / 5`, so `clk_sys` is not a free choice:
//! each timing profile needs the exact frequency in [`REQUIRED_SYS_CLOCK_HZ`],
//! which is not `rp235x-hal`'s 150 MHz default. [`init_clocks_and_plls`] is
//! `rp235x_hal::clocks::init_clocks_and_plls` with the right `pll_sys` config
//! substituted.
//!
//! ```ignore
//! let clocks = pico_hdmi_rs::clocks::init_clocks_and_plls(
//!     12_000_000, pac.XOSC, pac.CLOCKS, pac.PLL_SYS, pac.PLL_USB,
//!     &mut pac.RESETS, &mut watchdog,
//! ).unwrap();
//! ```

use rp235x_hal::clocks::{ClocksManager, InitError};
use rp235x_hal::fugit::RateExtU32;
use rp235x_hal::pac::{CLOCKS, PLL_SYS, PLL_USB, RESETS, XOSC};
use rp235x_hal::pll::{PLLConfig, common_configs::PLL_USB_48MHZ, setup_pll_blocking};
use rp235x_hal::watchdog::Watchdog;
use rp235x_hal::xosc::setup_xosc_blocking;
use rp235x_hal::fugit::HertzU32;

use crate::REQUIRED_SYS_CLOCK_HZ;

/// 126 MHz: 1008 MHz VCO / 4 / 2. Feeds the 25.2 MHz pixel clock used by the
/// 640x480p60 and 320x240p60 timings.
pub const PLL_SYS_126MHZ: PLLConfig = PLLConfig {
    vco_freq: HertzU32::MHz(1008),
    refdiv: 1,
    post_div1: 4,
    post_div2: 2,
};

/// 320 MHz: 960 MHz VCO / 3 / 1. Exact-clock 720p60 (CVT reduced blanking),
/// 64 MHz pixel clock. Needs the core voltage raised to 1.20 V.
pub const PLL_SYS_320MHZ: PLLConfig = PLLConfig {
    vco_freq: HertzU32::MHz(960),
    refdiv: 1,
    post_div1: 3,
    post_div2: 1,
};

/// 372 MHz: 1488 MHz VCO / 2 / 2. Standard 720p50/60, 74.4 MHz pixel clock
/// (0.2% above nominal). Needs the core voltage raised to 1.30 V.
pub const PLL_SYS_372MHZ: PLLConfig = PLLConfig {
    vco_freq: HertzU32::MHz(1488),
    refdiv: 1,
    post_div1: 2,
    post_div2: 2,
};

/// The `pll_sys` configuration matching the selected video mode.
pub const PLL_SYS_FOR_MODE: PLLConfig = match REQUIRED_SYS_CLOCK_HZ {
    126_000_000 => PLL_SYS_126MHZ,
    320_000_000 => PLL_SYS_320MHZ,
    372_000_000 => PLL_SYS_372MHZ,
    // Unreachable: build.rs only emits the three frequencies above.
    _ => PLL_SYS_126MHZ,
};

/// True if the selected mode runs `clk_sys` above the RP2350's nominal maximum
/// and therefore needs a core-voltage increase before [`init_clocks_and_plls`].
///
/// `rp235x-hal` 0.4 has no voltage-regulator driver, so raising VREG (via
/// `POWMAN`) is the application's job. The default 640x480p60 mode runs at
/// 126 MHz and needs nothing.
pub const NEEDS_OVERVOLT: bool = REQUIRED_SYS_CLOCK_HZ > 150_000_000;

/// Initialise XOSC, both PLLs and the clock tree for the selected video mode.
///
/// Mirrors `rp235x_hal::clocks::init_clocks_and_plls`, differing only in the
/// `pll_sys` configuration. Pass the result's
/// `system_clock.freq().to_Hz()` to [`crate::Config::new`].
#[allow(clippy::too_many_arguments)]
pub fn init_clocks_and_plls(
    xosc_crystal_freq: u32,
    xosc_dev: XOSC,
    clocks_dev: CLOCKS,
    pll_sys_dev: PLL_SYS,
    pll_usb_dev: PLL_USB,
    resets: &mut RESETS,
    watchdog: &mut Watchdog,
) -> Result<ClocksManager, InitError> {
    let xosc =
        setup_xosc_blocking(xosc_dev, xosc_crystal_freq.Hz()).map_err(InitError::XoscErr)?;

    // Tick generation for the watchdog/timer, as the stock helper does.
    watchdog.enable_tick_generation((xosc_crystal_freq / 1_000_000) as u16);

    let mut clocks = ClocksManager::new(clocks_dev);

    let pll_sys = setup_pll_blocking(
        pll_sys_dev,
        xosc.operating_frequency(),
        PLL_SYS_FOR_MODE,
        &mut clocks,
        resets,
    )
    .map_err(InitError::PllError)?;

    let pll_usb = setup_pll_blocking(
        pll_usb_dev,
        xosc.operating_frequency(),
        PLL_USB_48MHZ,
        &mut clocks,
        resets,
    )
    .map_err(InitError::PllError)?;

    clocks
        .init_default(&xosc, &pll_sys, &pll_usb)
        .map_err(InitError::ClockError)?;

    Ok(clocks)
}

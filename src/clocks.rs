//! Clock setup. The pixel clock is `clk_sys / 5`, so each mode needs its own `clk_sys`.

use rp235x_hal::clocks::{ClocksManager, InitError};
use rp235x_hal::fugit::{HertzU32, RateExtU32};
use rp235x_hal::pac::{CLOCKS, PLL_SYS, PLL_USB, RESETS, XOSC};
use rp235x_hal::pll::{PLLConfig, common_configs::PLL_USB_48MHZ, setup_pll_blocking};
use rp235x_hal::watchdog::Watchdog;
use rp235x_hal::xosc::setup_xosc_blocking;

use crate::REQUIRED_SYS_CLOCK_HZ;

/// `pll_sys` settings for the selected mode.
const PLL_SYS_FOR_MODE: PLLConfig = match REQUIRED_SYS_CLOCK_HZ {
    126_000_000 => pll(1008, 4, 2),
    320_000_000 => pll(960, 3, 1),
    372_000_000 => pll(1488, 2, 2),
    _ => panic!("no PLL settings for this mode"),
};

const fn pll(vco_mhz: u32, post_div1: u8, post_div2: u8) -> PLLConfig {
    PLLConfig {
        vco_freq: HertzU32::MHz(vco_mhz),
        refdiv: 1,
        post_div1,
        post_div2,
    }
}

/// True if this mode overclocks the chip past its rated 150 MHz: all 720p modes.
///
/// `mode-720p-rb` crashed in testing, perhaps because flash reads fail at this
/// speed. This crate does not raise the core voltage. Above 1.21 V, the chip may
/// be permanently damaged.
pub const NEEDS_OVERVOLT: bool = REQUIRED_SYS_CLOCK_HZ > 150_000_000;

/// `rp235x_hal::clocks::init_clocks_and_plls`, with `clk_sys` set for the
/// selected mode.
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
    let xosc = setup_xosc_blocking(xosc_dev, xosc_crystal_freq.Hz()).map_err(InitError::XoscErr)?;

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

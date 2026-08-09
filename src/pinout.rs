//! HSTX pin assignment.
//!
//! The RP2350 can route each TMDS lane to any pair within GPIO 12-19, so the
//! mapping is board-specific. A pinout must use every GPIO from 12 through 19
//! exactly once.

/// One pseudo-differential pair, named by signal polarity.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct HstxPair {
    /// GPIO carrying the `+` side of the pair.
    pub positive_gpio: u8,
    /// GPIO carrying the `-` side of the pair.
    pub negative_gpio: u8,
}

impl HstxPair {
    /// A pair from its two GPIO numbers, both of which must be in 12..=19.
    pub const fn new(positive_gpio: u8, negative_gpio: u8) -> Self {
        Self {
            positive_gpio,
            negative_gpio,
        }
    }
}

/// Complete HSTX pinout. `data[0]`, `data[1]` and `data[2]` are the *logical*
/// TMDS channels, which in HDMI carry blue, green and red respectively.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct HstxPinout {
    /// TMDS clock pair.
    pub clock: HstxPair,
    /// TMDS data lanes 0 (blue), 1 (green) and 2 (red).
    pub data: [HstxPair; 3],
}

impl HstxPinout {
    /// The pico_hdmi / pico-sdk default: CLK on GPIO 12/13 and lanes 0-2 on
    /// GPIO 14/15, 16/17 and 18/19.
    pub const fn pico_sdk_default() -> Self {
        Self {
            clock: HstxPair::new(13, 12),
            data: [
                HstxPair::new(15, 14),
                HstxPair::new(17, 16),
                HstxPair::new(19, 18),
            ],
        }
    }

    /// Adafruit Feather RP2350 HSTX port (also matches Adafruit's other
    /// HSTX-to-HDMI boards):
    ///
    /// | signal | GPIO |
    /// |--------|------|
    /// | CKP / CKN | 14 / 15 |
    /// | blue  (TMDS channel 0) | 12 / 13 |
    /// | green (TMDS channel 1) | 16 / 17 |
    /// | red   (TMDS channel 2) | 18 / 19 |
    ///
    /// Note on lane numbering: some board documents label GPIO 18/19 as "D0"
    /// and GPIO 12/13 as "D2", numbering the pairs in GPIO order rather than by
    /// TMDS channel. This constant follows the TMDS/HDMI convention (channel 0
    /// is blue), which is what pico_hdmi's `data[]` array means and what
    /// CircuitPython's board definition for this board uses. If red and blue
    /// come out swapped on your panel, use [`Self::feather_rp2350_lanes_reversed`].
    pub const fn feather_rp2350() -> Self {
        Self {
            clock: HstxPair::new(14, 15),
            data: [
                HstxPair::new(12, 13),
                HstxPair::new(16, 17),
                HstxPair::new(18, 19),
            ],
        }
    }

    /// [`Self::feather_rp2350`] with TMDS channels 0 and 2 exchanged, i.e. the
    /// literal reading of board docs that label GPIO 18/19 as "D0".
    pub const fn feather_rp2350_lanes_reversed() -> Self {
        Self {
            clock: HstxPair::new(14, 15),
            data: [
                HstxPair::new(18, 19),
                HstxPair::new(16, 17),
                HstxPair::new(12, 13),
            ],
        }
    }

    /// Swap the polarity of every pair, for boards that wire the pairs the
    /// other way round.
    pub const fn inverted(self) -> Self {
        const fn flip(p: HstxPair) -> HstxPair {
            HstxPair::new(p.negative_gpio, p.positive_gpio)
        }
        Self {
            clock: flip(self.clock),
            data: [flip(self.data[0]), flip(self.data[1]), flip(self.data[2])],
        }
    }

    /// True if every GPIO from 12 through 19 is used exactly once. The C
    /// library performs the same check; this lets callers find out early.
    pub const fn is_valid(&self) -> bool {
        let mut seen: u32 = 0;
        let pins = [
            self.clock.positive_gpio,
            self.clock.negative_gpio,
            self.data[0].positive_gpio,
            self.data[0].negative_gpio,
            self.data[1].positive_gpio,
            self.data[1].negative_gpio,
            self.data[2].positive_gpio,
            self.data[2].negative_gpio,
        ];
        let mut i = 0;
        while i < pins.len() {
            let pin = pins[i];
            if pin < 12 || pin > 19 {
                return false;
            }
            let bit = 1u32 << (pin - 12);
            if seen & bit != 0 {
                return false;
            }
            seen |= bit;
            i += 1;
        }
        seen == 0xff
    }
}

impl Default for HstxPinout {
    fn default() -> Self {
        Self::pico_sdk_default()
    }
}

// Checked when the crate is compiled - `#[test]` would need a host build, and
// this crate only compiles for the RP2350.
const _: () = {
    assert!(HstxPinout::pico_sdk_default().is_valid());
    assert!(HstxPinout::feather_rp2350().is_valid());
    assert!(HstxPinout::feather_rp2350_lanes_reversed().is_valid());
    assert!(HstxPinout::feather_rp2350().inverted().is_valid());

    // A pinout that reuses a pair must be rejected.
    let mut dup = HstxPinout::feather_rp2350();
    dup.data[0] = dup.data[1];
    assert!(!dup.is_valid());

    // As must one that reaches outside GPIO 12-19.
    let mut out_of_range = HstxPinout::feather_rp2350();
    out_of_range.data[0].positive_gpio = 20;
    assert!(!out_of_range.is_valid());
};

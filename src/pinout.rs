//! HSTX pin assignment: four pairs, using each of GPIO 12-19 once.

/// A differential pair.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HstxPair {
    /// `+` GPIO.
    pub positive_gpio: u8,
    /// `-` GPIO.
    pub negative_gpio: u8,
}

impl HstxPair {
    /// A pair from two GPIO numbers.
    pub const fn new(positive_gpio: u8, negative_gpio: u8) -> Self {
        Self {
            positive_gpio,
            negative_gpio,
        }
    }
}

/// Which GPIOs carry which signals.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HstxPinout {
    /// Clock pair.
    pub clock: HstxPair,
    /// Lanes 0 (blue), 1 (green) and 2 (red).
    pub data: [HstxPair; 3],
}

impl HstxPinout {
    /// The pico-sdk default: clock on 12/13, lanes 0-2 on 14/15, 16/17, 18/19.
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

    /// Adafruit Feather RP2350: clock on 14/15, lanes 0-2 on 12/13, 16/17, 18/19.
    ///
    /// If red and blue are swapped, use [`Self::feather_rp2350_lanes_reversed`].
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

    /// [`Self::feather_rp2350`] with lanes 0 and 2 swapped.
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

    /// Swap `+` and `-` in every pair.
    pub const fn inverted(self) -> Self {
        const fn flip(p: HstxPair) -> HstxPair {
            HstxPair::new(p.negative_gpio, p.positive_gpio)
        }
        Self {
            clock: flip(self.clock),
            data: [flip(self.data[0]), flip(self.data[1]), flip(self.data[2])],
        }
    }

    /// True if each of GPIO 12-19 is used once.
    pub const fn is_valid(&self) -> bool {
        const fn bit(gpio: u8) -> u32 {
            if gpio < 32 { 1 << gpio } else { 0 }
        }
        const fn mask(pair: HstxPair) -> u32 {
            bit(pair.positive_gpio) | bit(pair.negative_gpio)
        }
        // Eight pins can only make this mask by being GPIO 12-19 once each.
        mask(self.clock) | mask(self.data[0]) | mask(self.data[1]) | mask(self.data[2])
            == 0xff << 12
    }
}

impl Default for HstxPinout {
    fn default() -> Self {
        Self::pico_sdk_default()
    }
}

// Compile-time tests; `#[test]` would need a host build.
const _: () = {
    assert!(HstxPinout::pico_sdk_default().is_valid());
    assert!(HstxPinout::feather_rp2350().is_valid());
    assert!(HstxPinout::feather_rp2350_lanes_reversed().is_valid());
    assert!(HstxPinout::feather_rp2350().inverted().is_valid());

    // Reused pair.
    let mut dup = HstxPinout::feather_rp2350();
    dup.data[0] = dup.data[1];
    assert!(!dup.is_valid());

    // GPIO outside 12-19.
    let mut out_of_range = HstxPinout::feather_rp2350();
    out_of_range.data[0].positive_gpio = 20;
    assert!(!out_of_range.is_valid());
};

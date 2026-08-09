/**
 * Keeps the Rust-visible mode constants honest.
 *
 * build.rs hard-codes the active geometry for each selected timing so Rust can
 * use it in `const` context. These assertions fail the build if the vendored
 * headers ever disagree - e.g. after bumping vendor/pico_hdmi.
 */

#include "pico_hdmi/video_output.h"

_Static_assert(MODE_H_ACTIVE_PIXELS == PICO_HDMI_RS_ACTIVE_WIDTH,
               "pico-hdmi-rs: ACTIVE_WIDTH in build.rs disagrees with MODE_H_ACTIVE_PIXELS");
_Static_assert(MODE_V_ACTIVE_LINES == PICO_HDMI_RS_ACTIVE_HEIGHT,
               "pico-hdmi-rs: ACTIVE_HEIGHT in build.rs disagrees with MODE_V_ACTIVE_LINES");
_Static_assert(MODE_V_TOTAL_LINES == PICO_HDMI_RS_V_TOTAL,
               "pico-hdmi-rs: V_TOTAL in build.rs disagrees with MODE_V_TOTAL_LINES");

// The scanline callback contract this crate implements assumes RGB565 pairs
// packed into 32-bit words, i.e. an even active width.
_Static_assert(MODE_H_ACTIVE_PIXELS % 2 == 0, "pico-hdmi-rs: active width must be even");

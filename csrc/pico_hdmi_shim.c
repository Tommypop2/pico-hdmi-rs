/**
 * pico-sdk shim for pico-hdmi-rs.
 *
 * The vendored pico_hdmi library is written against the pico-sdk, but a Rust
 * RP2350 program has no SDK runtime: cortex-m-rt owns startup, the vector
 * table and the NVIC, and rp235x-hal owns the clock tree. Linking the SDK's
 * own hardware_* objects would drag in a second runtime (crt0, per-core init,
 * RAM vector table, spin locks, panic/stdio).
 *
 * Instead this file implements the eight SDK entry points pico_hdmi actually
 * calls - verified with `arm-none-eabi-nm --undefined-only` on the compiled
 * objects - directly against the registers, using the SDK's own headers for
 * the register layouts. Everything else pico_hdmi uses from the SDK is either
 * a macro or a `static inline`, so it needs no support code at all.
 *
 * Symbols named `pico_hdmi_rs_*` are this crate's private interface to Rust.
 */

#include "pico.h"

#include "hardware/clocks.h"
#include "hardware/dma.h"
#include "hardware/gpio.h"
#include "hardware/irq.h"
#include "hardware/resets.h"
#include "hardware/structs/clocks.h"
#include "hardware/structs/io_bank0.h"
#include "hardware/structs/pads_bank0.h"

// ============================================================================
// Cortex-M33 NVIC
// ============================================================================
// Deliberately not CMSIS: the SDK's CMSIS stub is not on the include path in a
// Rust build, and these three registers are architecturally fixed.

#define NVIC_ISER ((volatile uint32_t *)0xe000e100u)
#define NVIC_ICER ((volatile uint32_t *)0xe000e180u)
#define NVIC_IPR ((volatile uint8_t *)0xe000e400u)

// ============================================================================
// Clock tree
// ============================================================================
// rp235x-hal configures clk_sys before pico_hdmi is initialised, so the SDK's
// `configured_freq[]` bookkeeping does not exist. Rust seeds the entries it
// knows (clk_sys) via pico_hdmi_rs_set_clock_hz(); clk_hstx is recorded here
// when pico_hdmi configures it.

static uint32_t pico_hdmi_rs_clock_hz[CLK_COUNT];

void pico_hdmi_rs_set_clock_hz(uint32_t clock, uint32_t hz)
{
    if (clock < CLK_COUNT) {
        pico_hdmi_rs_clock_hz[clock] = hz;
    }
}

uint32_t clock_get_hz(clock_handle_t clock)
{
    return (clock < CLK_COUNT) ? pico_hdmi_rs_clock_hz[clock] : 0;
}

/**
 * Only clk_sys and clk_ref have a glitchless mux on RP2350; every other clock
 * generator (including clk_hstx) is aux-only and must be stopped while its
 * source changes.
 */
static inline bool pico_hdmi_rs_has_glitchless_mux(clock_handle_t clock)
{
    return clock == clk_sys || clock == clk_ref;
}

void clock_configure_int_divider(clock_handle_t clock, uint32_t src, uint32_t auxsrc, uint32_t src_freq,
                                 uint32_t int_divider)
{
    // Mirrors the SDK's clock_configure_internal() for the aux-only case, which
    // is the only case pico_hdmi exercises (clk_hstx, src == 0).
    clock_hw_t *hw = &clocks_hw->clk[clock];
    uint32_t div = int_divider << CLOCKS_CLK_GPOUT0_DIV_INT_LSB;

    // Raise the divider before switching source so the destination never sees
    // a frequency above its final one.
    if (div > hw->div) {
        hw->div = div;
    }

    if (pico_hdmi_rs_has_glitchless_mux(clock)) {
        // Not reachable from pico_hdmi; kept faithful in case that changes.
        hw_write_masked(&hw->ctrl, CLOCKS_CLK_REF_CTRL_SRC_VALUE_ROSC_CLKSRC_PH,
                        CLOCKS_CLK_REF_CTRL_SRC_BITS);
        while (!(hw->selected & 1u)) {
            tight_loop_contents();
        }
    } else {
        hw_clear_bits(&hw->ctrl, CLOCKS_CLK_GPOUT0_CTRL_ENABLE_BITS);
        if (pico_hdmi_rs_clock_hz[clock] > 0) {
            // Let enough cycles of the old clock pass for the enable to take
            // effect (the SDK waits 3 cycles of the slowest possible source).
            for (int i = 0; i < 8; i++) {
                __asm volatile("nop");
            }
        }
    }

    hw_write_masked(&hw->ctrl, auxsrc << CLOCKS_CLK_SYS_CTRL_AUXSRC_LSB, CLOCKS_CLK_SYS_CTRL_AUXSRC_BITS);

    if (!pico_hdmi_rs_has_glitchless_mux(clock)) {
        hw_set_bits(&hw->ctrl, CLOCKS_CLK_GPOUT0_CTRL_ENABLE_BITS);
    } else {
        hw_write_masked(&hw->ctrl, src << CLOCKS_CLK_REF_CTRL_SRC_LSB, CLOCKS_CLK_REF_CTRL_SRC_BITS);
        while (!(hw->selected & (1u << src))) {
            tight_loop_contents();
        }
    }

    hw->div = div;
    pico_hdmi_rs_clock_hz[clock] = int_divider ? (src_freq / int_divider) : src_freq;
    (void)src;
}

// ============================================================================
// DMA channel bookkeeping
// ============================================================================
// The SDK's version asserts on double-claim through hardware_claim's spin
// locks. Rust side owns channel allocation policy, so just record the mask and
// let pico_hdmi_rs_claimed_dma_mask() report it.

static uint32_t pico_hdmi_rs_dma_claimed;

void dma_channel_claim(uint channel)
{
    pico_hdmi_rs_dma_claimed |= 1u << channel;
}

uint32_t pico_hdmi_rs_claimed_dma_mask(void)
{
    return pico_hdmi_rs_dma_claimed;
}

// ============================================================================
// GPIO pad / function control
// ============================================================================
// Only the HSTX pins (GPIO 12-19) are touched, and only by pico_hdmi's
// hstx_pins.c. rp235x-hal never owns these pins in a pico-hdmi-rs program.

void gpio_set_function(uint gpio, gpio_function_t fn)
{
    // Enable the input buffer and clear the output disable, exactly as the SDK
    // does, then point the funcsel at HSTX and drop the RP2350 pad isolation
    // latch (which is set out of reset and would otherwise gate the pin).
    hw_write_masked(&pads_bank0_hw->io[gpio], PADS_BANK0_GPIO0_IE_BITS,
                    PADS_BANK0_GPIO0_IE_BITS | PADS_BANK0_GPIO0_OD_BITS);
    io_bank0_hw->io[gpio].ctrl = ((uint32_t)fn) << IO_BANK0_GPIO0_CTRL_FUNCSEL_LSB;
    hw_clear_bits(&pads_bank0_hw->io[gpio], PADS_BANK0_GPIO0_ISO_BITS);
}

/// Only reached with the `frank-pads` feature, which turns the input buffers off
/// on the HSTX pads.
void gpio_set_input_enabled(uint gpio, bool enabled)
{
    if (enabled) {
        hw_set_bits(&pads_bank0_hw->io[gpio], PADS_BANK0_GPIO0_IE_BITS);
    } else {
        hw_clear_bits(&pads_bank0_hw->io[gpio], PADS_BANK0_GPIO0_IE_BITS);
    }
}

void gpio_set_slew_rate(uint gpio, enum gpio_slew_rate slew)
{
    hw_write_masked(&pads_bank0_hw->io[gpio], (uint32_t)slew << PADS_BANK0_GPIO0_SLEWFAST_LSB,
                    PADS_BANK0_GPIO0_SLEWFAST_BITS);
}

void gpio_set_drive_strength(uint gpio, enum gpio_drive_strength drive)
{
    hw_write_masked(&pads_bank0_hw->io[gpio], (uint32_t)drive << PADS_BANK0_GPIO0_DRIVE_LSB,
                    PADS_BANK0_GPIO0_DRIVE_BITS);
}

// ============================================================================
// Interrupts
// ============================================================================
// cortex-m-rt owns the vector table, so there is no RAM vector to patch.
// pico_hdmi's handler is stashed here and dispatched from the Rust
// `DMA_IRQ_0` handler via pico_hdmi_rs_dispatch_dma_irq_0().
//
// NVIC enable/priority registers are banked per core, and pico_hdmi calls
// these from video_output_core1_run(), so the DMA IRQ lands on core 1 - which
// is exactly where the scanline ISR must run.

static irq_handler_t pico_hdmi_rs_dma_irq_0_handler;

void irq_set_exclusive_handler(uint num, irq_handler_t handler)
{
    if (num == DMA_IRQ_0) {
        pico_hdmi_rs_dma_irq_0_handler = handler;
    }
    // Any other IRQ would be a pico_hdmi change this shim has not accounted
    // for; silently ignoring it is safer than patching a vector table that
    // cortex-m-rt keeps in flash.
}

void irq_set_priority(uint num, uint8_t hardware_priority)
{
    NVIC_IPR[num] = hardware_priority;
}

void irq_set_enabled(uint num, bool enabled)
{
    if (enabled) {
        NVIC_ISER[num / 32] = 1u << (num % 32);
    } else {
        NVIC_ICER[num / 32] = 1u << (num % 32);
        __asm volatile("dsb 0xf" ::: "memory");
        __asm volatile("isb 0xf" ::: "memory");
    }
}

// In RAM, like pico_hdmi's own ISR: this runs once per scanline, and an XIP
// flash fetch here would add jitter to the whole chain.
void __scratch_x("") pico_hdmi_rs_dispatch_dma_irq_0(void)
{
    irq_handler_t handler = pico_hdmi_rs_dma_irq_0_handler;
    if (handler) {
        handler();
    }
}

bool pico_hdmi_rs_dma_irq_0_installed(void)
{
    return pico_hdmi_rs_dma_irq_0_handler != NULL;
}

// ============================================================================
// Peripheral reset
// ============================================================================

/**
 * Bring a block out of reset, but only if it is still held there.
 *
 * Skipping blocks that are already up matters: rp235x-hal's DMA driver resets
 * the whole DMA block when it hands out channels, so if the application has
 * already done that, re-resetting it here would wipe its configuration.
 */
static void pico_hdmi_rs_unreset_if_held(reset_num_t block)
{
    if (resets_hw->reset & (1u << block)) {
        unreset_block_num_wait_blocking(block);
    }
}

/**
 * Release every block pico_hdmi touches from reset.
 *
 * RESETS_RESET comes out of power-on with all 29 blocks held (0x1fffffff). The
 * pico-sdk runtime unresets almost everything during boot, but a Rust program
 * has no such runtime: rp235x-hal only unresets the blocks whose drivers you
 * actually construct. Any register access to a block still in reset is a bus
 * fault, so without this, core 1 dies inside video_output_core1_run() the
 * moment it configures a DMA channel.
 *
 * - HSTX: no rp235x-hal driver exists at all.
 * - DMA: only unreset by `DMA::split()`, which a pico-hdmi-rs program need
 *   never call, since pico_hdmi programs channels 0/1 directly.
 * - BUSCTRL: core1_run raises the DMA's bus priority through it.
 * - IO_BANK0 / PADS_BANK0: usually already up via `gpio::Pins::new`, but not
 *   if the application never takes any pins.
 */
void pico_hdmi_rs_unreset_blocks(void)
{
    pico_hdmi_rs_unreset_if_held(RESET_HSTX);
    pico_hdmi_rs_unreset_if_held(RESET_DMA);
    pico_hdmi_rs_unreset_if_held(RESET_BUSCTRL);
    pico_hdmi_rs_unreset_if_held(RESET_IO_BANK0);
    pico_hdmi_rs_unreset_if_held(RESET_PADS_BANK0);
}

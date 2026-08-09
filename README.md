# pico-hdmi-rs

Rust bindings to [`pico_hdmi`](https://github.com/fliperama86/pico_hdmi), an HDMI/DVI
output library for the RP2350 that drives the chip's HSTX peripheral with hardware TMDS
encoding.

The crate gives you three things:

* **`init`** - configure `clk_hstx`, the HSTX pinout, DMA and the command lists from core 0.
* **`VideoCore1::run`** - the scanout loop, to be moved onto core 1, where it stays forever.
* **`Framebuffer`** - an RGB565 framebuffer handle that core 0 keeps and draws into while
  core 1 scans it out.

The C library is vendored (`vendor/pico_hdmi`, Unlicense) and compiled by `build.rs`. No
part of the pico-sdk is compiled or linked: the eight SDK functions `pico_hdmi` calls are
implemented directly against the registers in `csrc/pico_hdmi_shim.c`, so `cortex-m-rt`
keeps ownership of startup, the vector table and the NVIC, and `rp235x-hal` keeps
ownership of the clock tree.

## Requirements

* An RP2350 target: `thumbv8m.main-none-eabihf`.
* `arm-none-eabi-gcc` on `PATH` (or `CC_thumbv8m.main-none-eabihf` set).
  `scoop install gcc-arm-none-eabi`, or the Arm GNU Toolchain installer.
* `PICO_SDK_PATH` pointing at a pico-sdk checkout (2.0 or newer). Headers only - the SDK
  is never built.

## Quick start

```rust,ignore
use pico_hdmi_rs::{Config, HstxPinout, StaticFramebuffer};
use rp235x_hal::{self as hal, Clock, multicore::{Multicore, Stack}, pac};

static FB: StaticFramebuffer<{ 320 * 240 }> = StaticFramebuffer::new();
static mut CORE1_STACK: Stack<4096> = Stack::new();

let mut pac = pac::Peripherals::take().unwrap();
let mut watchdog = hal::Watchdog::new(pac.WATCHDOG);

// 126 MHz, not the hal's default 150 MHz: the pixel clock is clk_sys / 5.
let clocks = pico_hdmi_rs::clocks::init_clocks_and_plls(
    12_000_000, pac.XOSC, pac.CLOCKS, pac.PLL_SYS, pac.PLL_USB,
    &mut pac.RESETS, &mut watchdog,
).unwrap();

let (mut fb, video) = pico_hdmi_rs::init(
    Config::new(clocks.system_clock.freq().to_Hz())
        .with_pinout(HstxPinout::feather_rp2350()),
    &mut pac.RESETS,
    FB.take().unwrap(),
    320,
    240,
).unwrap();

// Hand scanout to core 1.
let mut sio = hal::Sio::new(pac.SIO);
let mut mc = Multicore::new(&mut pac.PSM, &mut pac.PPB, &mut sio.fifo);
let stack = unsafe { (&mut *core::ptr::addr_of_mut!(CORE1_STACK)).take().unwrap() };
mc.cores()[1].spawn(stack, move || video.run()).unwrap();

// Core 0 owns the pixels.
loop {
    fb.wait_for_vsync();
    fb.clear(0x001f);
    fb.fill_rect(20, 20, 64, 64, 0xffe0);
}
```

## Framebuffer, scaling and the zero-copy path

A 640x480 RGB565 framebuffer would be 600 KiB, more than the RP2350 has. So the
framebuffer is normally smaller than the output and is scaled up by an integer factor:
both dimensions must divide the active geometry exactly, and the width must be even.

| Feature | Output | Framebuffer that fits | Scale |
|---|---|---|---|
| `mode-640x480` (default) | 640x480p60 | 320x240 (150 KiB) | 2 x 2 |
| `mode-640x480` | 640x480p60 | 320x480, 640x240, ... | 2 x 1, 1 x 2 |
| `mode-320x240` | 320x240p60 (15 kHz) | 320x240 | 4 x 1 (mode-inherent) |
| `mode-1280x720` | 1280x720p60 | 320x180, 640x360 (450 KiB) | 4 x 4, 2 x 2 |

Two ways the pixels reach HSTX, chosen automatically and reported by
`Framebuffer::scanout()`:

* **`Scanout::Direct`** - DMA reads framebuffer rows directly and the HSTX expander
  doubles each pixel in hardware. Zero CPU time per scanline. Selected when the
  `precomposed` feature is on (default), DVI mode is on (default), and the horizontal
  scale is exactly 2 - i.e. the recommended 320x240-into-640x480 setup.
* **`Scanout::Blit`** - the scanline interrupt expands one row into `pico_hdmi`'s line
  buffer, replicating pixels. Used for every other scale factor, and whenever HDMI audio
  islands are enabled. Costs real cycles on core 1 inside a hard per-line deadline, so
  the hot paths are placed in RAM rather than XIP flash.

There is a single buffer, so mid-frame writes can tear. `wait_for_vsync()` is the simple
fix; `in_vertical_blanking()` is there for finer control.

## Modes

Select exactly one timing feature. Non-default choices need
`default-features = false`, since `mode-640x480` is a default:

```toml
pico-hdmi-rs = { version = "0.1", default-features = false, features = ["mode-320x240", "precomposed"] }
```

Other features: `embedded-graphics` implements `DrawTarget` (`Rgb565`) for `Framebuffer`;
`frank-pads` switches the HSTX pads to 2 mA / slow slew, worth trying if a sink struggles
to lock; `examples` is only for building this crate's own examples
(`cargo build --release --example feather_bouncing_box --features examples`).

`mode-1280x720` also accepts `mode-720p50` or `mode-720p-rb`. Both 720p variants run
`clk_sys` at 320-372 MHz and need the core voltage raised first (`POWMAN`); `rp235x-hal`
0.4 has no regulator driver, so that part is on you. `clocks::NEEDS_OVERVOLT` reports it.

## What the crate takes over

* **DMA channels 0 and 1** (`DMA_CHANNELS_USED`) - do not hand these to `rp235x_hal::dma`.
* **`DMA_IRQ_0`** - the crate defines this handler and dispatches into the C ISR. Your
  application must not define one; use `DMA_IRQ_1` for its own DMA work.
* **GPIO 12-19** - the HSTX pads, in whichever order the pinout maps them.
* **Core 1** - once `run()` is called it never returns.
* **`clk_hstx`** - reconfigured from `clk_sys` during `init`.

Nothing else: `rp235x-hal` still owns the clock tree, the timer, and every other pin.

## Pinouts

`HstxPinout::feather_rp2350()` matches the Adafruit Feather RP2350 HSTX port (clock on
GPIO 14/15; TMDS 0/1/2 on 12/13, 16/17, 18/19). `data[]` indices are TMDS channels, so
`data[0]` is blue. Some board documents number the pairs in GPIO order instead and call
GPIO 18/19 "D0"; if red and blue come out swapped, use
`HstxPinout::feather_rp2350_lanes_reversed()`. `HstxPinout::pico_sdk_default()` is the
stock GPIO 12-19 order, and `.inverted()` flips every pair's polarity.

## HDMI audio

`Config::with_hdmi_audio(rate)` turns data islands on; queueing audio packets is then done
through the raw `hstx_di_queue_*` / `hstx_packet_*` entry points in the `ffi` module,
following upstream's `bouncing_box` example. Runtime mode switching
(`video_output_rt.c`) is vendored but not yet wired up.

## Updating the vendored library

`vendor/pico_hdmi` is pinned at upstream commit `f143f84`. `update-vendor.ps1` refetches
it; the `_Static_assert`s in `csrc/mode_assert.c` fail the build if the timing constants
`build.rs` mirrors ever drift from the headers.

## Licence

This crate: MIT. Vendored `pico_hdmi`: Unlicense (`vendor/pico_hdmi/LICENSE`).

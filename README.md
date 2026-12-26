# pico-hdmi-rs

Rust bindings to [`pico_hdmi`](https://github.com/fliperama86/pico_hdmi): HDMI/DVI output
from the RP2350's HSTX peripheral. Core 1 runs scanout; core 0 draws into an RGB565
framebuffer.

The C library is vendored and built by `build.rs`. Only the pico-sdk's headers are used, so
`cortex-m-rt` and `rp235x-hal` keep control of startup, interrupts and clocks.

## Requirements

* Target `thumbv8m.main-none-eabihf`
* `arm-none-eabi-gcc` on `PATH`
* `PICO_SDK_PATH` pointing at a pico-sdk checkout (2.0 or newer)

## Usage

```rust,ignore
static FB: StaticFramebuffer<{ 320 * 240 }> = StaticFramebuffer::new();
static mut CORE1_STACK: Stack<4096> = Stack::new();

// Sets clk_sys to what the video mode needs (126 MHz for 640x480).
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

let mut mc = Multicore::new(&mut pac.PSM, &mut pac.PPB, &mut sio.fifo);
let stack = unsafe { (*core::ptr::addr_of!(CORE1_STACK)).take().unwrap() };
mc.cores()[1].spawn(stack, move || video.run()).unwrap();

loop {
    fb.wait_for_vsync();
    fb.clear(0x001f);
    fb.fill_rect(20, 20, 64, 64, 0xffe0);
}
```

To avoid tearing, use `init_double_buffered` and call `fb.swap()` after each frame. It waits
for vsync, and the buffer you get back holds an old frame, so redraw all of it.

## Examples

For the Adafruit Feather RP2350:

* `feather_bouncing_box` - minimal animation
* `square_box` - static test picture, with pass/fail on the LED
* `rendy3d_cube` - spinning cube, double buffered

```text
cargo build --release --example square_box --features examples
```

Building any example needs [Rendy3D](https://github.com/Tommypop2/Rendy3D) checked out at
`../software-renderer`.

Attaching or detaching `probe-rs` while the picture is up stops scanout until the next reset.

## Features

Pick one video mode. Any mode other than the default needs `default-features = false`.

| Feature | Output | `clk_sys` | Typical framebuffer |
|---|---|---|---|
| `mode-640x480` (default) | 640x480p60 | 126 MHz | 320x240 |
| `mode-320x240` | 320x240p60 | 126 MHz | 320x240 |
| `mode-1280x720` | 1280x720p60 | 372 MHz | 320x180 |
| + `mode-720p50` | 1280x720p50 | 372 MHz | 320x180 |
| + `mode-720p-rb` | 1280x720p60, reduced blanking | 320 MHz | 320x180 |

The framebuffer is scaled up by whole-number factors; its width must be even. The 720p modes
need the core voltage raised first, which this crate does not do.

* `precomposed` (default) - required by `Config::zero_copy`, which is experimental and gave no
  picture on a Feather RP2350
* `embedded-graphics` - implements `DrawTarget` for `Framebuffer`
* `defmt` - implements `Format` for `Error`
* `frank-pads` - 2 mA, slow-slew HSTX pads

HDMI audio is not usable yet: the bindings do not cover upstream's audio packet functions.

## Reserved hardware

* Core 1, GPIO 12-19 and `clk_hstx`
* DMA channels 0 and 1. Call `DMA::split()` before `init`, because it resets the DMA block.
* `DMA_IRQ_0`. Use `DMA_IRQ_1` for your own DMA.

## Updating the vendored library

Run `update-vendor.ps1`, then record the new commit in `vendor/UPSTREAM.md`.

## Licence

MIT. Vendored `pico_hdmi`: Unlicense.

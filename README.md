# pico-hdmi-rs

This repo is my first experiment with using agents to write RP2350 firmware to see what interesting limitations present themselves that aren't present in agentic development normally.

I have tested all the non-720p modes and they seem to work properly on my display (Dell SE2426HG). However, all of this code is agent-written/agent-ported so should be treated as such. Don't trust that it will work consistently for anything critical!

The original version of this crate wrapped the excellent [`pico_hdmi`](https://github.com/fliperama86/pico_hdmi) and the current version contains substantial portions that are ported from it. As such, this project would not be possible without [`pico_hdmi`](https://github.com/fliperama86/pico_hdmi).

The rest of this README is agent-written but deliberately terse and human-comprehensible. For more detailed API reference, see docs.rs or the examples.

## Crate docs

DVI video over HDMI for the RP2350, in pure Rust. Core 1 runs scanout; core 0 draws into an
RGB565 framebuffer. No audio.

## Usage

```rust,ignore
static FB: StaticFramebuffer<320, 240> = StaticFramebuffer::new();

let (mut fb, video) = pico_hdmi_rs::init(config, hstx, &mut pac.RESETS, &FB).unwrap();
multicore.cores()[1].spawn(stack, move || video.run()).unwrap();

loop {
    fb.wait_for_vsync();
    fb.clear(0x001f);
    fb.fill_rect(20, 20, 64, 64, 0xffe0);
}
```

Complete programs, for the Adafruit Feather RP2350:

- [`square_box`](examples/square_box.rs) - a static picture; start here
- [`feather_bouncing_box`](examples/feather_bouncing_box.rs) - animation
- [`rendy3d_cube`](examples/rendy3d_cube.rs) - double buffering, to prevent tearing
- [`rendy3d_textured`](examples/rendy3d_textured/main.rs) - a textured low-poly model with a depth buffer
- [`scanout_test`](examples/scanout_test.rs) - hardware test, reporting on the LED

```text
cargo build --release --example square_box --features examples
```

Building them needs [Rendy3D](https://github.com/Tommypop2/Rendy3D) at `../software-renderer`.

- Use `opt-level = 2` or higher, even in dev builds, or scanout may miss its deadlines.
- Attaching or detaching `probe-rs` briefly interrupts the picture.

## Features

Pick one video mode; set `default-features = false` for any but the default.

| Feature                  | Output                        | `clk_sys` |
| ------------------------ | ----------------------------- | --------- |
| `mode-640x480` (default) | 640x480p60                    | 126 MHz   |
| `mode-320x240`           | 320x240p60                    | 126 MHz   |
| `mode-1280x720`          | 1280x720p60                   | 372 MHz   |
| + `mode-720p50`          | 1280x720p50                   | 372 MHz   |
| + `mode-720p-rb`         | 1280x720p60, reduced blanking | 320 MHz   |

> **720p is not recommended.** It runs the RP2350 at over twice its rated 150 MHz. The only 720p
> mode tested, `mode-720p-rb`, crashed. The cause is unconfirmed, but upstream found that flash
> reads fail at 372 MHz, and runs its 720p examples from RAM. It also raises the core voltage: above
> 1.21 V, the chip's absolute maximum, that can cause permanent damage. Use at your own risk.

- `embedded-graphics` - `DrawTarget` for `Framebuffer`
- `defmt` - `Format` for `Error`
- `frank-pads` - 2 mA, slow-slew HSTX pads

## Reserved hardware

- Core 1, GPIO 12-19, `clk_hstx`, `DMA_IRQ_0`
- DMA channels 0 and 1. Call `DMA::split()` before `init`, as it resets all channels.

## Showcase

### Displaying a spinning cube - rendered using [Rendy3D](https://github.com/Tommypop2/Rendy3D)

[https://github.com/user-attachments/assets/](https://github.com/user-attachments/assets/5cef4c5c-813e-45da-a100-8bff444dc41f)

## Licence

MIT. Ported from [`pico_hdmi`](https://github.com/fliperama86/pico_hdmi) (Unlicense); the
`pico-hdmi-wrapper` branch wraps the original C.

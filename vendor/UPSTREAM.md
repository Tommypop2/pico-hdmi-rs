# Vendored upstream

`pico_hdmi/` is a verbatim copy of a subset of
<https://github.com/fliperama86/pico_hdmi>, pinned at:

| | |
|---|---|
| commit | `f143f8453c440670cb6b18a9d857d94abf71d734` |
| date | 2026-08-06 |
| subject | `scanout: centre the 720p scanline beam on the source line` |
| licence | Unlicense (`pico_hdmi/LICENSE`) |

Vendored rather than submoduled so that `cargo build` needs nothing but a C
compiler and the pico-sdk headers.

## Contents

Everything the library needs, plus the upstream `CMakeLists.txt` for reference
(the compile-time options it declares are mirrored by `build.rs`). Upstream's
`examples/`, `docs/` and CI are not copied.

`src/video_output_rt.c` (runtime mode switching) is vendored but not compiled:
`build.rs` always uses the compile-time backend `src/video_output.c`.

## Updating

```powershell
.\update-vendor.ps1 -Commit <sha>
```

Then rebuild. The `_Static_assert`s in `csrc/mode_assert.c` fail the build if the
mode geometry that `build.rs` mirrors has drifted, and
`csrc/pico_hdmi_shim.c` documents the pico-sdk entry points upstream is expected
to call - if upstream starts calling a new one, the link will fail with an
undefined symbol, which is the signal to extend the shim:

```powershell
arm-none-eabi-nm --undefined-only target\thumbv8m.main-none-eabihf\release\build\pico-hdmi-rs-*\out\libpico_hdmi.a
```

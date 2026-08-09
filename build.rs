//! Compiles the vendored `pico_hdmi` C library plus the small pico-sdk shim.
//!
//! Requirements:
//!   * `PICO_SDK_PATH` pointing at a pico-sdk checkout (>= 2.0), for headers only.
//!     No part of the SDK is compiled or linked; see `csrc/pico_hdmi_shim.c`.
//!   * An `arm-none-eabi-gcc` on `PATH` (or `CC_thumbv8m.main-none-eabihf` set).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

struct Mode {
    /// `MODE_H_ACTIVE_PIXELS` - HSTX pixels per active line.
    active_width: u32,
    /// `MODE_V_ACTIVE_LINES`.
    active_height: u32,
    /// `MODE_V_TOTAL_LINES`.
    v_total: u32,
    /// Horizontal pixel repetition baked into the mode (4 for the 240p mode).
    mode_repeat: u32,
    /// `clk_sys` this timing profile is derived from.
    sys_clock_hz: u32,
    /// Nominal refresh rate in milli-Hz.
    refresh_mhz: u32,
    defines: &'static [&'static str],
    name: &'static str,
}

fn select_mode() -> Mode {
    let m320 = env::var_os("CARGO_FEATURE_MODE_320X240").is_some();
    let m640 = env::var_os("CARGO_FEATURE_MODE_640X480").is_some();
    let m720 = env::var_os("CARGO_FEATURE_MODE_1280X720").is_some();
    let p50 = env::var_os("CARGO_FEATURE_MODE_720P50").is_some();
    let rb = env::var_os("CARGO_FEATURE_MODE_720P_RB").is_some();

    let selected = [m320, m640, m720].iter().filter(|x| **x).count();
    if selected != 1 {
        panic!(
            "pico-hdmi-rs: select exactly one of the features `mode-640x480`, \
             `mode-320x240`, `mode-1280x720` (got {selected}). Remember to pass \
             `default-features = false` when choosing a non-default mode."
        );
    }
    if (p50 || rb) && !m720 {
        panic!("pico-hdmi-rs: `mode-720p50` / `mode-720p-rb` require `mode-1280x720`");
    }
    if p50 && rb {
        panic!("pico-hdmi-rs: `mode-720p50` and `mode-720p-rb` are mutually exclusive");
    }

    if m320 {
        // 1280x240 quad-clock 240p: each logical pixel is emitted 4x.
        Mode {
            active_width: 1280,
            active_height: 240,
            v_total: 240 + 4 + 4 + 14,
            mode_repeat: 4,
            sys_clock_hz: 126_000_000,
            refresh_mhz: 60_000,
            defines: &["VIDEO_MODE_320x240"],
            name: "320x240p60",
        }
    } else if m720 && rb {
        Mode {
            active_width: 1280,
            active_height: 720,
            v_total: 720 + 3 + 5 + 13,
            mode_repeat: 1,
            sys_clock_hz: 320_000_000,
            refresh_mhz: 59_979,
            defines: &["VIDEO_MODE_1280x720", "VIDEO_MODE_720P_RB"],
            name: "1280x720p60 (CVT-RB)",
        }
    } else if m720 && p50 {
        Mode {
            active_width: 1280,
            active_height: 720,
            v_total: 750,
            mode_repeat: 1,
            sys_clock_hz: 372_000_000,
            refresh_mhz: 50_000,
            defines: &["VIDEO_MODE_1280x720", "VIDEO_MODE_50HZ"],
            name: "1280x720p50",
        }
    } else if m720 {
        Mode {
            active_width: 1280,
            active_height: 720,
            v_total: 750,
            mode_repeat: 1,
            sys_clock_hz: 372_000_000,
            refresh_mhz: 60_000,
            defines: &["VIDEO_MODE_1280x720"],
            name: "1280x720p60",
        }
    } else {
        debug_assert!(m640);
        Mode {
            active_width: 640,
            active_height: 480,
            v_total: 525,
            mode_repeat: 1,
            sys_clock_hz: 126_000_000,
            refresh_mhz: 60_000,
            defines: &[],
            name: "640x480p60",
        }
    }
}

/// pico-sdk include directories. The SDK's build normally generates
/// `pico/config_autogen.h` and `pico/version.h`; we generate equivalents.
fn sdk_includes(sdk: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for group in ["common", "rp2_common", "rp2350"] {
        let dir = sdk.join("src").join(group);
        let entries = fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()));
        let mut group_dirs: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path().join("include"))
            .filter(|p| p.is_dir())
            .collect();
        group_dirs.sort();
        out.extend(group_dirs);
    }
    out.push(sdk.join("src/boards/include"));
    out
}

fn sdk_version(sdk: &Path) -> (u32, u32, u32) {
    let path = sdk.join("pico_sdk_version.cmake");
    let text = fs::read_to_string(&path).unwrap_or_default();
    let field = |key: &str| -> u32 {
        text.lines()
            .find_map(|l| {
                let l = l.trim();
                let rest = l.strip_prefix(&format!("set({key} "))?;
                rest.trim_end_matches(')').trim().parse().ok()
            })
            .unwrap_or(0)
    };
    let v = (
        field("PICO_SDK_VERSION_MAJOR"),
        field("PICO_SDK_VERSION_MINOR"),
        field("PICO_SDK_VERSION_REVISION"),
    );
    if v.0 == 0 { (2, 0, 0) } else { v }
}

fn write_generated_headers(gen_dir: &Path, sdk: &Path) {
    fs::create_dir_all(gen_dir.join("pico")).unwrap();
    let (maj, min, rev) = sdk_version(sdk);

    // Normally produced by the SDK's CMake build. Only the handful of settings
    // the compiled translation units actually consult are pinned here.
    fs::write(
        gen_dir.join("pico/config_autogen.h"),
        "\
// Generated by pico-hdmi-rs/build.rs - replaces the pico-sdk CMake artefact.
#ifndef _PICO_CONFIG_AUTOGEN_H
#define _PICO_CONFIG_AUTOGEN_H
#define PICO_RP2350 1
#define PICO_32BIT 1
#define PICO_ARM 1
#define PICO_RISCV 0
#define PICO_ON_DEVICE 1
#define PICO_NO_HARDWARE 0
#define PICO_NO_FPGA_CHECK 1
// The Rust runtime (cortex-m-rt) owns startup, the vector table and stdio.
#define PICO_RUNTIME_INIT_PER_CORE_ENABLE_COPROCESSORS 0
#define PICO_ENTER_USB_BOOT_ON_EXIT 0
#endif
",
    )
    .unwrap();

    fs::write(
        gen_dir.join("pico/version.h"),
        format!(
            "\
// Generated by pico-hdmi-rs/build.rs - replaces the pico-sdk CMake artefact.
#ifndef _PICO_VERSION_H
#define _PICO_VERSION_H
#define PICO_SDK_VERSION_MAJOR {maj}
#define PICO_SDK_VERSION_MINOR {min}
#define PICO_SDK_VERSION_REVISION {rev}
#define PICO_SDK_VERSION_STRING \"{maj}.{min}.{rev}\"
#endif
"
        ),
    )
    .unwrap();
}

/// Rust-visible mirror of the mode's compile-time constants. Kept honest by
/// the `_Static_assert`s in `csrc/mode_assert.c`.
fn write_mode_consts(out: &Path, mode: &Mode, precomposed: bool) {
    let Mode {
        active_width,
        active_height,
        v_total,
        mode_repeat,
        sys_clock_hz,
        refresh_mhz,
        name,
        ..
    } = mode;
    fs::write(
        out.join("mode_consts.rs"),
        format!(
            r#"// @generated by build.rs - do not edit.

/// Human-readable name of the compiled-in output timing.
pub const MODE_NAME: &str = "{name}";

/// HSTX pixels emitted per active line (`MODE_H_ACTIVE_PIXELS`).
///
/// For the 240p mode this is 4x the logical width, because that timing repeats
/// every logical pixel four times to reach a 15 kHz line rate.
pub const ACTIVE_WIDTH: u32 = {active_width};

/// Active lines per frame (`MODE_V_ACTIVE_LINES`).
pub const ACTIVE_HEIGHT: u32 = {active_height};

/// Total lines per frame including blanking (`MODE_V_TOTAL_LINES`).
pub const V_TOTAL: u32 = {v_total};

/// Horizontal pixel repetition inherent to the timing (4 for 240p, else 1).
pub const MODE_PIXEL_REPEAT: u32 = {mode_repeat};

/// Logical output resolution, i.e. distinct pixels the sink displays.
pub const LOGICAL_WIDTH: u32 = ACTIVE_WIDTH / MODE_PIXEL_REPEAT;

/// `clk_sys` frequency this timing is derived from. [`init`] rejects any other
/// frequency unless [`Config::allow_clock_mismatch`] is set.
pub const REQUIRED_SYS_CLOCK_HZ: u32 = {sys_clock_hz};

/// Nominal refresh rate in milli-hertz (59_979 means 59.979 Hz).
pub const REFRESH_MILLIHZ: u32 = {refresh_mhz};

/// Whether the crate was built with the `precomposed` feature, which is what
/// makes the zero-copy [`Scanout::Direct`] path available.
pub const PRECOMPOSED: bool = {precomposed};
"#
        ),
    )
    .unwrap();
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let target = env::var("TARGET").unwrap_or_default();
    let mode = select_mode();
    let precomposed = env::var_os("CARGO_FEATURE_PRECOMPOSED").is_some();

    write_mode_consts(&out, &mode, precomposed);

    // Examples are linked by cortex-m-rt's link.x, which needs a `memory.x` on
    // the linker search path. Emitting one unconditionally would put a memory
    // map on every dependent's search path too, so it is opt-in.
    if env::var_os("CARGO_FEATURE_EXAMPLES").is_some() {
        fs::copy(manifest.join("memory.x"), out.join("memory.x")).unwrap();
        println!("cargo:rustc-link-search={}", out.display());
        println!("cargo:rerun-if-changed=memory.x");
    }

    // Host builds (docs.rs, `cargo check` on the host, rust-analyzer) stop here:
    // there is nothing to cross-compile for and no toolchain to find.
    if !target.starts_with("thumbv8m") {
        println!(
            "cargo:warning=pico-hdmi-rs: target `{target}` is not an RP2350 target; \
             skipping the C build. Only the Rust-side constants are available."
        );
        println!("cargo:rustc-cfg=pico_hdmi_no_c");
        emit_rerun(&manifest);
        return;
    }

    let sdk = PathBuf::from(env::var_os("PICO_SDK_PATH").unwrap_or_else(|| {
        panic!(
            "pico-hdmi-rs: PICO_SDK_PATH is not set. Point it at a pico-sdk \
             checkout (>= 2.0); its headers describe the RP2350 registers this \
             crate compiles against."
        )
    }));
    if !sdk.join("src/rp2350/hardware_structs/include").is_dir() {
        panic!(
            "pico-hdmi-rs: {} does not look like a pico-sdk checkout \
             (missing src/rp2350/hardware_structs/include)",
            sdk.display()
        );
    }

    let gen_dir = out.join("generated");
    write_generated_headers(&gen_dir, &sdk);

    let vendor = manifest.join("vendor/pico_hdmi");
    let board_header = env::var("PICO_BOARD_HEADER_FILE")
        .unwrap_or_else(|_| "boards/pico2.h".to_string());

    let mut build = cc::Build::new();
    build
        .std("gnu11")
        .include(&gen_dir)
        .include(vendor.join("include"))
        .include(vendor.join("src"))
        .include(manifest.join("csrc"));
    for inc in sdk_includes(&sdk) {
        build.include(inc);
    }

    build
        .define("PICO_RP2350", "1")
        .define("PICO_BOARD_HEADER_FILE", Some(format!("\"{board_header}\"").as_str()))
        // The SDK's assert/panic plumbing is not linked in; compile it out.
        .define("NDEBUG", None)
        // `__scratch_x`/`__scratch_y` normally target the RP2350's dedicated
        // 4 KiB SRAM banks via the SDK's linker script. cortex-m-rt has no such
        // output sections, so redirect them into `.data`, which it already
        // copies to RAM at startup - keeping the scanline ISR out of XIP flash.
        .define("__scratch_x(group)", "__attribute__((section(\".data.pico_hdmi_scratch_x\")))")
        .define("__scratch_y(group)", "__attribute__((section(\".data.pico_hdmi_scratch_y\")))")
        .define(
            "PICO_HDMI_PRECOMPOSED_ACTIVE_LINES",
            if precomposed { "1" } else { "0" },
        )
        // Upstream's CMake defaults, spelled out so they do not depend on
        // `#if UNDEFINED` evaluating to 0.
        .define("PICO_HDMI_EXACT_AUDIO_PACING", "1")
        .define("PICO_HDMI_LINE_BUFFER_IN_SCRATCH_Y", "0")
        .define(
            "PICO_HDMI_FRANK_PAD_CONFIG",
            if env::var_os("CARGO_FEATURE_FRANK_PADS").is_some() { "1" } else { "0" },
        )
        // Mirrors of the Rust constants, checked by csrc/mode_assert.c.
        .define("PICO_HDMI_RS_ACTIVE_WIDTH", mode.active_width.to_string().as_str())
        .define("PICO_HDMI_RS_ACTIVE_HEIGHT", mode.active_height.to_string().as_str())
        .define("PICO_HDMI_RS_V_TOTAL", mode.v_total.to_string().as_str());
    for def in mode.defines {
        build.define(def, None);
    }

    build
        .flag("-mcpu=cortex-m33")
        .flag("-mfloat-abi=hard")
        .flag("-mfpu=fpv5-sp-d16")
        .flag("-ffunction-sections")
        .flag("-fdata-sections")
        // Rust's compiler_builtins supplies memcpy/memset; nothing else from
        // libc is referenced, so no newlib is linked.
        .flag("-fno-builtin-malloc")
        .opt_level(2)
        .warnings(false);

    build
        .file(vendor.join("src/video_output.c"))
        .file(vendor.join("src/hstx_packet.c"))
        .file(vendor.join("src/hstx_data_island_queue.c"))
        .file(vendor.join("src/hstx_pins.c"))
        .file(manifest.join("csrc/pico_hdmi_shim.c"))
        .file(manifest.join("csrc/mode_assert.c"));

    build.compile("pico_hdmi");

    println!("cargo:rustc-cfg=pico_hdmi_c");
    emit_rerun(&manifest);
}

fn emit_rerun(manifest: &Path) {
    println!("cargo::rustc-check-cfg=cfg(pico_hdmi_c)");
    println!("cargo::rustc-check-cfg=cfg(pico_hdmi_no_c)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=csrc");
    println!("cargo:rerun-if-changed=vendor/pico_hdmi/src");
    println!("cargo:rerun-if-changed=vendor/pico_hdmi/include");
    println!("cargo:rerun-if-env-changed=PICO_SDK_PATH");
    println!("cargo:rerun-if-env-changed=PICO_BOARD_HEADER_FILE");
    let _ = manifest;
}

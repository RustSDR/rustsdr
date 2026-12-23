//! Builds the vendored faad2 2.11.4 (faad2/libfaad, GPL-2.0-or-later) with the defines its CMake
//! build uses, plus DRM_SUPPORT (its DRM audio mode, which leaves the other object types as they
//! are), and the vendored libxaac decoder (libxaac/, Apache-2.0; xHE-AAC/USAC for DRM) with the
//! files and defines of its own x86 build (plain C, no assembly), so no system library is needed.
//! Nothing is built for wasm32 (see src/lib.rs).

fn c_files(dir: &str) -> Vec<std::path::PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .expect(dir)
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "c"))
        .collect();
    files.sort();
    files
}

fn main() {
    println!("cargo:rerun-if-changed=faad2");
    println!("cargo:rerun-if-changed=libxaac");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        return;
    }
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let mut b = cc::Build::new();
    b.files(c_files("faad2/libfaad"))
        .include("faad2/include")
        .include("faad2/libfaad")
        .define("HAVE_INTTYPES_H", "1")
        .define("HAVE_MEMCPY", "1")
        .define("HAVE_STRING_H", "1")
        .define("HAVE_SYS_TYPES_H", "1")
        .define("PACKAGE_VERSION", "\"2.11.4\"")
        .define("APPLY_DRC", None)
        .define("DRM_SUPPORT", None)
        .warnings(false)
        .opt_level(2);
    if !msvc {
        b.define("HAVE_STRINGS_H", "1")
            .define("HAVE_SYS_STAT_H", "1")
            .define("HAVE_LRINTF", "1");
    }
    b.compile("faad");

    let mut x = cc::Build::new();
    x.files(c_files("libxaac/decoder"))
        .files(c_files("libxaac/decoder/drc_src"))
        .files(c_files("libxaac/common"))
        .file("libxaac/decoder/x86/ixheaacd_function_selector_x86.c")
        .file("libxaac/decoder/generic/ixheaacd_qmf_dec_generic.c")
        .include("libxaac/decoder")
        .include("libxaac/decoder/drc_src")
        .include("libxaac/common")
        .define("LOUDNESS_LEVELING_SUPPORT", None)
        .warnings(false)
        .opt_level(2);
    // libxaac's fixed-point code relies on wrapping signed arithmetic, as its own build sets.
    x.flag_if_supported("-fwrapv");
    if !msvc {
        // The generic QMF file hides itself when NEON is on (the Arm build uses assembly instead).
        x.flag("-U__ARM_NEON__");
    }
    x.compile("xaac");
}

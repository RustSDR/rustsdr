//! Builds the vendored faad2 2.11.4 (faad2/libfaad, GPL-2.0-or-later) with the defines its CMake
//! build uses, plus DRM_SUPPORT (its DRM audio mode, which leaves the other object types as they
//! are), so no system library is needed. Nothing is built for wasm32 (see src/lib.rs).

fn main() {
    println!("cargo:rerun-if-changed=faad2");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        return;
    }
    let mut files: Vec<_> = std::fs::read_dir("faad2/libfaad")
        .expect("faad2/libfaad")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "c"))
        .collect();
    files.sort();
    let mut b = cc::Build::new();
    b.files(&files)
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
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        b.define("HAVE_STRINGS_H", "1")
            .define("HAVE_SYS_STAT_H", "1")
            .define("HAVE_LRINTF", "1");
    }
    b.compile("faad");
}

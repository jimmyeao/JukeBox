fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-mmacosx-version-min=13.0");
    }
    // Key lock for DJ mixing: Signalsmith Stretch (header-only C++, vendored).
    // Always optimised: it runs in real time, even in debug builds.
    println!("cargo:rerun-if-changed=vendor/signalsmith");
    cc::Build::new()
        .cpp(true)
        .std("c++14")
        .opt_level(2)
        .debug(false)
        .define("_USE_MATH_DEFINES", None)
        .include("vendor/signalsmith")
        .file("vendor/signalsmith/jb_stretch.cpp")
        .warnings(false)
        .compile("jb_stretch");
    tauri_build::build()
}

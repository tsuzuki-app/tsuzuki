//! Embeds the application manifest (Per-Monitor V2 DPI awareness, `asInvoker`) into the binary.
//! It uses the linker's manifest options, so no resource compiler is needed.

fn main() {
    println!("cargo:rerun-if-changed=manifest.xml");
    println!("cargo:rerun-if-changed=build.rs");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if windows && msvc {
        let directory = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{directory}/manifest.xml");
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:NO");
    }
}

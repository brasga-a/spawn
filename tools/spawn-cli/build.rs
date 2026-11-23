//! Links the C++ runtime that `intel_tex_2`'s prebuilt texture-compression
//! archive needs: its ASTC object (pulled in with the BC7 kernels) references
//! `__gxx_personality_v0`, and the crate's own build script does not link a
//! C++ standard library. Nothing is compiled here.

fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    match (os.as_str(), env.as_str()) {
        ("macos" | "ios", _) => println!("cargo:rustc-link-lib=dylib=c++"),
        (_, "msvc") => {}
        ("linux" | "android" | "freebsd" | "netbsd" | "openbsd" | "dragonfly", _) => {
            println!("cargo:rustc-link-lib=dylib=stdc++");
        }
        _ => {}
    }
    println!("cargo:rerun-if-changed=build.rs");
}

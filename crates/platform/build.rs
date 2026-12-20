use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=src/local_network.m");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let source = manifest.join("src/local_network.m");
    let object = out.join("local_network.o");
    let archive = out.join("liblanclip_local_network.a");

    let sdk_output = Command::new("xcrun")
        .args(["--sdk", "macosx", "--show-sdk-path"])
        .output()
        .expect("xcrun is required to build LanClip on macOS");
    if !sdk_output.status.success() {
        panic!("xcrun could not locate the macOS SDK");
    }
    let sdk = String::from_utf8(sdk_output.stdout).expect("SDK path is UTF-8");
    let sdk = sdk.trim();

    let compile = Command::new("clang")
        .args(["-fobjc-arc", "-fblocks", "-isysroot", sdk, "-c"])
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .status()
        .expect("clang is required to build LanClip on macOS");
    assert!(
        compile.success(),
        "failed to compile macOS local-network permission helper"
    );

    let archive_status = Command::new("ar")
        .arg("crs")
        .arg(&archive)
        .arg(&object)
        .status()
        .expect("ar is required to build LanClip on macOS");
    assert!(
        archive_status.success(),
        "failed to archive macOS local-network permission helper"
    );

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=lanclip_local_network");
    println!("cargo:rustc-link-lib=framework=Network");
    println!("cargo:rustc-link-lib=framework=Foundation");
}

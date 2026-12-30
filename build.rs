use std::path::PathBuf;
use std::process::Command;

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        // The native devkit can exceed link.exe's 1 MiB default main-thread stack.
        println!("cargo:rustc-link-arg-bin=main=/STACK:8388608");
    }
    if target_os == "macos" {
        build_dictation_helper();
    }
}

// Compiles the Swift dictation helper; `src/dictation.rs` embeds the binary.
fn build_dictation_helper() {
    // The whole folder, so new or removed Swift files also rebuild the helper.
    println!("cargo:rerun-if-changed=src/dictation");
    for key in [
        "BITTIES_RELEASE_MODE",
        "ELECTROBUN_DEVELOPER_ID",
        "MAC_TEAM_ID",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    println!("cargo:rerun-if-changed=scripts/release-macos.sh");
    println!("cargo:rerun-if-changed=scripts/helper-entitlements.plist");
    let mut sources: Vec<PathBuf> = std::fs::read_dir("src/dictation")
        .expect("src/dictation")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "swift"))
        .collect();
    sources.sort();
    for source in &sources {
        println!("cargo:rerun-if-changed={}", source.display());
    }
    println!("cargo:rerun-if-changed=src/dictation/Info.plist");

    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("unsupported macOS architecture for the dictation helper: {other:?}"),
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("dictation-helper");
    let status = Command::new("swiftc")
        .args(["-O", "-target", &format!("{arch}-apple-macos26.0")])
        // main.swift holds the top-level code; swiftc only allows it there with several files.
        .args(&sources)
        .arg("-o")
        .arg(&out)
        // Embedded Info.plist carries the microphone usage description.
        .args([
            "-Xlinker",
            "-sectcreate",
            "-Xlinker",
            "__TEXT",
            "-Xlinker",
            "__info_plist",
        ])
        .args(["-Xlinker", "src/dictation/Info.plist"])
        .status()
        .expect("swiftc not found; install the Xcode Command Line Tools");
    assert!(
        status.success(),
        "swiftc failed to build the dictation helper"
    );
    if std::env::var("BITTIES_RELEASE_MODE").as_deref() == Ok("mac-sign") {
        assert_eq!(std::env::var("PROFILE").as_deref(), Ok("release"));
        let status = Command::new("/bin/bash")
            .args(["scripts/release-macos.sh", "sign-helper"])
            .arg(out)
            .status()
            .expect("could not run helper signing");
        assert!(status.success(), "helper signing or verification failed");
    }
}

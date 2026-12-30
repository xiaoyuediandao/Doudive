// Swift SpeechAnalyzer is optional and available only with the 26 SDK and
// Apple silicon. Old SDKs and Intel keep using the same Live client.
fn voice_preview() {
    use std::{env, path::PathBuf, process::Command};
    println!("cargo:rustc-check-cfg=cfg(local_preview)");
    println!("cargo:rerun-if-changed=swift/VoicePreview.swift");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    if env::var("TARGET").as_deref() != Ok("aarch64-apple-darwin") {
        return;
    }
    let xcrun = |args: &[&str]| -> Option<String> {
        let out = Command::new("xcrun").args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let version = xcrun(&["--sdk", "macosx", "--show-sdk-version"]);
    if version
        .as_deref()
        .and_then(|s| s.split('.').next()?.parse::<u32>().ok())
        .unwrap_or(0)
        < 26
    {
        return;
    }
    let swift = PathBuf::from(xcrun(&["--find", "swiftc"]).expect("swiftc"));
    let toolchain = swift
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("lib/swift/macosx");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let archive = out.join("libdoudive_voice_preview.a");
    let sdk = xcrun(&["--sdk", "macosx", "--show-sdk-path"]).expect("macOS SDK");
    let cwd = env::current_dir().unwrap();
    let status = Command::new(swift)
        .args([
            "-parse-as-library",
            "-emit-library",
            "-static",
            "-O",
            "-module-name",
            "DoudiveVoicePreview",
            "-target",
            "arm64-apple-macosx14.0",
            "-sdk",
            &sdk,
            "-file-prefix-map",
        ])
        .arg(format!("{}=/src/Doudive/bridge", cwd.display()))
        .arg("swift/VoicePreview.swift")
        .arg("-o")
        .arg(archive)
        .status()
        .expect("compile on-device speech preview");
    assert!(status.success(), "Swift speech preview failed to compile");
    println!("cargo:rustc-cfg=local_preview");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-search=native={}", toolchain.display());
    println!("cargo:rustc-link-search=native=/usr/lib/swift");
    println!("cargo:rustc-link-lib=static=doudive_voice_preview");
    println!("cargo:rustc-link-lib=framework=Speech");
}

fn main() {
    voice_preview();
    println!("cargo:rerun-if-changed=objc/doudive_bridge.h");
    println!("cargo:rerun-if-changed=objc/doudive_text.h");
    println!("cargo:rerun-if-changed=objc/doudive_text.m");
    println!("cargo:rerun-if-changed=objc/doudive_capture.m");
    println!("cargo:rerun-if-changed=objc/doudive_audio.m");
    println!("cargo:rerun-if-changed=objc/doudive_mic_stats.inc");
    println!("cargo:rerun-if-changed=objc/doudive_report.inc");
    println!("cargo:rerun-if-changed=objc/doudive_overlay.m");
    println!("cargo:rerun-if-changed=objc/doudive_skydive_canvas.m");
    println!("cargo:rerun-if-changed=objc/doudive_ink.h");
    println!("cargo:rerun-if-changed=objc/doudive_ink_engine.m");
    println!("cargo:rerun-if-changed=objc/doudive_canvas_window.m");
    println!("cargo:rerun-if-changed=objc/doudive_camera_stage.m");
    println!("cargo:rerun-if-changed=objc/doudive_agent_cursor.m");
    println!("cargo:rerun-if-changed=objc/doudive_click_pill.m");
    println!("cargo:rerun-if-changed=objc/doudive_blossom_metal.m");
    println!("cargo:rerun-if-changed=objc/doudive_guide.m");
    println!("cargo:rerun-if-changed=objc/doudive_placement.h");
    println!("cargo:rerun-if-changed=objc/doudive_marker.h");
    println!("cargo:rerun-if-changed=objc/doudive_ui.m");
    println!("cargo:rerun-if-changed=objc/doudive_answer.inc");
    println!("cargo:rerun-if-changed=objc/doudive_command.h");
    println!("cargo:rerun-if-changed=objc/doudive_island.h");
    println!("cargo:rerun-if-changed=objc/doudive_glass.h");
    println!("cargo:rerun-if-changed=objc/doudive_style.h");
    println!("cargo:rerun-if-changed=objc/doudive_light.h");
    println!("cargo:rerun-if-changed=objc/doudive_flight.h");
    println!("cargo:rerun-if-changed=objc/doudive_permissions.h");
    println!("cargo:rerun-if-changed=objc/doudive_theme.h");
    println!("cargo:rerun-if-changed=objc/doudive_theme.m");
    println!("cargo:rerun-if-changed=objc/doudive_appearance.h");
    println!("cargo:rerun-if-changed=objc/doudive_settings.inc");
    println!("cargo:rerun-if-changed=objc/doudive_shortcuts.inc");

    println!("cargo:rerun-if-changed=objc/doudive_updates.inc");
    println!("cargo:rerun-if-env-changed=DOUDIVE_SPARKLE_DIR");
    let mut build = cc::Build::new();
    if let Some(path) = std::env::var_os("DOUDIVE_SPARKLE_DIR") {
        let root = std::path::PathBuf::from(path);
        assert!(root.is_absolute() && root.join("Sparkle.framework/Sparkle").is_file());
        build
            .define("DOUDIVE_SPARKLE", "1")
            .flag(format!("-F{}", root.display()));
        println!("cargo:rustc-link-search=framework={}", root.display());
        println!("cargo:rustc-link-lib=framework=Sparkle");
    }
    if std::env::var_os("CARGO_FEATURE_DESKTOP_CHECK").is_some() {
        println!("cargo:rerun-if-changed=objc/doudive_safari_check.m");
        build.define("DOUDIVE_DESKTOP_CHECK", "1");
        build.file("objc/doudive_safari_check.m");
    }
    build
        .file("objc/doudive_text.m")
        .file("objc/doudive_capture.m")
        .file("objc/doudive_audio.m")
        .file("objc/doudive_theme.m")
        .file("objc/doudive_overlay.m")
        .file("objc/doudive_skydive_canvas.m")
        .file("objc/doudive_ink_engine.m")
        .file("objc/doudive_canvas_window.m")
        .file("objc/doudive_camera_stage.m")
        .file("objc/doudive_agent_cursor.m")
        .file("objc/doudive_click_pill.m")
        .file("objc/doudive_blossom_metal.m")
        .file("objc/doudive_guide.m")
        .file("objc/doudive_ui.m")
        .include("objc")
        .flag("-fobjc-arc")
        .flag("-mmacosx-version-min=14.0")
        .flag("-Wno-deprecated-declarations")
        .compile("doudive_macos_bridge");

    for fw in [
        "Accelerate",
        "AppKit",
        "Foundation",
        "QuartzCore",
        "CoreGraphics",
        "CoreImage",
        "CoreText",
        "Metal",
        "MetalKit",
        "ApplicationServices",
        "Vision",
        "CoreMedia",
        "CoreVideo",
        "AVFoundation",
        "AudioToolbox",
        "CoreAudio",
        "Security",
        "VideoToolbox",
        "ScreenCaptureKit",
        "Carbon",
    ] {
        println!("cargo:rustc-link-lib=framework={fw}");
    }
}

fn main() {
    println!("cargo:rerun-if-changed=objc/doudive_bridge.h");
    println!("cargo:rerun-if-changed=objc/doudive_text.h");
    println!("cargo:rerun-if-changed=objc/doudive_text.m");
    println!("cargo:rerun-if-changed=objc/doudive_capture.m");
    println!("cargo:rerun-if-changed=objc/doudive_audio.m");
    println!("cargo:rerun-if-changed=objc/doudive_mic_stats.inc");
    println!("cargo:rerun-if-changed=objc/doudive_report.inc");
    println!("cargo:rerun-if-changed=objc/doudive_overlay.m");
    println!("cargo:rerun-if-changed=objc/doudive_guide.m");
    println!("cargo:rerun-if-changed=objc/doudive_placement.h");
    println!("cargo:rerun-if-changed=objc/doudive_ui.m");
    println!("cargo:rerun-if-changed=objc/doudive_answer.inc");
    println!("cargo:rerun-if-changed=objc/doudive_command.h");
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
        .file("objc/doudive_guide.m")
        .file("objc/doudive_ui.m")
        .include("objc")
        .flag("-fobjc-arc")
        .flag("-mmacosx-version-min=14.0")
        .flag("-Wno-deprecated-declarations")
        .compile("doudive_macos_bridge");

    for fw in [
        "AppKit",
        "Foundation",
        "QuartzCore",
        "CoreGraphics",
        "CoreText",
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

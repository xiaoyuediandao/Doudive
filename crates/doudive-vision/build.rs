fn main() {
    #[cfg(target_os = "macos")]
    {
        for fw in [
            "Accelerate",
            "CoreFoundation",
            "CoreGraphics",
            "CoreMedia",
            "CoreVideo",
            "ImageIO",
            "VideoToolbox",
        ] {
            println!("cargo:rustc-link-lib=framework={fw}");
        }
    }
}

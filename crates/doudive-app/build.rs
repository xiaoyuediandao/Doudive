fn main() {
    println!("cargo:rerun-if-env-changed=DOUDIVE_SPARKLE_DIR");
    if std::env::var_os("DOUDIVE_SPARKLE_DIR").is_some() {
        println!("cargo:rustc-link-arg-bin=doudive=-Wl,-rpath,@executable_path/../Frameworks");
    }
}

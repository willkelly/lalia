fn main() {
    #[cfg(feature = "embedded-sim")]
    {
        println!("cargo:rerun-if-env-changed=DART_SDK");
        println!("cargo:rerun-if-changed=port.c");
        let sdk = std::env::var_os("DART_SDK").expect("set DART_SDK or run app/tool/embedded-test");
        let include = std::path::PathBuf::from(sdk).join("include");
        cc::Build::new()
            .include(include)
            .file("port.c")
            .compile("port");
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    if std::env::var_os("CARGO_FEATURE_LIBFIDO2").is_none() {
        return;
    }
    let out = std::process::Command::new("pkg-config")
        .args(["--libs-only-L", "libfido2"])
        .output()
        .expect("libfido2 feature requires pkg-config to locate libfido2");
    assert!(
        out.status.success(),
        "pkg-config --libs-only-L libfido2 failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::str::from_utf8(&out.stdout).expect("pkg-config output must be UTF-8");
    let mut found = 0usize;
    for tok in text.split_whitespace() {
        if let Some(dir) = tok.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={dir}");
            found += 1;
        }
    }
    if found == 0 {
        // On FHS distros where libfido2 lives in the default linker search path,
        // `pkg-config --libs-only-L` may be empty; verify `--libs` still succeeds.
        let libs = std::process::Command::new("pkg-config")
            .args(["--libs", "libfido2"])
            .output()
            .expect("pkg-config --libs libfido2 failed");
        assert!(libs.status.success(), "pkg-config --libs libfido2 failed");
    }
}

fn main() {
    #[cfg(target_os = "windows")]
    {
        let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
        let res = std::path::Path::new(&out_dir).join("app_icon.o");
        let status = std::process::Command::new("windres")
            .args(["icons/app.rc", "-O", "coff", "-o"])
            .arg(&res)
            .status();
        if let Ok(s) = status
            && s.success()
        {
            println!("cargo:rustc-link-arg-bins={}", res.display());
            println!("cargo:rerun-if-changed=icons/app.rc");
            println!("cargo:rerun-if-changed=icons/icon.ico");
        }
    }
}

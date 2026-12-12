fn main() {
    println!("cargo:rerun-if-changed=../../assets/windows/ytm-tui.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        #[cfg(windows)]
        {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("../../assets/windows/ytm-tui.ico")
                .set("ProductName", "ytm-tui")
                .set("FileDescription", "YouTube Music for the terminal")
                .set("OriginalFilename", "ytm-tui.exe");
            if let Err(e) = res.compile() {
                panic!("failed to compile Windows icon/version resources: {e}");
            }
        }
    }
}

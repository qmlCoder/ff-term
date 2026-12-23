fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    {
        if std::path::Path::new("assets/icon.ico").exists() {
            let mut res = winres::WindowsResource::new();
            res.set_icon("assets/icon.ico");
            res.set("ProductName", "FF Term");
            res.set("FileDescription", "FF Term - 终端与 SSH 设备管理器");
            res.set("ProductVersion", env!("CARGO_PKG_VERSION"));
            res.set("FileVersion", env!("CARGO_PKG_VERSION"));
            res.set("CompanyName", "FF Apps");
            if let Err(error) = res.compile() {
                // A missing Windows SDK resource compiler should only cost the
                // exe icon, never the application build itself.
                println!("cargo:warning=无法写入 Windows 图标资源（不影响运行）: {error}");
            }
        } else {
            println!("cargo:warning=assets/icon.ico 不存在，跳过 exe 图标");
        }
    }
}

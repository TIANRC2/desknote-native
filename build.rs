fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // 交叉检查 Windows 目标时本机没有 rc.exe，跳过着色器资源
    let host_windows = std::env::var("HOST").unwrap_or_default().contains("windows");
    #[cfg(windows)]
    if host_windows {
        println!("cargo:rerun-if-changed=assets/icons/icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icons/icon.ico");
        res.set("ProductName", "Desknote Native");
        res.set("FileDescription", "Desknote Native");
        res.set("OriginalFilename", "DesknoteNative.exe");
        res.set("InternalName", "DesknoteNative");
        res.compile().expect("failed to compile Windows resources");
    }
    let _ = host_windows;
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icons/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icons/icon.ico");
        res.set("ProductName", "Desknote Native");
        res.set("FileDescription", "Desknote Native");
        res.set("OriginalFilename", "DesknoteNative.exe");
        res.set("InternalName", "DesknoteNative");
        res.compile().expect("failed to compile Windows resources");
    }
}

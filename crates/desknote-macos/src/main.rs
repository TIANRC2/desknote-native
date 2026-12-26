//! Isolated single-note experiment. This executable is never bundled by release scripts.
#[cfg(target_os = "macos")]
mod appkit;

#[cfg(target_os = "macos")]
mod render;

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1).peekable();
    let smoke = args.next_if(|arg| arg == "--smoke").is_some();
    let path = args.next().ok_or("请指定 replay.py 生成的隔离样例目录")?;
    if args.next().is_some() {
        return Err("只接受一个隔离样例目录".into());
    }
    objc2::rc::autoreleasepool(|_| appkit::run(std::path::Path::new(&path), smoke))
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<(), String> {
    Err("原生编辑实验窗口需要 macOS 26 或以上版本".into())
}

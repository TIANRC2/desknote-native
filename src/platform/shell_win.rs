//! Windows shell open / reveal via ShellExecuteW.

use std::path::Path;

use windows::core::{HSTRING, w};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn open_path(path: &Path) -> Result<(), String> {
    let path = HSTRING::from(path.to_string_lossy().into_owned());
    let result = unsafe { ShellExecuteW(None, w!("open"), &path, None, None, SW_SHOWNORMAL) };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err("无法用默认应用打开文件".to_string())
    }
}

pub fn reveal_path(path: &Path) -> Result<(), String> {
    let params = HSTRING::from(format!("/select,\"{}\"", path.display()));
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("explorer.exe"),
            &params,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err("无法在资源管理器中显示".to_string())
    }
}

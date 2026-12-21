//! Windows settings location and registry autostart.

use std::path::PathBuf;

const AUTOSTART_VALUE: &str = "Desknote Native";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

pub fn data_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("com.desknote.app"))
}

pub fn autostart_enabled() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    // 直接读注册表，避免起 reg.exe 子进程卡住设置面板的打开。
    let mut size: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            w!("Desknote Native"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    status.0 == 0
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let status = if enabled {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let value = format!("\"{}\" --autostart", exe.display());
        std::process::Command::new("reg")
            .args(["add", RUN_KEY, "/v", AUTOSTART_VALUE, "/t", "REG_SZ", "/d", &value, "/f"])
            .creation_flags(0x0800_0000)
            .status()
    } else {
        std::process::Command::new("reg")
            .args(["delete", RUN_KEY, "/v", AUTOSTART_VALUE, "/f"])
            .creation_flags(0x0800_0000)
            .status()
    };
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err("更新开机自启设置失败".to_string()),
        Err(error) => Err(error.to_string()),
    }
}


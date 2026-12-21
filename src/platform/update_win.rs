//! Windows updater backend: WinHTTP downloads and a PowerShell script that waits
//! for this process to exit, runs the NSIS installer silently and relaunches.

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_DEFAULT, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn platform_keys() -> &'static [&'static str] {
    &["windows-x86_64-nsis", "windows-x86_64"]
}

pub fn package_path() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA").ok_or_else(|| "找不到应用数据目录".to_string())?;
    Ok(PathBuf::from(base)
        .join("com.desknote.app")
        .join("updates")
        .join("DesknoteNative-setup.exe"))
}

pub fn install(path: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| format!("无法定位当前程序：{error}"))?;
    let expected_dir = installed_dir();
    let installed = exe
        .parent()
        .zip(expected_dir.as_ref())
        .is_some_and(|(parent, expected)| normalize_path(parent) == normalize_path(expected));
    if !installed {
        return Err("便携版无法自动安装更新，请前往 Releases 下载新版本".to_string());
    }
    let script = format!(
        "Wait-Process -Id {} -ErrorAction SilentlyContinue; Start-Process -FilePath '{}' -ArgumentList '/S' -Wait; Start-Process -FilePath '{}'",
        std::process::id(),
        ps_quote(path),
        ps_quote(&exe)
    );
    let encoded = BASE64.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<u8>>(),
    );
    use std::os::windows::process::CommandExt;
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encoded,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("启动更新程序失败：{error}"))?;
    Ok(())
}

/// Reads the directory recorded by the NSIS installer, which may differ from
/// the default if the user chose another location.
fn installed_dir() -> Option<PathBuf> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\DesknoteNative");
    let value = wide("InstallLocation");
    let mut size = 0u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    if size == 0 {
        return None;
    }
    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let len = buffer.iter().position(|ch| *ch == 0).unwrap_or(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..len]);
    (!text.is_empty()).then(|| PathBuf::from(text))
}

fn ps_quote(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "''")
}

fn normalize_path(path: &Path) -> String {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path.to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase()
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn split_https_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "更新地址不是 HTTPS".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let path = path.split('#').next().unwrap_or("/");
    if authority.is_empty() || authority.contains('@') {
        return Err("更新地址无效".to_string());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port))
            if !port.is_empty() && port.chars().all(|ch| ch.is_ascii_digit()) =>
        {
            let port = port.parse::<u16>().map_err(|_| "更新地址端口无效".to_string())?;
            (host, port)
        }
        _ => (authority, 443),
    };
    if host.is_empty()
        || !host
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-'))
    {
        return Err("更新地址主机名无效".to_string());
    }
    Ok((host.to_string(), port, path.to_string()))
}

unsafe fn query_u32(request: *mut c_void, query: u32) -> Result<u32, String> {
    let mut value = 0u32;
    let mut length = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request,
            query,
            PCWSTR::null(),
            Some((&mut value as *mut u32).cast()),
            &mut length,
            std::ptr::null_mut(),
        )
    }
    .map_err(|error| format!("读取响应头失败：{error}"))?;
    Ok(value)
}

pub fn http_get(
    url: &str,
    mut on_chunk: impl FnMut(&[u8], Option<u64>) -> Result<(), String>,
) -> Result<(), String> {
    let (host, port, path) = split_https_url(url)?;
    let agent = wide(concat!("Desknote Native/", env!("CARGO_PKG_VERSION")));
    let session = unsafe {
        WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if session.is_null() {
        return Err("无法初始化网络请求".to_string());
    }
    let session = Handle(session);
    unsafe {
        let _ = WinHttpSetTimeouts(session.0, 10_000, 15_000, 30_000, 60_000);
        let _ = WinHttpSetOption(
            Some(session.0 as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_DEFAULT.to_ne_bytes()),
        );
        let redirects: u32 = 10;
        let _ = WinHttpSetOption(
            Some(session.0 as *const c_void),
            WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS,
            Some(&redirects.to_ne_bytes()),
        );
    }
    let host_w = wide(&host);
    let connect = unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0) };
    if connect.is_null() {
        return Err(format!("无法连接 {host}"));
    }
    let connect = Handle(connect);
    let verb = wide("GET");
    let path_w = wide(&path);
    let headers = wide("Accept: */*");
    let request = unsafe {
        WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if request.is_null() {
        return Err("无法创建更新请求".to_string());
    }
    let request = Handle(request);
    unsafe {
        WinHttpSendRequest(
            request.0,
            Some(&headers[..headers.len() - 1]),
            None,
            0,
            0,
            0,
        )
        .map_err(|error| format!("网络请求失败：{error}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|error| format!("接收更新响应失败：{error}"))?;
    }
    let status = unsafe { query_u32(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER) }?;
    if status != 200 {
        return Err(format!("服务器返回 HTTP {status}"));
    }
    let total = unsafe {
        query_u32(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
        )
        .ok()
        .map(u64::from)
        .filter(|total| *total > 0)
    };
    loop {
        let mut available = 0u32;
        unsafe {
            WinHttpQueryDataAvailable(request.0, &mut available)
                .map_err(|error| format!("读取更新响应失败：{error}"))?;
        }
        if available == 0 {
            break;
        }
        let to_read = available.min(64 * 1024);
        let mut buffer = vec![0u8; to_read as usize];
        let mut read = 0u32;
        unsafe {
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast(),
                to_read,
                &mut read,
            )
            .map_err(|error| format!("读取更新响应失败：{error}"))?;
        }
        if read == 0 {
            break;
        }
        buffer.truncate(read as usize);
        on_chunk(&buffer, total)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_https_urls() {
        assert_eq!(
            split_https_url("https://github.com/a/b?x=1").unwrap(),
            ("github.com".to_string(), 443, "/a/b?x=1".to_string())
        );
        assert_eq!(
            split_https_url("https://example.com:8443/x#frag").unwrap(),
            ("example.com".to_string(), 8443, "/x".to_string())
        );
        assert!(split_https_url("http://example.com/x").is_err());
    }
}

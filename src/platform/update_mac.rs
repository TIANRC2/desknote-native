//! macOS updater backend: curl downloads and an install that replaces the `.app`
//! bundle (extracted with ditto) and relaunches it once this process exits.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const CURL: &str = "/usr/bin/curl";

pub fn platform_keys() -> &'static [&'static str] {
    if cfg!(target_arch = "aarch64") {
        &["darwin-aarch64"]
    } else {
        &["darwin-x86_64"]
    }
}

pub fn package_path() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or_else(|| "找不到应用数据目录".to_string())?;
    Ok(PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("com.desknote.app")
        .join("updates")
        .join("DesknoteNative-update.zip"))
}

pub fn http_get(
    url: &str,
    mut on_chunk: impl FnMut(&[u8], Option<u64>) -> Result<(), String>,
) -> Result<(), String> {
    let total = content_length(url);
    let mut child = Command::new(CURL)
        .args(["-fsSL", "--connect-timeout", "15", "--max-time", "1800", url])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("无法启动 curl：{error}"))?;
    let mut stdout = child.stdout.take().ok_or_else(|| "无法读取更新内容".to_string())?;
    let mut buffer = [0u8; 64 * 1024];
    let result = loop {
        let read = match stdout.read(&mut buffer) {
            Ok(0) => break Ok(()),
            Ok(read) => read,
            Err(error) => break Err(format!("读取更新响应失败：{error}")),
        };
        if let Err(error) = on_chunk(&buffer[..read], total) {
            break Err(error);
        }
    };
    drop(stdout);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return result;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("等待下载失败：{error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        return Err(if detail.is_empty() {
            format!("下载失败（curl {}）", output.status)
        } else {
            format!("下载失败：{detail}")
        });
    }
    Ok(())
}

fn content_length(url: &str) -> Option<u64> {
    let output = Command::new(CURL)
        .args(["-fsSLI", "--connect-timeout", "15", "--max-time", "30", url])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| parse_content_length(&String::from_utf8_lossy(&output.stdout)))
        .flatten()
}

fn parse_content_length(headers: &str) -> Option<u64> {
    headers
        .lines()
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())
                .flatten()
        })
        .last()
}

pub fn install(archive: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| format!("无法定位当前程序：{error}"))?;
    let bundle = app_bundle(&exe)
        .ok_or_else(|| "当前不是 .app 应用，无法自动安装更新，请前往 Releases 下载新版本".to_string())?;
    let parent = bundle.parent().ok_or_else(|| "找不到应用所在目录".to_string())?;
    let staging = parent.join(".DesknoteNative-update");
    let backup = parent.join(".DesknoteNative-old");
    let _ = fs::remove_dir_all(&staging);
    let _ = fs::remove_dir_all(&backup);
    fs::create_dir_all(&staging).map_err(update_dir_error)?;
    let status = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(archive)
        .arg(&staging)
        .status()
        .map_err(|error| format!("解压更新包失败：{error}"))?;
    let new_bundle = find_app(&staging).filter(|_| status.success());
    let Some(new_bundle) = new_bundle else {
        let _ = fs::remove_dir_all(&staging);
        return Err("解压更新包失败：更新包里没有 .app 应用".to_string());
    };
    fs::rename(&bundle, &backup).map_err(|error| format!("替换应用失败：{error}"))?;
    if let Err(error) = fs::rename(&new_bundle, &bundle) {
        let _ = fs::rename(&backup, &bundle);
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("替换应用失败：{error}"));
    }
    let _ = fs::remove_dir_all(&staging);
    // Wait for this process to exit so the single-instance check does not treat
    // the old instance as still running.
    Command::new("/bin/sh")
        .arg("-c")
        .arg("while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; rm -rf \"$3\"; /usr/bin/open -n \"$2\"")
        .arg("sh")
        .arg(std::process::id().to_string())
        .arg(&bundle)
        .arg(&backup)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("启动更新程序失败：{error}"))?;
    Ok(())
}

fn update_dir_error(error: std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::ReadOnlyFilesystem {
        format!(
            "无法创建更新目录：当前应用运行在只读位置（通常是直接从下载目录或磁盘镜像打开，被 macOS 隔离运行），请先将「Desknote Native.app」拖到「应用程序」文件夹，再重新打开后更新（{error}）"
        )
    } else {
        format!("无法创建更新目录：{error}")
    }
}

fn app_bundle(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|ancestor| ancestor.extension().and_then(|ext| ext.to_str()) == Some("app"))
        .map(Path::to_path_buf)
}

fn find_app(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| path.is_dir() && path.extension().and_then(|ext| ext.to_str()) == Some("app"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_app_bundle_ancestor() {
        let exe = Path::new("/Applications/Desknote Native.app/Contents/MacOS/DesknoteNative");
        assert_eq!(
            app_bundle(exe),
            Some(PathBuf::from("/Applications/Desknote Native.app"))
        );
        assert_eq!(app_bundle(Path::new("/Users/me/target/release/desknote-native")), None);
    }

    #[test]
    fn explains_read_only_update_dir() {
        let message = update_dir_error(std::io::Error::from_raw_os_error(30));
        assert!(message.contains("应用程序"));
        assert!(message.contains("Desknote Native.app"));
        let other = update_dir_error(std::io::Error::from_raw_os_error(13));
        assert!(!other.contains("应用程序"));
    }

    #[test]
    fn parses_content_length_from_final_response_headers() {
        let headers = "HTTP/1.1 302 Found\r\ncontent-length: 0\r\nLocation: https://x/y\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 1234\r\n";
        assert_eq!(parse_content_length(headers), Some(1234));
        assert_eq!(parse_content_length("HTTP/1.1 200 OK\r\n"), None);
    }
}

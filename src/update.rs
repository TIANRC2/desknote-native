//! In-app updater: checks GitHub Releases `latest.json`, downloads the platform
//! package, verifies its minisign signature, then hands installation to
//! `platform/update_win.rs` (NSIS installer) or `platform/update_mac.rs` (.app bundle).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::thread;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use eframe::egui;
use minisign_verify::{PublicKey, Signature};
use serde_json::Value;

#[cfg(target_os = "windows")]
#[path = "platform/update_win.rs"]
mod imp;
#[cfg(target_os = "macos")]
#[path = "platform/update_mac.rs"]
mod imp;

const ENDPOINT: Option<&str> = Some(
    "https://github.com/TIANRC2/desknote-native/releases/latest/download/latest.json",
);
const UPDATER_CONFIG: &str = include_str!("../updater.json");
const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Idle,
    Checking,
    Available,
    Downloading,
    Ready,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub phase: Phase,
    pub version: Option<String>,
    pub percent: u32,
    pub checked: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
struct Release {
    version: String,
    url: String,
    signature: String,
}

struct State {
    phase: Phase,
    release: Option<Release>,
    percent: u32,
    checked: bool,
    error: Option<String>,
    installer: Option<PathBuf>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            release: None,
            percent: 0,
            checked: false,
            error: None,
            installer: None,
        }
    }
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));
static CTX: LazyLock<Mutex<Option<egui::Context>>> = LazyLock::new(|| Mutex::new(None));

fn notify() {
    if let Some(ctx) = CTX.lock().unwrap().as_ref() {
        ctx.request_repaint();
    }
}

pub fn snapshot() -> Snapshot {
    let state = STATE.lock().unwrap();
    Snapshot {
        phase: state.phase,
        version: state.release.as_ref().map(|release| release.version.clone()),
        percent: state.percent,
        checked: state.checked,
        error: state.error.clone(),
    }
}

/// Called once by the main window on startup: remembers the repaint context
/// and silently checks GitHub Releases in the background.
pub fn configured() -> bool {
    ENDPOINT.is_some()
}

pub fn start(ctx: egui::Context) {
    *CTX.lock().unwrap() = Some(ctx);
    if configured() {
        check();
    }
}

pub fn check() {
    let Some(endpoint) = ENDPOINT else {
        return;
    };
    {
        let mut state = STATE.lock().unwrap();
        if matches!(state.phase, Phase::Checking | Phase::Downloading) {
            return;
        }
        state.phase = Phase::Checking;
        state.error = None;
        state.percent = 0;
    }
    notify();
    thread::spawn(move || check_worker(endpoint));
}

fn check_worker(endpoint: &str) {
    let result = fetch_release(endpoint);
    let mut state = STATE.lock().unwrap();
    state.phase = Phase::Idle;
    state.error = None;
    state.installer = None;
    match result {
        Ok(release) => {
            state.checked = true;
            if is_newer(&release.version, env!("CARGO_PKG_VERSION")) {
                state.phase = Phase::Available;
                state.percent = 0;
                state.release = Some(release);
            } else {
                state.release = None;
            }
        }
        Err(error) => {
            eprintln!("update check failed: {error}");
            state.checked = false;
            state.release = None;
            state.error = Some(format!("检查更新失败：{error}"));
        }
    }
    drop(state);
    notify();
}

pub fn download() {
    let release = {
        let mut state = STATE.lock().unwrap();
        if state.phase != Phase::Available {
            return;
        }
        let Some(release) = state.release.clone() else {
            return;
        };
        state.phase = Phase::Downloading;
        state.percent = 0;
        state.error = None;
        release
    };
    notify();
    thread::spawn(move || download_worker(release));
}

fn download_worker(release: Release) {
    let path = match imp::package_path() {
        Ok(path) => path,
        Err(error) => return download_failed(error),
    };
    let part = path.with_extension("part");
    if let Err(error) = download_package(&release, &part) {
        let _ = fs::remove_file(&part);
        return download_failed(format!("下载更新失败：{error}"));
    }
    if let Err(error) = verify_installer_file(&part, &release) {
        let _ = fs::remove_file(&part);
        return download_failed(format!("更新包校验失败：{error}"));
    }
    if let Err(error) = replace_file(&part, &path) {
        let _ = fs::remove_file(&part);
        return download_failed(format!("保存更新包失败：{error}"));
    }
    let mut state = STATE.lock().unwrap();
    state.phase = Phase::Ready;
    state.percent = 100;
    state.error = None;
    state.installer = Some(path);
    drop(state);
    notify();
}

fn download_failed(message: String) {
    let mut state = STATE.lock().unwrap();
    state.phase = Phase::Available;
    state.percent = 0;
    state.error = Some(message);
    state.installer = None;
    drop(state);
    notify();
}

pub fn ignore() {
    let mut state = STATE.lock().unwrap();
    if state.phase != Phase::Available {
        return;
    }
    state.phase = Phase::Idle;
    state.release = None;
    state.percent = 0;
    state.checked = false;
    state.error = None;
    state.installer = None;
    drop(state);
    notify();
}

fn replace_file(part: &Path, path: &Path) -> Result<(), String> {
    if let Err(error) = fs::remove_file(path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error.to_string());
        }
    }
    fs::rename(part, path).map_err(|error| error.to_string())
}

fn download_package(release: &Release, part: &Path) -> Result<(), String> {
    if let Some(parent) = part.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("无法创建更新目录：{error}"))?;
    }
    let mut file = fs::File::create(part).map_err(|error| format!("无法写入更新包：{error}"))?;
    let mut received = 0u64;
    imp::http_get(&release.url, |chunk, total| {
        received += chunk.len() as u64;
        if received > MAX_INSTALLER_BYTES {
            return Err("更新包体积超出限制".to_string());
        }
        file.write_all(chunk)
            .map_err(|error| format!("写入更新包失败：{error}"))?;
        report_progress(received, total);
        Ok(())
    })?;
    file.flush().map_err(|error| format!("写入更新包失败：{error}"))?;
    Ok(())
}

fn report_progress(received: u64, total: Option<u64>) {
    let Some(total) = total.filter(|total| *total > 0) else {
        return;
    };
    let percent = (received.saturating_mul(100) / total).min(99) as u32;
    let mut state = STATE.lock().unwrap();
    if state.phase == Phase::Downloading && state.percent != percent {
        state.percent = percent;
        drop(state);
        notify();
    }
}

/// Verifies the downloaded package a second time right before installing it,
/// then exits the process.
pub fn install() -> Result<(), String> {
    let (release, path) = {
        let state = STATE.lock().unwrap();
        if state.phase != Phase::Ready {
            return Err("更新包尚未下载完成".to_string());
        }
        let release = state.release.clone().ok_or_else(|| "缺少更新信息".to_string())?;
        let path = state.installer.clone().ok_or_else(|| "找不到更新包".to_string())?;
        (release, path)
    };
    if !path.is_file() {
        return Err("更新包已不存在，请重新下载".to_string());
    }
    verify_installer_file(&path, &release)?;
    imp::install(&path)?;
    let _ = crate::attachments::cleanup_on_exit();
    std::process::exit(0);
}

fn configured_pubkey() -> Result<&'static str, String> {
    static PUBKEY: LazyLock<Result<String, String>> = LazyLock::new(|| {
        let config: Value =
            serde_json::from_str(UPDATER_CONFIG).map_err(|error| format!("内置配置损坏：{error}"))?;
        config
            .pointer("/pubkey")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "内置配置缺少更新公钥".to_string())
    });
    PUBKEY.as_deref().map_err(Clone::clone)
}

fn fetch_release(endpoint: &str) -> Result<Release, String> {
    let mut body = Vec::new();
    imp::http_get(endpoint, |chunk, _| {
        if body.len() + chunk.len() > MAX_MANIFEST_BYTES {
            return Err("更新信息过大".to_string());
        }
        body.extend_from_slice(chunk);
        Ok(())
    })?;
    let text = String::from_utf8(body).map_err(|_| "更新信息编码无效".to_string())?;
    parse_manifest(&text)
}

fn parse_manifest(body: &str) -> Result<Release, String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("更新信息格式错误：{error}"))?;
    let version = value
        .get("version")
        .and_then(Value::as_str)
        .map(|version| version.trim().trim_start_matches('v'))
        .filter(|version| !version.is_empty())
        .ok_or_else(|| "更新信息缺少版本号".to_string())?;
    let platform = match value.get("platforms") {
        Some(platforms) => imp::platform_keys()
            .iter()
            .find_map(|key| platforms.get(*key))
            .ok_or_else(|| "当前系统架构暂无可用更新包，请前往 Releases 手动下载".to_string())?,
        None => &value,
    };
    let url = platform
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| "更新信息缺少下载地址".to_string())?;
    if !url.starts_with("https://") {
        return Err("更新地址不是 HTTPS".to_string());
    }
    let signature = platform
        .get("signature")
        .and_then(Value::as_str)
        .filter(|signature| !signature.is_empty())
        .ok_or_else(|| "更新信息缺少签名".to_string())?;
    Ok(Release {
        version: version.to_string(),
        url: url.to_string(),
        signature: signature.to_string(),
    })
}

fn verify_installer_file(path: &Path, release: &Release) -> Result<(), String> {
    verify_file_with_key(path, &release.signature, configured_pubkey()?, &release.version)
}

fn decode_public_key(pubkey_b64: &str) -> Result<PublicKey, String> {
    let text = BASE64
        .decode(pubkey_b64.trim())
        .map_err(|_| "更新公钥编码无效".to_string())?;
    let text = String::from_utf8(text).map_err(|_| "更新公钥编码无效".to_string())?;
    PublicKey::decode(&text).map_err(|error| format!("更新公钥无效：{error}"))
}

fn decode_signature(signature_b64: &str) -> Result<Signature, String> {
    let text = BASE64
        .decode(signature_b64.trim())
        .map_err(|_| "更新签名编码无效".to_string())?;
    let text = String::from_utf8(text).map_err(|_| "更新签名编码无效".to_string())?;
    Signature::decode(&text).map_err(|error| format!("更新签名格式无效：{error}"))
}

#[cfg(test)]
fn verify_bytes_with_key(
    data: &[u8],
    signature_b64: &str,
    pubkey_b64: &str,
    announced_version: &str,
) -> Result<(), String> {
    let public_key = decode_public_key(pubkey_b64)?;
    let signature = decode_signature(signature_b64)?;
    public_key
        .verify(data, &signature, true)
        .map_err(|error| format!("签名校验失败：{error}"))?;
    verify_signed_version(signature.trusted_comment(), announced_version)
}

fn verify_file_with_key(
    path: &Path,
    signature_b64: &str,
    pubkey_b64: &str,
    announced_version: &str,
) -> Result<(), String> {
    let public_key = decode_public_key(pubkey_b64)?;
    let signature = decode_signature(signature_b64)?;
    match public_key.verify_stream(&signature) {
        Ok(mut verifier) => {
            let mut file =
                fs::File::open(path).map_err(|error| format!("读取更新包失败：{error}"))?;
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let read = file
                    .read(&mut buffer)
                    .map_err(|error| format!("读取更新包失败：{error}"))?;
                if read == 0 {
                    break;
                }
                verifier.update(&buffer[..read]);
            }
            verifier
                .finalize()
                .map_err(|error| format!("签名校验失败：{error}"))?;
        }
        Err(minisign_verify::Error::UnsupportedLegacyMode) => {
            let data = fs::read(path).map_err(|error| format!("读取更新包失败：{error}"))?;
            public_key
                .verify(&data, &signature, true)
                .map_err(|error| format!("签名校验失败：{error}"))?;
        }
        Err(error) => return Err(format!("签名校验失败：{error}")),
    }
    verify_signed_version(signature.trusted_comment(), announced_version)
}

fn verify_signed_version(trusted_comment: &str, announced: &str) -> Result<(), String> {
    let Some(signed) = trusted_comment
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"))
    else {
        return Ok(());
    };
    if versions_equal(signed, announced) {
        Ok(())
    } else {
        Err(format!("签名版本 {signed} 与更新版本 {announced} 不一致"))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Version {
    nums: Vec<u64>,
    pre: Option<String>,
}

fn parse_version(value: &str) -> Option<Version> {
    let value = value.trim();
    let value = value.strip_prefix('v').unwrap_or(value);
    let (core, suffix) = match value.find(['-', '+']) {
        Some(index) => (&value[..index], &value[index..]),
        None => (value, ""),
    };
    if core.is_empty() {
        return None;
    }
    let nums = core
        .split('.')
        .map(|part| part.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let pre = suffix
        .strip_prefix('-')
        .map(|pre| pre.split('+').next().unwrap_or(pre).to_string());
    Some(Version { nums, pre })
}

fn compare_core(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let len = a.len().max(b.len());
    for index in 0..len {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        match left.cmp(&right) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

fn is_newer(remote: &str, current: &str) -> bool {
    let (Some(remote), Some(current)) = (parse_version(remote), parse_version(current)) else {
        return false;
    };
    match compare_core(&remote.nums, &current.nums) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (&remote.pre, &current.pre) {
            (None, Some(_)) => true,
            (Some(_), None) | (None, None) => false,
            (Some(left), Some(right)) => left > right,
        },
    }
}

fn versions_equal(left: &str, right: &str) -> bool {
    let (Some(left), Some(right)) = (parse_version(left), parse_version(right)) else {
        return left == right;
    };
    compare_core(&left.nums, &right.nums) == std::cmp::Ordering::Equal && left.pre == right.pre
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison_handles_numeric_segments() {
        assert!(is_newer("0.6.1", "0.6.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0.0", "0.99.99"));
        assert!(is_newer("1.0.0", "1.0.0-rc.1"));
        assert!(!is_newer("0.6.0", "0.6.0"));
        assert!(!is_newer("0.5.9", "0.6.0"));
        assert!(!is_newer("0.6.0-rc.1", "0.6.0"));
        assert!(!is_newer("garbage", "0.6.0"));
    }

    #[test]
    fn parsed_manifest_picks_platform_entry_and_validates_https() {
        let key = imp::platform_keys()[0];
        let body = format!(
            r#"{{
          "version": "0.6.1",
          "platforms": {{
            "{key}": {{ "url": "https://example.test/setup.exe", "signature": "sig" }},
            "windows-x86_64-msi": {{ "url": "https://example.test/app.msi", "signature": "msi" }}
          }}
        }}"#
        );
        let release = parse_manifest(&body).unwrap();
        assert_eq!(release.version, "0.6.1");
        assert_eq!(release.url, "https://example.test/setup.exe");
        assert_eq!(release.signature, "sig");
        assert!(parse_manifest("{\"version\":\"1.0.0\",\"url\":\"http://x/a.exe\",\"signature\":\"s\"}").is_err());
        let error = parse_manifest(r#"{"version":"1.0.0","platforms":{"other":{"url":"https://x/a","signature":"s"}}}"#).unwrap_err();
        assert!(error.contains("当前系统架构暂无可用更新包"), "{error}");
    }

    #[test]
    fn configured_public_key_decodes() {
        let key = configured_pubkey().unwrap();
        assert!(decode_public_key(key).is_ok());
    }

    #[test]
    fn rejects_tampered_artifact_and_version_mismatch() {
        let pubkey_text = "untrusted comment: minisign public key E7620F1842B4E81F\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        let pubkey_b64 = BASE64.encode(pubkey_text);
        let signature_text = "untrusted comment: signature from minisign secret key\nRWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=\ntrusted comment: timestamp:1555779966\tfile:test\nQtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==";
        let signature_b64 = BASE64.encode(signature_text);
        verify_bytes_with_key(b"test", &signature_b64, &pubkey_b64, "1.0.0").unwrap();
        assert!(verify_bytes_with_key(b"Test", &signature_b64, &pubkey_b64, "1.0.0").is_err());
        assert!(verify_signed_version("timestamp:1\tfile:x\tversion:1.2.3", "1.2.3").is_ok());
        assert!(verify_signed_version("timestamp:1\tfile:x\tversion:1.2.3", "1.2.4").is_err());
        assert!(verify_signed_version("timestamp:1\tfile:x", "1.2.4").is_ok());
    }
}

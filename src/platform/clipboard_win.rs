//! Win32 clipboard: CF_HDROP (file list), CF_HTML (formatted fragment) and CF_UNICODETEXT.

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

pub fn current_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn write_formats(
    html: &str,
    text: &str,
    images: &[String],
    image_paths: &[Option<PathBuf>],
    file_paths: &[PathBuf],
) -> Result<(), String> {
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let paths: Vec<PathBuf> = image_paths
        .iter()
        .flatten()
        .cloned()
        .chain(file_paths.iter().cloned())
        .collect();

    unsafe {
        open_clipboard()?;
        let result = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|e| e.to_string())?;
            if !paths.is_empty() {
                set_bytes(CF_HDROP, &build_dropfiles(&paths))?;
            }
            if !text.is_empty() {
                set_bytes(CF_UNICODETEXT, &utf16_bytes(&text))?;
            }
            if !html.trim().is_empty() {
                let payload = build_html_payload(&super::localize_images(html, images, image_paths));
                let format = register_format("HTML Format")?;
                set_bytes(format, payload.as_bytes())?;
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn read_text() -> Option<String> {
    unsafe {
        open_clipboard().ok()?;
        let result = (|| -> Option<String> {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            let handle = HGLOBAL(handle.0);
            let size = GlobalSize(handle);
            let pointer = GlobalLock(handle);
            if pointer.is_null() || size < 2 {
                return None;
            }
            let wide = std::slice::from_raw_parts(pointer.cast::<u16>(), size / 2);
            let len = wide.iter().position(|&unit| unit == 0).unwrap_or(wide.len());
            let text = String::from_utf16_lossy(&wide[..len]);
            let _ = GlobalUnlock(handle);
            Some(text)
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn read_html() -> Option<String> {
    let format = register_format("HTML Format").ok()?;
    unsafe {
        open_clipboard().ok()?;
        let result = (|| -> Option<String> {
            let handle = GetClipboardData(format).ok()?;
            let handle = HGLOBAL(handle.0);
            let size = GlobalSize(handle);
            let pointer = GlobalLock(handle);
            if pointer.is_null() || size == 0 {
                return None;
            }
            let bytes = std::slice::from_raw_parts(pointer.cast::<u8>(), size);
            let text = String::from_utf8_lossy(bytes).into_owned();
            let _ = GlobalUnlock(handle);
            extract_html_fragment(&text)
        })();
        let _ = CloseClipboard();
        result
    }
}

#[repr(C)]
struct DropFiles {
    p_files: u32,
    pt_x: i32,
    pt_y: i32,
    f_nc: i32,
    f_wide: i32,
}

fn build_dropfiles(paths: &[PathBuf]) -> Vec<u8> {
    let header = DropFiles {
        p_files: std::mem::size_of::<DropFiles>() as u32,
        pt_x: 0,
        pt_y: 0,
        f_nc: 0,
        f_wide: 1,
    };
    let mut wide: Vec<u16> = Vec::new();
    for path in paths {
        wide.extend(path.as_os_str().encode_wide());
        wide.push(0);
    }
    wide.push(0);
    let header_bytes = unsafe {
        std::slice::from_raw_parts(
            (&header as *const DropFiles).cast::<u8>(),
            std::mem::size_of::<DropFiles>(),
        )
    };
    let path_bytes =
        unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
    let mut out = Vec::with_capacity(header_bytes.len() + path_bytes.len());
    out.extend_from_slice(header_bytes);
    out.extend_from_slice(path_bytes);
    out
}

fn build_html_payload(fragment: &str) -> String {
    let prefix = "<html><body><!--StartFragment-->";
    let suffix = "<!--EndFragment--></body></html>";
    let header_len =
        "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n"
            .len();
    let start_html = header_len;
    let start_fragment = start_html + prefix.len();
    let end_fragment = start_fragment + fragment.len();
    let end_html = end_fragment + suffix.len();
    let header = format!(
        "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\n"
    );
    debug_assert_eq!(header.len(), start_html);
    format!("{header}{prefix}{fragment}{suffix}")
}

fn extract_html_fragment(payload: &str) -> Option<String> {
    let offset = |name: &str| -> Option<usize> {
        payload.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key == name).then(|| value.trim().parse::<usize>().ok())?
        })
    };
    let start = offset("StartFragment")?;
    let end = offset("EndFragment")?;
    payload.get(start..end).map(str::to_string)
}

fn utf16_bytes(value: &str) -> Vec<u8> {
    let mut wide: Vec<u16> = value.encode_utf16().collect();
    wide.push(0);
    unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2).to_vec() }
}

fn register_format(name: &str) -> Result<u32, String> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let format = unsafe { RegisterClipboardFormatW(PCWSTR::from_raw(wide.as_ptr())) };
    if format == 0 {
        Err("无法注册剪贴板格式".to_string())
    } else {
        Ok(format)
    }
}

fn open_clipboard() -> Result<(), String> {
    for _ in 0..10 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(20));
    }
    Err("剪贴板正被其他程序占用".to_string())
}

unsafe fn set_bytes(format: u32, bytes: &[u8]) -> Result<(), String> {
    let handle: HGLOBAL = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) }
        .map_err(|error| error.to_string())?;
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        return Err("无法锁定剪贴板内存".to_string());
    }
    if !bytes.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.cast::<u8>(), bytes.len());
        }
    }
    let _ = unsafe { GlobalUnlock(handle) };
    unsafe { SetClipboardData(format, Some(HANDLE(handle.0))) }
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_payload_offsets_are_correct() {
        let fragment = "<p>hi <strong>there</strong></p>";
        let payload = build_html_payload(fragment);
        let offset = |name: &str| -> usize {
            payload
                .lines()
                .find(|line| line.starts_with(name))
                .unwrap()
                .split_once(':')
                .unwrap()
                .1
                .parse()
                .unwrap()
        };
        assert_eq!(&payload[offset("StartFragment")..offset("EndFragment")], fragment);
        assert_eq!(extract_html_fragment(&payload).as_deref(), Some(fragment));
    }

    #[test]
    fn dropfiles_marks_wide_and_terminates_paths() {
        let bytes = build_dropfiles(&[PathBuf::from(r"C:\Temp\01.png")]);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 20);
        assert_eq!(i32::from_le_bytes(bytes[16..20].try_into().unwrap()), 1);
        assert_eq!(
            bytes.len(),
            20 + (r"C:\Temp\01.png".encode_utf16().count() + 2) * 2
        );
    }
}

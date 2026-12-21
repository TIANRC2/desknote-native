//! Win32 clipboard reads and low-level keyboard hook for auto-add / paste detection.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::{HGLOBAL, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
    OpenClipboard,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_C, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_SNAPSHOT, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG,
    SetWindowsHookExW, TranslateMessage, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN,
    WM_SYSKEYUP,
};

use super::*;

const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn start(ctx: eframe::egui::Context) {
    reload_settings();
    *CTX.lock().unwrap() = Some(ctx.clone());
    install_paste_hook(ctx);
    std::thread::spawn(move || loop {
        poll_tick();
        sleep(Duration::from_millis(50));
    });
}

pub fn read_content() -> Option<Content> {
    unsafe { OpenClipboard(None) }.ok()?;
    let result = (|| {
        let image = if unsafe { IsClipboardFormatAvailable(CF_DIB) }.is_ok() {
            Some(CF_DIB)
        } else if unsafe { IsClipboardFormatAvailable(CF_DIBV5) }.is_ok() {
            Some(CF_DIBV5)
        } else {
            None
        };
        if let Some(format) = image {
            return read_handle(format).map(Content::Image);
        }
        if unsafe { IsClipboardFormatAvailable(CF_HDROP) }.is_ok() {
            return read_handle(CF_HDROP)
                .and_then(|bytes| decode_dropfiles(&bytes))
                .map(Content::Files);
        }
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_ok() {
            return read_handle(CF_UNICODETEXT).map(|bytes| Content::Text(decode_text(&bytes)));
        }
        None
    })();
    let _ = unsafe { CloseClipboard() };
    result
}

fn read_handle(format: u32) -> Option<Vec<u8>> {
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    let pointer = unsafe { GlobalLock(hglobal) };
    if pointer.is_null() {
        return None;
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), GlobalSize(hglobal)) }.to_vec();
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(bytes)
}

fn decode_text(bytes: &[u8]) -> String {
    let wide: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16_lossy(&wide)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

fn decode_dropfiles(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let u32_at = |offset: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            bytes.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    let header = u32_at(0)? as usize;
    let wide = u32_at(16)? != 0;
    let data = bytes.get(header..)?;
    let mut paths = Vec::new();
    if wide {
        let units: Vec<u16> = data
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        for part in units.split(|&unit| unit == 0) {
            if part.is_empty() {
                break;
            }
            paths.push(PathBuf::from(String::from_utf16_lossy(part)));
        }
    } else {
        for part in data.split(|&byte| byte == 0) {
            if part.is_empty() {
                break;
            }
            paths.push(PathBuf::from(String::from_utf8_lossy(part).into_owned()));
        }
    }
    (!paths.is_empty()).then_some(paths)
}

fn install_paste_hook(ctx: eframe::egui::Context) {
    std::thread::spawn(move || unsafe {
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(paste_hook), None, 0);
        if hook.is_err() {
            return;
        }
        let mut msg = MSG::default();
        loop {
            let result = GetMessageW(&mut msg, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
        drop(ctx);
    });
}

unsafe extern "system" fn paste_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let message = wparam.0 as u32;
        let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let up = message == WM_KEYUP || message == WM_SYSKEYUP;
        let vk = info.vkCode;
        let injected = info.flags.0 & LLKHF_INJECTED.0 != 0;
        // 钩子回调里直接跟踪修饰键，比在某次按键回调中查询异步键状态可靠
        match vk {
            0xA2 | 0xA3 | 0x11 => CTRL_DOWN.store(down, Ordering::Relaxed),
            0xA0 | 0xA1 | 0x10 => SHIFT_DOWN.store(down, Ordering::Relaxed),
            0xA4 | 0xA5 | 0x12 => ALT_DOWN.store(down, Ordering::Relaxed),
            0x5B | 0x5C => WIN_DOWN.store(down, Ordering::Relaxed),
            _ => {}
        }
        let ctrl = CTRL_DOWN.load(Ordering::Relaxed);
        let shift = SHIFT_DOWN.load(Ordering::Relaxed);
        let alt = ALT_DOWN.load(Ordering::Relaxed);
        let win = WIN_DOWN.load(Ordering::Relaxed);
        if vk == VK_V.0 as u32 {
            if down {
                let first = !V_DOWN.swap(true, Ordering::SeqCst);
                if !injected {
                    // Win+V 打开剪贴板历史：之后的历史粘贴没有 Ctrl+V
                    if win && !ctrl && !alt {
                        HISTORY_AT.store(now_ms(), Ordering::Relaxed);
                    }
                    if first && ctrl && !shift && !alt && !win {
                        PASTE_PENDING.store(true, Ordering::SeqCst);
                        if crate::hotkeys::foreground_pid() == std::process::id() {
                            SELF_PASTE_AT.store(now_ms(), Ordering::Relaxed);
                        }
                    }
                }
            } else if up {
                V_DOWN.store(false, Ordering::SeqCst);
            }
        }
        // 打开 Win+V 又取消后紧接着复制/截图：这次变化是新内容，不是历史粘贴
        if down && (vk == VK_C.0 as u32 || vk == VK_SNAPSHOT.0 as u32) && !injected {
            if vk == VK_SNAPSHOT.0 as u32 || (ctrl && !alt && !win) {
                HISTORY_AT.store(0, Ordering::Relaxed);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

pub fn key_state() -> (bool, bool, bool, bool, bool) {
    let down = |key: u16| unsafe { GetAsyncKeyState(key as i32) } < 0;
    let v = down(VK_V.0);
    let ctrl = down(VK_CONTROL.0);
    let shift = down(VK_SHIFT.0);
    let alt = down(VK_MENU.0);
    let win = down(VK_LWIN.0) || down(VK_RWIN.0);
    (v, ctrl, shift, alt, win)
}

pub fn decode_image(dib: &mut [u8]) -> Option<(u32, u32, Vec<u8>)> {
    let (width, height, rgb) = decode_dib(dib)?;
    Some((width, height, rgb.to_vec()))
}

fn decode_dib(dib: &mut [u8]) -> Option<(u32, u32, &[u8])> {
    if dib.len() < 40 {
        return None;
    }
    let u16_at = |offset: usize| -> Option<u16> {
        Some(u16::from_le_bytes(
            dib.get(offset..offset + 2)?.try_into().ok()?,
        ))
    };
    let u32_at = |offset: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            dib.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    let i32_at = |offset: usize| -> Option<i32> {
        Some(i32::from_le_bytes(
            dib.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    let header = u32_at(0)? as usize;
    let width = i32_at(4)?;
    let raw_height = i32_at(8)?;
    let bits = u16_at(14)?;
    let compression = u32_at(16)?;
    if header < 40 || header > dib.len() || width <= 0 || raw_height == 0 {
        return None;
    }
    if bits != 24 && bits != 32 {
        return None;
    }
    let top_down = raw_height < 0;
    let height = raw_height.unsigned_abs();
    let width = width as u32;
    let mut start = header;
    let masks = match compression {
        0 => None,
        3 | 6 => {
            let count = if compression == 6 { 4 } else { 3 };
            let offset = if header >= 52 { 40 } else { header };
            if header == 40 {
                start += count * 4;
            }
            Some((u32_at(offset)?, u32_at(offset + 4)?, u32_at(offset + 8)?))
        }
        _ => return None,
    };
    if masks.is_some() && bits != 32 {
        return None;
    }
    let stride = ((width as usize * bits as usize + 31) / 32) * 4;
    let end = start.checked_add(stride.checked_mul(height as usize)?)?;
    if end > dib.len() {
        return None;
    }
    if !top_down {
        for y in 0..height as usize / 2 {
            let (front, back) = dib[start..end].split_at_mut((height as usize - 1 - y) * stride);
            front[y * stride..][..stride].swap_with_slice(&mut back[..stride]);
        }
    }
    for y in 0..height as usize {
        let row = start + y * stride;
        for x in 0..width as usize {
            let pixel = &dib[row + x * (bits as usize / 8)..];
            let (r, g, b) = match masks {
                Some((red, green, blue)) => {
                    let value = u32::from_le_bytes(pixel[..4].try_into().ok()?);
                    (
                        channel(value, red),
                        channel(value, green),
                        channel(value, blue),
                    )
                }
                None => (pixel[2], pixel[1], pixel[0]),
            };
            let out = (y * width as usize + x) * 3;
            dib[out] = r;
            dib[out + 1] = g;
            dib[out + 2] = b;
        }
    }
    Some((width, height, &dib[..width as usize * height as usize * 3]))
}

fn channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = mask >> shift;
    (((value & mask) >> shift) * 255 / max) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(width: i32, height: i32, bits: u16, compression: u32) -> Vec<u8> {
        let mut out = vec![0u8; 40];
        out[0..4].copy_from_slice(&40u32.to_le_bytes());
        out[4..8].copy_from_slice(&width.to_le_bytes());
        out[8..12].copy_from_slice(&height.to_le_bytes());
        out[12..14].copy_from_slice(&1u16.to_le_bytes());
        out[14..16].copy_from_slice(&bits.to_le_bytes());
        out[16..20].copy_from_slice(&compression.to_le_bytes());
        out
    }

    #[test]
    fn dib_decodes_and_png_round_trips() {
        let mut dib = header(2, 2, 24, 0);
        dib.extend_from_slice(&[0, 0, 255, 255, 0, 0, 0, 0]);
        dib.extend_from_slice(&[0, 255, 0, 255, 255, 255, 0, 0]);
        let (width, height, rgb) = decode_dib(&mut dib).unwrap();
        assert_eq!((width, height), (2, 2));
        assert_eq!(rgb, vec![0, 255, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255]);
        let png = encode_png(width, height, rgb).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let decoded = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!(decoded.as_raw(), rgb);
    }

    #[test]
    fn dropfiles_yields_paths() {
        let mut bytes = vec![0u8; 20];
        bytes[0..4].copy_from_slice(&20u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&1i32.to_le_bytes());
        for unit in r"C:\Temp\a.txt".encode_utf16().chain([0, 0]) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(
            decode_dropfiles(&bytes),
            Some(vec![PathBuf::from(r"C:\Temp\a.txt")])
        );
    }
}

//! Win32 support for the clipboard history panel: no-activate window subclass,
//! caret/cursor anchoring and manual window dragging.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;

use windows::core::{PCWSTR, w};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetAncestor, GetCursorPos, GetGUIThreadInfo, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow, SetWindowLongPtrW,
    SetWindowPos, WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GUITHREADINFO, MA_NOACTIVATE,
    SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, WM_MOUSEACTIVATE,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use super::*;

static NO_ACTIVATE_HWND: AtomicIsize = AtomicIsize::new(0);
// 手动拖动：窗口句柄、按下时的鼠标屏幕坐标和窗口左上角（物理像素）
static DRAG: LazyLock<Mutex<Option<(isize, i32, i32, i32, i32)>>> = LazyLock::new(Default::default);

pub fn anchor_position(thread: u32) -> Option<(i32, i32)> {
    let point = caret_point(thread).or_else(cursor_point)?;
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    Some(anchored(point, WIDTH, HEIGHT, 0, 0, screen_w, screen_h))
}

pub fn mouse_down() -> bool {
    unsafe {
        GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0
    }
}

pub fn point_in_panel(x: i32, y: i32) -> bool {
    let (left, top) = *POSITION.lock().unwrap();
    x >= left && x < left + WIDTH && y >= top && y < top + HEIGHT
}

pub fn cursor_point() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }
        .is_ok()
        .then_some((point.x, point.y))
}

fn caret_point(thread: u32) -> Option<(i32, i32)> {
    if thread == 0 {
        return None;
    }
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(thread, &mut info) }.is_err()
        || info.hwndCaret.0.is_null()
        || (info.rcCaret.right == 0 && info.rcCaret.bottom == 0)
    {
        return None;
    }
    let mut point = POINT {
        x: info.rcCaret.right,
        y: info.rcCaret.bottom,
    };
    unsafe { ClientToScreen(info.hwndCaret, &mut point) }
        .as_bool()
        .then_some((point.x, point.y))
}

// egui/winit 的窗口点击或拖动时默认会激活并抢走前台焦点；改成不可激活浮层，
// 点击、拖动和 StartDrag 都不再让其他应用的输入框失焦（同原版剪贴板面板）。
pub fn ensure_no_activate() {
    let cached = HWND(NO_ACTIVATE_HWND.load(Ordering::Relaxed) as *mut core::ffi::c_void);
    if !cached.0.is_null() && unsafe { IsWindow(Some(cached)) }.as_bool() {
        return;
    }
    // 按标题找本进程的面板窗口；winit 不暴露 HWND，同名窗口可能属于别的剪贴板工具
    let mut after = HWND::default();
    let hwnd = loop {
        let Ok(candidate) = (unsafe { FindWindowExW(None, Some(after), PCWSTR::null(), w!("剪贴板")) })
        else {
            return;
        };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(candidate, Some(&mut pid)) };
        if pid == std::process::id() {
            break candidate;
        }
        after = candidate;
    };
    NO_ACTIVATE_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = (style & !(WS_EX_APPWINDOW.0 as isize))
            | (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        let _ = SetWindowSubclass(hwnd, Some(no_activate), 1, 0);
    }
}

// 鼠标点击只落到面板上，不激活窗口、不把键盘焦点从原来的应用抢走
unsafe extern "system" fn no_activate(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

// 不用 StartDrag：那会走系统标题栏拖动，鼠标到屏幕边缘时触发 Aero 分屏/贴靠；
// 桌面下直接 SetWindowPos 移动窗口。面板不可激活（无前台句柄），便笺在收起时也共用这里
pub fn drag_start() {
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return;
    }
    let hwnd = unsafe { GetAncestor(WindowFromPoint(cursor), GA_ROOT) };
    let mut rect = RECT::default();
    if hwnd.0.is_null() || unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    *DRAG.lock().unwrap() = Some((hwnd.0 as isize, cursor.x, cursor.y, rect.left, rect.top));
}

pub fn drag_move(scale: f32) {
    let Some((hwnd, sx, sy, left, top)) = *DRAG.lock().unwrap() else {
        return;
    };
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return;
    }
    let (x, y) = (left + cursor.x - sx, top + cursor.y - sy);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    *POSITION.lock().unwrap() =
        ((x as f32 / scale).round() as i32, (y as f32 / scale).round() as i32);
}

pub fn drag_stop() {
    *DRAG.lock().unwrap() = None;
}

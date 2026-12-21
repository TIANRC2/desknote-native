//! macOS clipboard reads (NSPasteboard) for auto-add; keyboard state via CoreGraphics.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFMachPort, CFRunLoop, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};

use super::*;

/// Key code for the physical V key on ANSI/ISO/Japanese keyboards.
const KEY_V: u16 = 0x09;

pub fn sequence() -> u32 {
    crate::clipboard::current_sequence()
}

pub fn start(ctx: eframe::egui::Context) {
    reload_settings();
    *CTX.lock().unwrap() = Some(ctx);
    install_paste_tap();
    std::thread::spawn(move || {
        let mut next_tap_try = Instant::now();
        loop {
            // Input Monitoring can be granted after launch; retry so the tap works without a restart.
            if !TAP_ACTIVE.load(Ordering::SeqCst)
                && Instant::now() >= next_tap_try
                && crate::settings::input_monitoring_trusted()
            {
                next_tap_try = Instant::now() + Duration::from_secs(2);
                install_paste_tap();
            }
            poll_tick();
            sleep(Duration::from_millis(50));
        }
    });
}

const KEY_CODE_V: u16 = 0x09;

static TAP_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Listen-only keyboard event tap detecting the user's Cmd+V (requires Input Monitoring).
/// Without permission the tap never starts and paste-consumption features degrade gracefully.
fn install_paste_tap() {
    if TAP_ACTIVE.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let mask = (1u64 << CGEventType::KeyDown.0) | (1u64 << CGEventType::KeyUp.0);
        let Some(tap) = (unsafe {
            CGEvent::tap_create(
                CGEventTapLocation::HIDEventTap,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::ListenOnly,
                mask,
                Some(paste_tap),
                std::ptr::null_mut(),
            )
        }) else {
            TAP_ACTIVE.store(false, Ordering::SeqCst);
            return;
        };
        let Some(source) = CFMachPort::new_run_loop_source(None, Some(&tap), 0) else {
            TAP_ACTIVE.store(false, Ordering::SeqCst);
            return;
        };
        let Some(run_loop) = CFRunLoop::current() else {
            TAP_ACTIVE.store(false, Ordering::SeqCst);
            return;
        };
        run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
        CFRunLoop::run();
        TAP_ACTIVE.store(false, Ordering::SeqCst);
        drop(source);
        drop(tap);
    });
}

unsafe extern "C-unwind" fn paste_tap(
    _proxy: CGEventTapProxy,
    event_type: CGEventType,
    event: NonNull<CGEvent>,
    _user: *mut core::ffi::c_void,
) -> *mut CGEvent {
    let event_ref = unsafe { event.as_ref() };
    let injected = CGEvent::integer_value_field(
        Some(event_ref),
        CGEventField::EventSourceUserData,
    ) == crate::hotkeys::SYNTH_MARK;
    if !injected && CGEvent::integer_value_field(Some(event_ref), CGEventField::KeyboardEventKeycode) == KEY_CODE_V as i64 {
        let flags = CGEvent::flags(Some(event_ref));
        let down = event_type == CGEventType::KeyDown;
        let up = event_type == CGEventType::KeyUp;
        let command = flags.contains(CGEventFlags::MaskCommand);
        let shift = flags.contains(CGEventFlags::MaskShift);
        let alt = flags.contains(CGEventFlags::MaskAlternate);
        let control = flags.contains(CGEventFlags::MaskControl);
        if down {
            let first = !V_DOWN.swap(true, Ordering::SeqCst);
            if first && command && !shift && !alt && !control {
                PASTE_PENDING.store(true, Ordering::SeqCst);
                if crate::hotkeys::foreground_pid() == std::process::id() {
                    SELF_PASTE_AT.store(now_ms(), Ordering::Relaxed);
                }
            }
        } else if up {
            V_DOWN.store(false, Ordering::SeqCst);
        }
    }
    event.as_ptr()
}

pub fn read_content() -> Option<Content> {
    if let Some(image) = crate::clipboard::platform_read_image() {
        return Some(Content::Image(image));
    }
    let files = crate::clipboard::platform_read_files();
    if !files.is_empty() {
        return Some(Content::Files(files));
    }
    let text = crate::clipboard::platform_read_text()?;
    Some(Content::Text(text))
}

pub fn key_state() -> (bool, bool, bool, bool, bool) {
    let flags = CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState);
    let v_down = CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, KEY_V);
    let command = flags.contains(CGEventFlags::MaskCommand);
    let shift = flags.contains(CGEventFlags::MaskShift);
    let alt = flags.contains(CGEventFlags::MaskAlternate);
    (v_down, command, shift, alt, false)
}

pub fn decode_image(bytes: &mut [u8]) -> Option<(u32, u32, Vec<u8>)> {
    let image = image::load_from_memory(bytes).ok()?.to_rgb8();
    let (width, height) = image.dimensions();
    Some((width, height, image.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_png_into_rgb() {
        let mut png = Vec::new();
        image::RgbImage::from_raw(2, 1, vec![255, 0, 0, 0, 255, 0])
            .unwrap()
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let (w, h, rgb) = decode_image(&mut png).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgb, vec![255, 0, 0, 0, 255, 0]);
    }
}

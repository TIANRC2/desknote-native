//! macOS settings location and LaunchAgent autostart.

use std::fs;
use std::path::PathBuf;

use objc2_app_kit::NSWorkspace;
use objc2_application_services::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{CFBoolean, CFDictionary};
use objc2_core_graphics::{CGPreflightListenEventAccess, CGRequestListenEventAccess};
use objc2_foundation::{NSString, NSURL};

const LABEL: &str = "com.desknote.app";

pub fn data_dir() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("HOME")?)
            .join("Library")
            .join("Application Support")
            .join(LABEL),
    )
}

fn plist_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("HOME")?)
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LABEL}.plist")),
    )
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn launch_agent_plist(arguments: &[String]) -> String {
    let args = arguments
        .iter()
        .map(|arg| format!("        <string>{}</string>", xml_escape(arg)))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
{args}
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
    )
}

fn open_settings_url(url: &str) {
    if let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(url)) {
        let _ = NSWorkspace::sharedWorkspace().openURL(&ns_url);
    }
}

pub fn accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Ask the system to show the Accessibility prompt; this also registers the app in the list.
pub fn request_accessibility_prompt() -> bool {
    let keys = [unsafe { kAXTrustedCheckOptionPrompt }];
    let values = [CFBoolean::new(true)];
    let options = CFDictionary::from_slices(&keys, &values);
    let options: &CFDictionary = options.as_ref();
    unsafe { AXIsProcessTrustedWithOptions(Some(options)) }
}

pub fn open_accessibility_settings() {
    request_accessibility_prompt();
    open_settings_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
}

pub fn input_monitoring_trusted() -> bool {
    CGPreflightListenEventAccess()
}

pub fn request_input_monitoring() {
    let _ = CGRequestListenEventAccess();
}

pub fn open_input_monitoring_settings() {
    open_settings_url("x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent");
}

pub fn autostart_enabled() -> bool {
    plist_path().is_some_and(|path| path.exists())
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let path = plist_path().ok_or_else(|| "找不到用户主目录".to_string())?;
    if !enabled {
        return match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        };
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&path, launch_agent_plist(&launch_command(&exe)))
        .map_err(|e| e.to_string())
}

/// Inside a `.app` bundle, launch through `open` so LaunchServices starts the bundle normally.
fn launch_command(exe: &std::path::Path) -> Vec<String> {
    let mut current = Some(exe);
    while let Some(path) = current {
        if path.extension().and_then(|ext| ext.to_str()) == Some("app") {
            return vec![
                "/usr/bin/open".to_string(),
                "-a".to_string(),
                path.to_string_lossy().into_owned(),
                "--args".to_string(),
                "--autostart".to_string(),
            ];
        }
        current = path.parent();
    }
    vec![exe.to_string_lossy().into_owned(), "--autostart".to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_agent_plist_has_args_and_escapes() {
        let plist = launch_agent_plist(&["/Applications/A & B/DesknoteNative".to_string(), "--autostart".to_string()]);
        assert!(plist.contains("<string>/Applications/A &amp; B/DesknoteNative</string>"));
        assert!(plist.contains("<string>--autostart</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
    }

    #[test]
    fn bundle_executable_launches_via_open() {
        let exe = std::path::Path::new("/Applications/Desknote Native.app/Contents/MacOS/DesknoteNative");
        let command = launch_command(exe);
        assert_eq!(command[0], "/usr/bin/open");
        assert_eq!(command[2], "/Applications/Desknote Native.app");
        assert_eq!(command.last().unwrap(), "--autostart");
        let bare = launch_command(std::path::Path::new("/Users/me/desknote/target/release/desknote-native"));
        assert_eq!(bare.len(), 2);
        assert_eq!(bare[1], "--autostart");
    }
}

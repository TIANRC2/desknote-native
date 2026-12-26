#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

// Preserve the shipped desktop entry until native editing passes acceptance.
#[cfg(any(windows, target_os = "macos"))]
include!("desktop.rs");

#[cfg(not(any(windows, target_os = "macos")))]
fn main() -> std::process::ExitCode {
    eprintln!("DeskNote requires macOS or Windows.");
    std::process::ExitCode::FAILURE
}

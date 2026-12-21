//! macOS builds currently ship without in-app updates; the UI hides the update controls.

use eframe::egui;

#[allow(dead_code)]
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

pub fn snapshot() -> Snapshot {
    Snapshot {
        phase: Phase::Idle,
        version: None,
        percent: 0,
        checked: false,
        error: None,
    }
}

pub fn configured() -> bool {
    false
}

pub fn start(_ctx: egui::Context) {}

pub fn check() {}

pub fn download() {}

pub fn ignore() {}

pub fn install() -> Result<(), String> {
    Err("macOS 版暂不支持应用内更新".to_string())
}

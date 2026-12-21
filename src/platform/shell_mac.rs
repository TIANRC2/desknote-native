//! macOS shell open / reveal via NSWorkspace.

use std::path::Path;

use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSArray, NSString, NSURL};

fn file_url(path: &Path) -> objc2::rc::Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

pub fn open_path(path: &Path) -> Result<(), String> {
    let url = file_url(path);
    if NSWorkspace::sharedWorkspace().openURL(&url) {
        Ok(())
    } else {
        Err("无法用默认应用打开文件".to_string())
    }
}

pub fn reveal_path(path: &Path) -> Result<(), String> {
    let url = file_url(path);
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
    Ok(())
}

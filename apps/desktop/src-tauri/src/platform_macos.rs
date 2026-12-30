//! macOS 原生集成：在 `cargo run` 非 .app Bundle 启动时显式设置 Dock 栏与任务切换器图标。

use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSImage};
use objc2_foundation::NSData;

const APP_ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");

/// 将应用激活策略设为 Regular，并注入内嵌的彩色 ZeroFlow 图标到 Dock 栏。
pub fn init_macos_dock_icon() {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("[ZeroFlow] 跳过 macOS Dock 图标设置：当前不在主线程");
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    let data = NSData::with_bytes(APP_ICON_PNG);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        unsafe {
            app.setApplicationIconImage(Some(&image));
        }
    } else {
        eprintln!("[ZeroFlow] 无法从内嵌 PNG 解码 macOS Dock 图标");
    }
}

/// 在重复启动唤醒时主动将当前唯一 ZeroFlow 应用置前显示。
pub fn activate_app() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.activate();
}

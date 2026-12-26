//! 跨平台窗口外壳工厂：
//! - macOS：启用原生红绿灯与 Overlay 透明标题栏（保留原生窗口阴影、圆角与缩放动画）
//! - Windows / Linux：保持无边框自绘标题栏

use tauri::{AppHandle, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// 创建统一尺寸与系统外观策略的工作台窗口。
pub fn build_workbench_window(
    app: &AppHandle,
    label: &str,
    title: &str,
) -> tauri::Result<WebviewWindow> {
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App("index.html".into()))
        .title(title)
        .inner_size(1440.0, 900.0)
        .min_inner_size(900.0, 640.0);

    #[cfg(target_os = "macos")]
    let builder = builder
        .decorations(true)
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(16.0, 21.0));

    #[cfg(not(target_os = "macos"))]
    let builder = builder.decorations(false).shadow(true);

    builder.build()
}

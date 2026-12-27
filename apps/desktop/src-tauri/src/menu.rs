//! 原生全局菜单栏（macOS）：支持中英文动态切换，并将菜单动作转发至当前聚焦窗口。

use tauri::{AppHandle, Emitter, Manager};

/// 根据语言标识构建并应用原生全局菜单栏（仅 macOS 启用）。
#[cfg(target_os = "macos")]
pub fn apply_app_menu(app: &AppHandle, locale: &str) -> tauri::Result<()> {
    use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};

    let is_en = locale.starts_with("en");
    let t = |zh: &'static str, en: &'static str| if is_en { en } else { zh };

    // 1. 应用主菜单 (ZeroFlow)
    // 「关于 ZeroFlow」使用自定义菜单项打开应用内关于弹窗，展示完整版本/许可证/项目主页信息
    let about_item = MenuItemBuilder::with_id("menu:about", t("关于 ZeroFlow", "About ZeroFlow"))
        .build(app)?;
    let settings_item = MenuItemBuilder::with_id("menu:open-settings", t("设置…", "Settings…"))
        .accelerator("CmdOrCtrl+,")
        .build(app)?;
    let cmd_palette_item =
        MenuItemBuilder::with_id("menu:command-palette", t("命令面板…", "Command Palette…"))
            .accelerator("CmdOrCtrl+K")
            .build(app)?;

    let app_submenu = SubmenuBuilder::new(app, "ZeroFlow")
        .item(&about_item)
        .separator()
        .item(&settings_item)
        .item(&cmd_palette_item)
        .separator()
        .item(&PredefinedMenuItem::services(app, Some(t("服务", "Services")))?)
        .separator()
        .item(&PredefinedMenuItem::hide(app, Some(t("隐藏 ZeroFlow", "Hide ZeroFlow")))?)
        .item(&PredefinedMenuItem::hide_others(app, Some(t("隐藏其他", "Hide Others")))?)
        .item(&PredefinedMenuItem::show_all(app, Some(t("全部显示", "Show All")))?)
        .separator()
        .item(&PredefinedMenuItem::quit(app, Some(t("退出 ZeroFlow", "Quit ZeroFlow")))?)
        .build()?;

    // 2. 文件菜单
    let new_window_item =
        MenuItemBuilder::with_id("menu:new-local-window", t("新建窗口", "New Window"))
            .accelerator("CmdOrCtrl+Shift+N")
            .build(app)?;
    let remote_item =
        MenuItemBuilder::with_id("menu:remote-connect", t("远程连接…", "Remote Connect…"))
            .accelerator("CmdOrCtrl+Shift+R")
            .build(app)?;
    let add_ws_item =
        MenuItemBuilder::with_id("menu:add-workspace", t("添加项目…", "Add Project…"))
            .accelerator("CmdOrCtrl+O")
            .build(app)?;

    let file_submenu = SubmenuBuilder::new(app, t("文件", "File"))
        .item(&new_window_item)
        .item(&remote_item)
        .item(&add_ws_item)
        .separator()
        .item(&PredefinedMenuItem::close_window(app, Some(t("关闭窗口", "Close Window")))?)
        .build()?;

    // 3. 编辑菜单（保障 WKWebView 全部剪贴板与撤销快捷键可用）
    let edit_submenu = SubmenuBuilder::new(app, t("编辑", "Edit"))
        .item(&PredefinedMenuItem::undo(app, Some(t("撤销", "Undo")))?)
        .item(&PredefinedMenuItem::redo(app, Some(t("重做", "Redo")))?)
        .separator()
        .item(&PredefinedMenuItem::cut(app, Some(t("剪切", "Cut")))?)
        .item(&PredefinedMenuItem::copy(app, Some(t("复制", "Copy")))?)
        .item(&PredefinedMenuItem::paste(app, Some(t("粘贴", "Paste")))?)
        .item(&PredefinedMenuItem::select_all(app, Some(t("全选", "Select All")))?)
        .build()?;

    // 4. 视图菜单
    let nav_tower = MenuItemBuilder::with_id("menu:nav-tower", t("运行态势", "Control Tower"))
        .accelerator("CmdOrCtrl+1")
        .build(app)?;
    let nav_approvals =
        MenuItemBuilder::with_id("menu:nav-approvals", t("决策收件箱", "Inbox"))
            .accelerator("CmdOrCtrl+2")
            .build(app)?;
    let nav_ops = MenuItemBuilder::with_id("menu:nav-ops", t("运维与度量", "Operations"))
        .accelerator("CmdOrCtrl+3")
        .build(app)?;
    let nav_studio = MenuItemBuilder::with_id("menu:nav-studio", t("编排工坊", "Studio"))
        .accelerator("CmdOrCtrl+4")
        .build(app)?;
    let nav_market = MenuItemBuilder::with_id("menu:nav-market", t("资产集市", "Assets"))
        .accelerator("CmdOrCtrl+5")
        .build(app)?;
    let toggle_sidebar =
        MenuItemBuilder::with_id("menu:toggle-sidebar", t("切换侧边栏", "Toggle Sidebar"))
            .accelerator("CmdOrCtrl+B")
            .build(app)?;
    let toggle_theme =
        MenuItemBuilder::with_id("menu:toggle-theme", t("切换明暗模式", "Toggle Appearance"))
            .accelerator("CmdOrCtrl+Shift+L")
            .build(app)?;

    let view_submenu = SubmenuBuilder::new(app, t("视图", "View"))
        .item(&nav_tower)
        .item(&nav_approvals)
        .item(&nav_ops)
        .item(&nav_studio)
        .item(&nav_market)
        .separator()
        .item(&toggle_sidebar)
        .item(&toggle_theme)
        .separator()
        .item(&PredefinedMenuItem::fullscreen(app, Some(t("切换全屏", "Toggle Full Screen")))?)
        .build()?;

    // 5. 窗口菜单
    let window_submenu = SubmenuBuilder::new(app, t("窗口", "Window"))
        .item(&PredefinedMenuItem::minimize(app, Some(t("最小化", "Minimize")))?)
        .item(&PredefinedMenuItem::maximize(app, Some(t("缩放", "Zoom")))?)
        .separator()
        .item(&PredefinedMenuItem::bring_all_to_front(
            app,
            Some(t("前置全部窗口", "Bring All to Front")),
        )?)
        .separator()
        .item(&PredefinedMenuItem::close_window(app, Some(t("关闭窗口", "Close Window")))?)
        .build()?;

    let menu = MenuBuilder::new(app)
        .items(&[
            &app_submenu,
            &file_submenu,
            &edit_submenu,
            &view_submenu,
            &window_submenu,
        ])
        .build()?;

    app.set_menu(menu)?;
    Ok(())
}

/// 非 macOS 平台保留无边框窗口，不注入顶部系统菜单栏。
#[cfg(not(target_os = "macos"))]
pub fn apply_app_menu(_app: &AppHandle, _locale: &str) -> tauri::Result<()> {
    Ok(())
}

/// 统一分发原生菜单事件：本地新建窗口由宿主直接执行，其余动作发送至当前聚焦窗口。
pub fn handle_menu_event(app: &AppHandle, event_id: &str) {
    if event_id == "menu:new-local-window" {
        let app_clone = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let _ = crate::commands::open_new_local_window_internal(&app_clone);
        });
        return;
    }

    if !event_id.starts_with("menu:") {
        return;
    }

    let target_label = {
        let windows = app.webview_windows();
        windows
            .iter()
            .find_map(|(label, win)| {
                if win.is_focused().unwrap_or(false) {
                    Some(label.clone())
                } else {
                    None
                }
            })
            .or_else(|| {
                if windows.contains_key("main") {
                    Some("main".to_string())
                } else {
                    windows.keys().next().cloned()
                }
            })
    };

    if let Some(label) = target_label {
        let _ = app.emit_to(&label, "zeroflow://menu-action", event_id);
    }
}

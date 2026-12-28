//! 子进程拉起的跨平台辅助：杜绝 Windows 控制台闪窗。
//!
//! release 版桌面端是 GUI 子系统进程（自身无控制台）。在 Windows 上用 `Command` 拉起
//! `git` / `cmd` / 运行时 CLI 等控制台程序时，若不带 `CREATE_NO_WINDOW`，系统会为子进程
//! 新开一个黑色命令行窗口（长驻子进程期间一直停留）；该标志不会向孙进程传递，
//! 因此每一个拉起点都必须显式设置。

use std::process::Command;

/// Windows `CREATE_NO_WINDOW`：子进程不分配控制台窗口。
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 构造不会在 Windows 上闪现控制台窗口的子进程命令（`std::process::Command`）。
///
/// 桌面端进程内拉起的控制台程序必须经由本函数创建，禁止直接 `Command::new`；
/// 异步场景使用 `tokio::process::Command` 时，须在 `#[cfg(windows)]` 块内设置
/// `cmd.creation_flags(CREATE_NO_WINDOW)`，或使用 `zf_runtime_kit::proc::configure_isolated_command`。
pub fn hidden_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

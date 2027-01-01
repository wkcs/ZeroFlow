# ZeroFlow 三平台安装包打包与发布指南

本文档说明如何在 **Windows / macOS / Linux** 三平台本地构建 ZeroFlow 桌面端安装包，以及如何通过 GitHub Actions 自动化产出多平台发行包。

---

## 一、三平台产物矩阵

打包流程会自动内嵌已构建前端（`apps/desktop/dist`）、官方内置资产（`builtins/` 与 `official-plugins/`，运行时自动释放至 `$ZEROFLOW_HOME/bundled_assets/`）、同版本 `zf` CLI sidecar（随安装包释放到应用可执行文件同级目录，无需额外配置即可供 MCP、Hook 与远端连接调用），以及同目标架构的全部普通动态插件（`plugins/` 下的运行时适配器、市场源、通知器等 cdylib，随安装包释放到 `zf-plugins/` 目录，首次启动时由宿主自动同步到 `$ZEROFLOW_HOME/plugins/`，无需再手工执行 `build-plugins.mjs --sync-home`）。

| 平台 | 支持架构 | 默认安装包格式 | 独立 CLI 与远端插件包 |
| --- | --- | --- | --- |
| **macOS** | Apple Silicon (`aarch64-apple-darwin`) / Intel (`x86_64-apple-darwin`) / Universal (`universal-apple-darwin`) | `.dmg`、`.app` | `zf-<version>-<target>`、`zf-plugins-<version>-<target>.tar.gz` |
| **Windows** | x64 (`x86_64-pc-windows-msvc`) / ARM64 (`aarch64-pc-windows-msvc`) | NSIS (`-setup.exe`，默认当前用户免 UAC 安装，内置简中/英文)、WiX (`.msi`) | `zf-<version>-<target>.exe`、`zf-plugins-<version>-<target>.tar.gz` |
| **Linux** | x64 (`x86_64-unknown-linux-gnu`) / ARM64 (`aarch64-unknown-linux-gnu`) | `.deb`、`.rpm`、`.AppImage` | `zf-<version>-<target>`、`zf-plugins-<version>-<target>.tar.gz` |

所有产物统一归集到 `release-artifacts/<platform>-<target>/`，并自动生成 `SHA256SUMS.txt` 校验文件。

---

## 二、配置文件结构

- `apps/desktop/src-tauri/tauri.conf.json`：三平台通用应用元数据、多尺寸图标、NSIS/WiX/DMG/DEB/RPM/AppImage 配置。
- `apps/desktop/src-tauri/tauri.macos.conf.json`：macOS 默认打包目标 `["app", "dmg"]`。
- `apps/desktop/src-tauri/tauri.windows.conf.json`：Windows 默认打包目标 `["nsis", "msi"]`。
- `apps/desktop/src-tauri/tauri.linux.conf.json`：Linux 默认打包目标 `["deb", "rpm", "appimage"]`。
- `apps/desktop/src-tauri/tauri.bundle.conf.json`：打包阶段附加的 `externalBin`（`binaries/zf`）叠加配置。与主配置分离后，日常开发执行 `cargo check` / `cargo test --workspace` 不会因未预编译 sidecar 而报错。
- `apps/desktop/src-tauri/resources/`：打包脚本按目标架构编译并暂存的普通插件目录 `zf-plugins/`（`<plugin-name>/zpf.toml` + `lib/<cdylib>`）及自动生成的 Tauri 资源叠加配置 `tauri.plugins.conf.json`，用于把插件映射进安装包的 `zf-plugins/`。两者均为生成产物，已加入 `.gitignore`。
- `scripts/package/package.mjs`：跨平台统一打包入口脚本（Node.js ESM，Win/macOS/Linux 通用），内部复用 `scripts/build-plugins.mjs` 编译插件。

---

## 三、本地前置环境准备

三平台均需预先安装：
- Rust 工具链（`rustup` / `cargo`）
- Node.js >= 20 与 Yarn 1.x
- Tauri CLI v2：`cargo install tauri-cli --version ^2`

### macOS
- 安装 Xcode Command Line Tools：`xcode-select --install`
- 如需构建 Universal 通用包，先安装双架构 Rust 目标：
  ```bash
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  ```

### Windows
- 安装 Visual Studio Build Tools（勾选「使用 C++ 的桌面开发」与 Windows SDK）
- Tauri 会自动按需下载 NSIS 与 WiX 工具链（无需手工安装）

### Linux (Ubuntu / Debian)
```bash
sudo apt-get update
sudo apt-get install -y \
  libwebkit2gtk-4.1-dev \
  libappindicator3-dev \
  librsvg2-dev \
  patchelf \
  rpm \
  libssl-dev \
  libxdo-dev \
  build-essential \
  pkg-config \
  file
```

---

## 四、本地一键打包命令

先安装前端依赖：
```bash
yarn --cwd apps/desktop install --frozen-lockfile
```

### 快捷命令（推荐）

```bash
# 自动识别当前宿主平台并产出该平台全部默认安装包
yarn --cwd apps/desktop package

# macOS（当前架构 .app + .dmg）
yarn --cwd apps/desktop package:mac

# macOS Universal（同时包含 Apple Silicon 与 Intel）
yarn --cwd apps/desktop package:mac:universal

# Windows（NSIS -setup.exe + WiX .msi）
yarn --cwd apps/desktop package:win

# Linux（.deb + .rpm + .AppImage）
yarn --cwd apps/desktop package:linux
```

### 高级参数

直接调用 `scripts/package/package.mjs` 可精细控制打包行为：

```bash
# 仅打包指定格式（例如仅打 dmg，或仅打 nsis，或仅打 deb 与 appimage）
node scripts/package/package.mjs --bundles dmg --no-sign
node scripts/package/package.mjs --bundles nsis
node scripts/package/package.mjs --bundles deb,appimage

# 指定版本号覆盖与自定义输出目录
node scripts/package/package.mjs --version 0.2.0 --out-dir dist-release

# 仅打包桌面端本体，不内嵌 zf CLI 与普通动态插件
node scripts/package/package.mjs --no-sidecar --no-plugins

# 查看全部参数说明
node scripts/package/package.mjs --help
```

### 安装包内的普通动态插件

安装包随附的 `zf-plugins/` 目录在各平台的位置如下，宿主启动时按此顺序探测并同步缺失的插件到 `$ZEROFLOW_HOME/plugins/`：

| 平台 | 安装包内位置 |
| --- | --- |
| **macOS** | `ZeroFlow.app/Contents/Resources/zf-plugins/` |
| **Windows** | 安装目录下的 `zf-plugins/`（与 `zeroflow-desktop.exe`、`zf.exe` 同级） |
| **Linux** | `/usr/lib/ZeroFlow/zf-plugins/`（deb / rpm / AppImage 均适用） |

macOS Universal 包（`--target universal-apple-darwin`）会分别编译 arm64 与 x64 插件并经 `lipo` 合并为同一动态库，清单中同时登记两个架构。启用代码签名时，若当前钥匙串中存在 `APPLE_SIGNING_IDENTITY` 对应的签名身份，脚本会在打包前预先签名插件动态库（Tauri 本身不会签名 `Resources/` 下的动态库，缺少签名的动态库会导致公证失败）；使用 `APPLE_CERTIFICATE` 证书导入流程时，身份在 `cargo tauri build` 内部才建立，脚本无法提前签名并会输出警告。

---

## 五、GitHub Actions 三平台自动化构建与发布

仓库已内置 [`.github/workflows/release.yml`](../.github/workflows/release.yml)，基于原生云端矩阵同时构建：
- `macos-14` -> `aarch64-apple-darwin`（Apple Silicon `.dmg`）
- `macos-14` -> `x86_64-apple-darwin`（Intel `.dmg`）
- `windows-latest` -> `x86_64-pc-windows-msvc`（NSIS `.exe` + WiX `.msi`）
- `ubuntu-22.04` -> `x86_64-unknown-linux-gnu`（`.deb` + `.rpm` + `.AppImage`）

### 触发方式

1. **标准发版与按版本 Tag 自动发布草稿 Release（推荐）**：
   先通过项目级发版 Skill（[`.agents/skills/version-release/SKILL.md`](../.agents/skills/version-release/SKILL.md)）或统一版本脚本完成全仓清单同步、`CHANGELOG.md` 更新、`chore(release): vX.Y.Z` 提交与本地 Annotated Tag 创建，再手工推送分支与 Tag：
   ```bash
   # 1. 统一升版、写入中文 CHANGELOG.md、提交并打本地 Annotated Tag（不自动 push）
   node scripts/version.mjs release --bump patch --notes-stdin <<'EOF'
   ### 修复
   - **桌面端**：示例修复说明。
   EOF

   # 2. 人工确认无误后推送分支与 Tag 触发三平台打包
   git push origin <branch> && git push origin v0.1.1
   ```
   推送 `v*` Tag 后，流水线会先执行前置 **`verify-version` 门禁**（运行 `node scripts/version.mjs check --tag "$GITHUB_REF_NAME" --strict-changelog`），确认 Tag、根 `Cargo.toml`、`Cargo.lock`、`tauri.conf.json`、`package.json`、`plugin-sdk`、全部 `plugins/*/zpf.toml` 以及 `CHANGELOG.md` 完全一致后才启动四平台构建；最终归集产物、合并全局 `SHA256SUMS.txt`，并自动提取 `CHANGELOG.md` 对应版本的中文变更说明填充草稿 GitHub Release 正文。
2. **手动试构建（`workflow_dispatch`）**：
   在 GitHub Actions 页面手动触发 `Build & Release Desktop Installers`，默认仅校验仓库清单一致性并上传可下载的 Workflow Artifacts；如需同步创建 Release，填写 `version` 并勾选 `create_release`（若该版本尚未写入 `CHANGELOG.md`，发布步骤会自动回退使用 GitHub 自动生成的 Release Notes）。

### 可选代码签名与公证（GitHub Secrets）

未配置以下 Secret 时，工作流会自动构建未签名安装包；配置后会自动启用对应平台签名与公证：

| 平台 | Secret 名称 | 说明 |
| --- | --- | --- |
| macOS | `APPLE_CERTIFICATE` | Base64 编码的 Developer ID Application `.p12` 证书 |
| macOS | `APPLE_CERTIFICATE_PASSWORD` | `.p12` 证书导出密码 |
| macOS | `APPLE_SIGNING_IDENTITY` | 签名身份全称（如 `Developer ID Application: ...`） |
| macOS | `APPLE_ID` / `APPLE_PASSWORD` / `APPLE_TEAM_ID` | Apple 公证（Notarization）凭据 |
| Tauri Updater | `TAURI_SIGNING_PRIVATE_KEY` / `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | 可选更新签名私钥 |

#!/usr/bin/env node
/**
 * ZeroFlow 三平台安装包统一打包脚本（Windows / macOS / Linux）。
 *
 * 主要流程：
 * 1. 校验本地工具链（rustc / cargo / yarn / cargo-tauri）与目标平台一致性；
 * 2. 编译对应目标架构的 `zf` CLI，并作为 Tauri externalBin sidecar 注入安装包；
 *    （macOS `universal-apple-darwin` 会自动编译 arm64 + x64 并通过 `lipo` 合并）
 * 3. 调用 `cargo tauri build` 构建前端、内嵌资产与三平台原生安装包；
 * 4. 归集所有安装包与独立 `zf` CLI 产物至输出目录，并生成 `SHA256SUMS.txt`。
 */

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, "..", "..");
const DESKTOP_DIR = path.join(REPO_ROOT, "apps", "desktop");
const TAURI_DIR = path.join(DESKTOP_DIR, "src-tauri");
const BINARIES_DIR = path.join(TAURI_DIR, "binaries");
const TAURI_CONF_PATH = path.join(TAURI_DIR, "tauri.conf.json");
const BUNDLE_OVERLAY_PATH = path.join(TAURI_DIR, "tauri.bundle.conf.json");

const HOST_PLATFORM_MAP = {
  darwin: "macos",
  win32: "windows",
  linux: "linux",
};

const INSTALLER_PATTERNS = {
  macos: [{ subdir: "dmg", extensions: [".dmg"] }],
  windows: [
    { subdir: "nsis", extensions: [".exe"] },
    { subdir: "msi", extensions: [".msi"] },
  ],
  linux: [
    { subdir: "deb", extensions: [".deb"] },
    { subdir: "rpm", extensions: [".rpm"] },
    { subdir: "appimage", extensions: [".AppImage"] },
  ],
};

function printHelp() {
  console.log(`ZeroFlow 跨平台安装包打包脚本

用法:
  node scripts/package/package.mjs [选项]

选项:
  --platform <macos|windows|linux>  限定目标平台（与当前宿主不匹配时报错提示）
  --target <triple>                 指定 Rust target triple（如 aarch64-apple-darwin、
                                    x86_64-apple-darwin、universal-apple-darwin、
                                    x86_64-pc-windows-msvc、x86_64-unknown-linux-gnu）
  --bundles <list>                  逗号分隔的打包格式，覆盖默认平台目标
                                    macOS:   app,dmg
                                    Windows: nsis,msi
                                    Linux:   deb,rpm,appimage
  --out-dir <dir>                   产物归集目录（默认: release-artifacts）
  --version <semver>                临时覆盖安装包版本号（例如 CI 按 tag 构建）
  --no-sidecar                      不内嵌 zf CLI sidecar（仅打包桌面端本体）
  --no-sign                         跳过代码签名（本地测试未配置证书时使用）
  --debug                           使用 debug 配置打包（默认 release）
  --ci                              启用 CI 非交互模式
  -h, --help                        显示本帮助信息

示例:
  yarn --cwd apps/desktop package
  yarn --cwd apps/desktop package:mac:universal
  node scripts/package/package.mjs --bundles dmg --no-sign
  node scripts/package/package.mjs --target x86_64-pc-windows-msvc --bundles nsis,msi
`);
}

function parseArgs(argv) {
  const opts = {
    platform: null,
    target: null,
    bundles: null,
    outDir: path.join(REPO_ROOT, "release-artifacts"),
    version: null,
    includeSidecar: true,
    noSign: false,
    debug: false,
    ci: Boolean(process.env.CI),
    help: false,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) {
        throw new Error(`参数 ${arg} 缺少取值`);
      }
      i += 1;
      return argv[i];
    };

    switch (arg) {
      case "-h":
      case "--help":
        opts.help = true;
        break;
      case "--platform":
        opts.platform = next().toLowerCase();
        break;
      case "--target":
        opts.target = next();
        break;
      case "--bundles":
        opts.bundles = next();
        break;
      case "--out-dir":
        opts.outDir = path.resolve(REPO_ROOT, next());
        break;
      case "--version":
        opts.version = next().replace(/^v/, "");
        break;
      case "--no-sidecar":
        opts.includeSidecar = false;
        break;
      case "--no-sign":
        opts.noSign = true;
        break;
      case "--debug":
        opts.debug = true;
        break;
      case "--ci":
        opts.ci = true;
        break;
      default:
        throw new Error(`未知参数: ${arg}（使用 --help 查看用法）`);
    }
  }

  return opts;
}

function runCommand(command, args, options = {}) {
  const { cwd = REPO_ROOT, capture = false, env = process.env } = options;
  console.log(`\n$ ${command} ${args.join(" ")}`);
  const result = spawnSync(command, args, {
    cwd,
    env,
    stdio: capture ? ["ignore", "pipe", "pipe"] : "inherit",
    encoding: "utf8",
    // Windows 下调用 .cmd / .bat（如 yarn）需启用 shell
    shell: process.platform === "win32" && !command.endsWith(".exe"),
  });

  if (result.error) {
    throw new Error(`无法执行命令 "${command}": ${result.error.message}`);
  }
  if (result.status !== 0) {
    const detail = capture && result.stderr ? `\n${result.stderr.trim()}` : "";
    throw new Error(`命令执行失败（退出码 ${result.status}）: ${command} ${args.join(" ")}${detail}`);
  }
  return capture ? result.stdout : "";
}

function checkTool(command, args, hint) {
  const res = spawnSync(command, args, {
    cwd: REPO_ROOT,
    stdio: ["ignore", "pipe", "pipe"],
    encoding: "utf8",
    shell: process.platform === "win32" && !command.endsWith(".exe"),
  });
  if (res.error || res.status !== 0) {
    throw new Error(`缺少必需工具 "${command}"。${hint}`);
  }
  return (res.stdout || "").trim().split(/\r?\n/)[0];
}

function detectHostTriple() {
  const stdout = runCommand("rustc", ["-vV"], { capture: true });
  const match = stdout.match(/^host:\s+(\S+)/m);
  if (!match) {
    throw new Error("无法从 `rustc -vV` 解析当前宿主 target triple");
  }
  return match[1];
}

function inferPlatformFromTriple(triple) {
  if (triple.includes("apple-darwin")) return "macos";
  if (triple.includes("windows")) return "windows";
  if (triple.includes("linux")) return "linux";
  return HOST_PLATFORM_MAP[process.platform] || process.platform;
}

function binaryExtForPlatform(platform) {
  return platform === "windows" ? ".exe" : "";
}

function ensureExecutable(filePath) {
  if (process.platform !== "win32") {
    fs.chmodSync(filePath, 0o755);
  }
}

function copyFileOverwrite(src, dst) {
  fs.mkdirSync(path.dirname(dst), { recursive: true });
  fs.copyFileSync(src, dst);
}

/**
 * 编译 zf CLI 并按 Tauri externalBin 命名规范放入 apps/desktop/src-tauri/binaries/。
 * 返回用于归集独立 CLI 产物的源二进制路径。
 */
function buildAndStageSidecar({ target, explicitTarget, hostTriple, profile, platform }) {
  fs.mkdirSync(BINARIES_DIR, { recursive: true });
  const ext = binaryExtForPlatform(platform);
  const cargoProfileArgs = profile === "release" ? ["--release"] : [];

  if (target === "universal-apple-darwin") {
    if (platform !== "macos") {
      throw new Error("`universal-apple-darwin` 仅支持在 macOS 上构建");
    }
    const arches = ["aarch64-apple-darwin", "x86_64-apple-darwin"];
    const builtBins = [];
    for (const archTriple of arches) {
      runCommand("cargo", [
        "build",
        ...cargoProfileArgs,
        "-p",
        "zf-cli",
        "--bin",
        "zf",
        "--target",
        archTriple,
      ]);
      const builtPath = path.join(REPO_ROOT, "target", archTriple, profile, "zf");
      const stagedPath = path.join(BINARIES_DIR, `zf-${archTriple}`);
      copyFileOverwrite(builtPath, stagedPath);
      ensureExecutable(stagedPath);
      builtBins.push(stagedPath);
    }

    const universalPath = path.join(BINARIES_DIR, "zf-universal-apple-darwin");
    runCommand("lipo", ["-create", ...builtBins, "-output", universalPath]);
    ensureExecutable(universalPath);
    console.log(`已合成 macOS Universal sidecar: ${path.relative(REPO_ROOT, universalPath)}`);
    return universalPath;
  }

  const cargoArgs = ["build", ...cargoProfileArgs, "-p", "zf-cli", "--bin", "zf"];
  if (explicitTarget) {
    cargoArgs.push("--target", target);
  }
  runCommand("cargo", cargoArgs);

  const builtPath = explicitTarget
    ? path.join(REPO_ROOT, "target", target, profile, `zf${ext}`)
    : path.join(REPO_ROOT, "target", profile, `zf${ext}`);

  if (!fs.existsSync(builtPath)) {
    throw new Error(`未找到已编译的 zf CLI 产物: ${builtPath}`);
  }

  const sidecarTriple = explicitTarget ? target : hostTriple;
  const stagedPath = path.join(BINARIES_DIR, `zf-${sidecarTriple}${ext}`);
  copyFileOverwrite(builtPath, stagedPath);
  ensureExecutable(stagedPath);
  console.log(`已注入 sidecar: ${path.relative(REPO_ROOT, stagedPath)}`);
  return builtPath;
}

function sha256File(filePath) {
  const hash = createHash("sha256");
  hash.update(fs.readFileSync(filePath));
  return hash.digest("hex");
}

function formatBytes(bytes) {
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  }
  if (bytes >= 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${bytes} B`;
}

function collectInstallers({ bundleDir, platform, target, version, outDir, cliBinaryPath }) {
  const platformOutDir = path.join(outDir, `${platform}-${target}`);
  fs.rmSync(platformOutDir, { recursive: true, force: true });
  fs.mkdirSync(platformOutDir, { recursive: true });

  const collected = [];
  const patterns = INSTALLER_PATTERNS[platform] || [];

  for (const { subdir, extensions } of patterns) {
    const dir = path.join(bundleDir, subdir);
    if (!fs.existsSync(dir)) continue;
    for (const entry of fs.readdirSync(dir)) {
      const fullPath = path.join(dir, entry);
      if (!fs.statSync(fullPath).isFile()) continue;
      if (extensions.some((ext) => entry.endsWith(ext))) {
        const dst = path.join(platformOutDir, entry);
        copyFileOverwrite(fullPath, dst);
        collected.push(dst);
      }
    }
  }

  // 同步归集独立的 zf CLI 二进制，方便终端与远端 SSH/WSL 部署使用
  if (cliBinaryPath && fs.existsSync(cliBinaryPath)) {
    const ext = binaryExtForPlatform(platform);
    const cliOutName = `zf-${version}-${target}${ext}`;
    const cliDst = path.join(platformOutDir, cliOutName);
    copyFileOverwrite(cliBinaryPath, cliDst);
    ensureExecutable(cliDst);
    collected.push(cliDst);
  }

  if (collected.length === 0) {
    console.warn(`警告: 未在 ${bundleDir} 发现安装包产物（可能仅构建了 .app 目录或启用了自定义格式）`);
    return { platformOutDir, collected };
  }

  const checksumLines = collected
    .sort((a, b) => path.basename(a).localeCompare(path.basename(b)))
    .map((filePath) => `${sha256File(filePath)}  ${path.basename(filePath)}`);

  const sumsPath = path.join(platformOutDir, "SHA256SUMS.txt");
  fs.writeFileSync(sumsPath, `${checksumLines.join("\n")}\n`, "utf8");

  return { platformOutDir, collected, sumsPath };
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    printHelp();
    return;
  }

  const hostPlatform = HOST_PLATFORM_MAP[process.platform];
  if (!hostPlatform) {
    throw new Error(`暂不支持当前宿主操作系统: ${process.platform}`);
  }

  if (opts.platform && !["macos", "windows", "linux"].includes(opts.platform)) {
    throw new Error(`无效平台 "${opts.platform}"，可选值: macos / windows / linux`);
  }

  if (opts.platform && opts.platform !== hostPlatform) {
    throw new Error(
      `当前宿主系统为 ${hostPlatform}，无法直接在本地构建 ${opts.platform} 原生安装包。\n` +
        `请在 ${opts.platform} 机器上执行本命令，或推送 Tag / 触发 GitHub Actions (.github/workflows/release.yml) 完成三平台自动化打包。`,
    );
  }

  if (opts.version && !/^\d+\.\d+\.\d+([-.][0-9A-Za-z.]+)?$/.test(opts.version)) {
    throw new Error(`版本号格式无效: "${opts.version}"（需符合 SemVer，如 0.1.0 或 0.2.0-rc.1）`);
  }

  console.log("=== 1. 检查构建工具链 ===");
  console.log(`rustc:       ${checkTool("rustc", ["--version"], "请安装 Rust 工具链: https://rustup.rs")}`);
  console.log(`cargo:       ${checkTool("cargo", ["--version"], "请安装 Rust 工具链: https://rustup.rs")}`);
  console.log(`yarn:        ${checkTool("yarn", ["--version"], "请安装 Yarn 1.x: corepack enable 或 npm i -g yarn")}`);
  console.log(
    `cargo-tauri: ${checkTool("cargo", ["tauri", "--version"], "请安装 Tauri CLI v2: cargo install tauri-cli --version ^2")}`,
  );

  const hostTriple = detectHostTriple();
  const explicitTarget = Boolean(opts.target);
  const resolvedTarget = opts.target || hostTriple;
  const targetPlatform = inferPlatformFromTriple(resolvedTarget);

  if (targetPlatform !== hostPlatform) {
    throw new Error(
      `目标 triple "${resolvedTarget}" 属于 ${targetPlatform}，与当前宿主 ${hostPlatform} 不一致。\n` +
        `Tauri 原生安装包需在对应操作系统或 GitHub Actions 矩阵中构建。`,
    );
  }

  const tauriConf = JSON.parse(fs.readFileSync(TAURI_CONF_PATH, "utf8"));
  const version = opts.version || tauriConf.version;
  const profile = opts.debug ? "debug" : "release";

  console.log("\n=== 打包配置摘要 ===");
  console.log(`应用名称: ${tauriConf.productName}`);
  console.log(`版本号:   ${version}`);
  console.log(`平台:     ${hostPlatform}`);
  console.log(`目标架构: ${resolvedTarget}`);
  console.log(`构建模式: ${profile}`);
  console.log(`内嵌 zf:  ${opts.includeSidecar ? "是" : "否"}`);
  console.log(`输出目录: ${path.relative(REPO_ROOT, opts.outDir)}`);

  let cliBinaryPath = null;
  if (opts.includeSidecar) {
    console.log("\n=== 2. 编译并注入 zf CLI sidecar ===");
    cliBinaryPath = buildAndStageSidecar({
      target: resolvedTarget,
      explicitTarget,
      hostTriple,
      profile,
      platform: hostPlatform,
    });
  }

  console.log("\n=== 3. 构建前端与原生安装包 (cargo tauri build) ===");
  const tauriArgs = ["tauri", "build"];
  if (opts.includeSidecar) {
    tauriArgs.push("--config", BUNDLE_OVERLAY_PATH);
  }
  if (opts.version) {
    tauriArgs.push("--config", JSON.stringify({ version: opts.version }));
  }
  if (explicitTarget) {
    tauriArgs.push("--target", resolvedTarget);
  }
  if (opts.bundles) {
    tauriArgs.push("--bundles", opts.bundles);
  }
  if (opts.debug) {
    tauriArgs.push("--debug");
  }
  if (opts.noSign) {
    tauriArgs.push("--no-sign");
  }
  if (opts.ci) {
    tauriArgs.push("--ci");
  }

  const buildEnv = { ...process.env };
  if (opts.ci) {
    buildEnv.CI = "true";
  }

  runCommand("cargo", tauriArgs, { cwd: DESKTOP_DIR, env: buildEnv });

  console.log("\n=== 4. 归集安装包与生成 SHA-256 校验文件 ===");
  const bundleDir = explicitTarget
    ? path.join(REPO_ROOT, "target", resolvedTarget, profile, "bundle")
    : path.join(REPO_ROOT, "target", profile, "bundle");

  const { platformOutDir, collected, sumsPath } = collectInstallers({
    bundleDir,
    platform: hostPlatform,
    target: resolvedTarget,
    version,
    outDir: opts.outDir,
    cliBinaryPath,
  });

  console.log("\n=== 打包完成 ===");
  console.log(`原始 Tauri 产物目录: ${path.relative(REPO_ROOT, bundleDir)}`);
  console.log(`归集输出目录:        ${path.relative(REPO_ROOT, platformOutDir)}`);
  for (const filePath of collected) {
    const size = formatBytes(fs.statSync(filePath).size);
    console.log(`  - ${path.basename(filePath)} (${size})`);
  }
  if (sumsPath) {
    console.log(`  - ${path.basename(sumsPath)}`);
  }
}

try {
  main();
} catch (err) {
  console.error(`\n[打包失败] ${err.message}`);
  process.exit(1);
}

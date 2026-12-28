#!/usr/bin/env node
/**
 * ZeroFlow 普通插件（动态库 cdylib）跨平台一键构建与同步脚本。
 *
 * 自动扫描 `plugins/` 下所有非核心插件（排除 3 个静态嵌入的核心必须插件：
 * `zf-hook-builtin`、`zf-vcs-git`、`zf-checker-builtin`），以 `--features zpf_export`
 * 编译为共享库，按 ZPF 标准目录结构（`<plugin-name>/zpf.toml` + `lib/<cdylib>`）
 * 输出到 `target/zf-plugins/`（默认），并可选同步到 `$ZEROFLOW_HOME/plugins/`。
 *
 * 本模块同时被 `scripts/package/package.mjs` 复用：打包安装包时按目标三元组构建全部普通插件
 * （macOS Universal 会分别编译 arm64 / x64 并经 `lipo` 合并为同一动态库），再作为 Tauri 资源随安装包分发。
 *
 * 用法示例：
 *   node scripts/build-plugins.mjs
 *   node scripts/build-plugins.mjs --release --sync-home
 *   node scripts/build-plugins.mjs --plugins zf-runtime-claude,zf-runtime-codex
 *   node scripts/build-plugins.mjs --target aarch64-apple-darwin --out-dir dist/zf-plugins
 *   node scripts/build-plugins.mjs --release --target universal-apple-darwin
 */

import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");

const CORE_CRATES = new Set([
  "zf-hook-builtin",
  "zf-vcs-git",
  "zf-checker-builtin",
]);

const UNIVERSAL_MACOS_TRIPLE = "universal-apple-darwin";
const UNIVERSAL_MACOS_ARCHES = ["aarch64-apple-darwin", "x86_64-apple-darwin"];

function parseArgs(argv) {
  const opts = {
    release: false,
    target: null,
    outDir: path.join(repoRoot, "target", "zf-plugins"),
    syncHome: false,
    onlyPlugins: null,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--release") {
      opts.release = true;
    } else if (arg === "--sync-home") {
      opts.syncHome = true;
    } else if (arg === "--target" && argv[i + 1]) {
      opts.target = argv[++i];
    } else if (arg === "--out-dir" && argv[i + 1]) {
      opts.outDir = path.resolve(argv[++i]);
    } else if (arg === "--plugins" && argv[i + 1]) {
      opts.onlyPlugins = new Set(
        argv[++i]
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean)
      );
    } else if (arg === "-h" || arg === "--help") {
      console.log(
        "用法: node scripts/build-plugins.mjs [--release] [--target <triple|universal-apple-darwin>] [--out-dir <dir>] [--plugins <a,b>] [--sync-home]"
      );
      process.exit(0);
    }
  }
  return opts;
}

function detectHostTriple() {
  const out = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  const match = out.match(/^host:\s*(\S+)/m);
  if (!match) {
    throw new Error("无法从 `rustc -vV` 解析当前宿主目标三元组");
  }
  return match[1];
}

function sharedLibFilename(crateName, triple) {
  const stem = crateName.replace(/-/g, "_");
  if (triple.includes("windows")) {
    return `${stem}.dll`;
  }
  if (triple.includes("apple-darwin")) {
    return `lib${stem}.dylib`;
  }
  return `lib${stem}.so`;
}

function parsePluginNameFromZpfToml(zpfContent, filePath) {
  const m = zpfContent.match(/^\s*name\s*=\s*"([^"]+)"/m);
  if (!m) {
    throw new Error(`无法从 ${filePath} 解析 [plugin].name`);
  }
  return m[1];
}

function injectNativeTargetIntoZpfToml(zpfContent, triple, relArtifactPath) {
  const normalized = zpfContent.replace(/\r\n/g, "\n").trimEnd();
  // 若源文件已存在 [runtime.native.targets]，追加当前平台映射，否则在文件末尾追加完整段落
  const entryLine = `"${triple}" = "${relArtifactPath}"`;
  if (/^\[runtime\.native\.targets\]/m.test(normalized)) {
    const escapedTriple = triple.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const existingRe = new RegExp(`^"${escapedTriple}"\\s*=.*$`, "m");
    if (existingRe.test(normalized)) {
      return `${normalized.replace(existingRe, entryLine)}\n`;
    }
    return `${normalized.replace(
      /^\[runtime\.native\.targets\]\s*$/m,
      `[runtime.native.targets]\n${entryLine}`
    )}\n`;
  }
  return `${normalized}\n\n[runtime.native.targets]\n${entryLine}\n`;
}

function discoverNormalPluginCrates(onlyPlugins) {
  const pluginsRoot = path.join(repoRoot, "plugins");
  const entries = fs.readdirSync(pluginsRoot, { withFileTypes: true });
  const list = [];
  for (const ent of entries) {
    if (!ent.isDirectory()) continue;
    const crateName = ent.name;
    if (CORE_CRATES.has(crateName)) continue;
    if (onlyPlugins && !onlyPlugins.has(crateName)) continue;
    const dir = path.join(pluginsRoot, crateName);
    const cargoToml = path.join(dir, "Cargo.toml");
    const zpfToml = path.join(dir, "zpf.toml");
    if (!fs.existsSync(cargoToml) || !fs.existsSync(zpfToml)) continue;
    const zpfContent = fs.readFileSync(zpfToml, "utf8");
    const pluginName = parsePluginNameFromZpfToml(zpfContent, zpfToml);
    list.push({ crateName, pluginName, dir, zpfContent });
  }
  list.sort((a, b) => a.crateName.localeCompare(b.crateName));
  return list;
}

function copyDirRecursive(src, dst) {
  fs.mkdirSync(dst, { recursive: true });
  for (const ent of fs.readdirSync(src, { withFileTypes: true })) {
    const s = path.join(src, ent.name);
    const d = path.join(dst, ent.name);
    if (ent.isDirectory()) {
      copyDirRecursive(s, d);
    } else if (ent.isFile()) {
      fs.copyFileSync(s, d);
    }
  }
}

function resolveUserPluginsDir() {
  if (process.env.ZEROFLOW_PLUGINS_DIR?.trim()) {
    return path.resolve(process.env.ZEROFLOW_PLUGINS_DIR.trim());
  }
  if (process.env.ZEROFLOW_HOME?.trim()) {
    return path.join(path.resolve(process.env.ZEROFLOW_HOME.trim()), "plugins");
  }
  return path.join(os.homedir(), ".zeroflow", "plugins");
}

/**
 * 把用户传入的 target 解析为实际需要编译的架构三元组：
 * 未指定时使用宿主三元组；macOS Universal 展开为 arm64 + x64 两个架构。
 */
export function resolveBuildTriples(target) {
  if (!target) {
    return [detectHostTriple()];
  }
  if (target === UNIVERSAL_MACOS_TRIPLE) {
    return [...UNIVERSAL_MACOS_ARCHES];
  }
  return [target];
}

/**
 * 构建全部普通插件并按 ZPF 标准目录结构暂存到 `outDir`。
 *
 * - `target` 为空时按宿主架构直接编译（不传 `--target`，产物位于 `target/<profile>/`）；
 * - `universal-apple-darwin` 会逐架构编译并经 `lipo` 合并为同一动态库，清单中同时登记两个架构映射；
 * - 返回每个插件的 `{ crateName, pluginName, pluginDir, libFile, libPath }`，供打包脚本做签名与归集。
 */
export function buildPlugins({ target = null, release = false, outDir, onlyPlugins = null } = {}) {
  const triples = resolveBuildTriples(target);
  const isUniversal = target === UNIVERSAL_MACOS_TRIPLE;
  const profileDir = release ? "release" : "debug";
  const plugins = discoverNormalPluginCrates(onlyPlugins);

  if (plugins.length === 0) {
    throw new Error("未找到任何待构建的普通插件 crate");
  }

  console.log(
    `[ZeroFlow Plugins] 开始构建 ${plugins.length} 个普通动态插件 (target=${target || triples[0]}, profile=${profileDir})…`
  );

  fs.mkdirSync(outDir, { recursive: true });

  const results = [];
  for (const p of plugins) {
    // 逐个构建动态库（单包开启 --features zpf_export，避免工作区多插件同时编译时导出符号冲突）
    const builtLibs = triples.map((triple) => {
      const cargoArgs = ["build", "-p", p.crateName, "--features", "zpf_export"];
      if (release) cargoArgs.push("--release");
      if (target) cargoArgs.push("--target", triple);

      console.log(`  -> 编译 ${p.crateName} (${p.pluginName}) [${triple}]`);
      const res = spawnSync("cargo", cargoArgs, {
        cwd: repoRoot,
        stdio: "inherit",
      });
      if (res.status !== 0) {
        throw new Error(`构建插件 ${p.crateName} 失败（退出码 ${res.status}）`);
      }

      const targetBinDir = target
        ? path.join(repoRoot, "target", triple, profileDir)
        : path.join(repoRoot, "target", profileDir);
      const libFile = sharedLibFilename(p.crateName, triple);
      const libPath = path.join(targetBinDir, libFile);
      if (!fs.existsSync(libPath)) {
        throw new Error(`未找到编译产物动态库: ${libPath}`);
      }
      return { triple, libPath };
    });

    // 两个架构的动态库文件名一致，Universal 产物沿用同一命名
    const libFile = sharedLibFilename(p.crateName, triples[0]);
    const pluginOutDir = path.join(outDir, p.pluginName);
    const libOutDir = path.join(pluginOutDir, "lib");
    fs.mkdirSync(libOutDir, { recursive: true });
    const libOutPath = path.join(libOutDir, libFile);
    if (isUniversal) {
      execFileSync("lipo", ["-create", ...builtLibs.map((b) => b.libPath), "-output", libOutPath], {
        stdio: "inherit",
      });
    } else {
      fs.copyFileSync(builtLibs[0].libPath, libOutPath);
    }

    let manifest = p.zpfContent;
    for (const { triple } of builtLibs) {
      manifest = injectNativeTargetIntoZpfToml(manifest, triple, `lib/${libFile}`);
    }
    fs.writeFileSync(path.join(pluginOutDir, "zpf.toml"), manifest, "utf8");

    results.push({
      crateName: p.crateName,
      pluginName: p.pluginName,
      pluginDir: pluginOutDir,
      libFile,
      libPath: libOutPath,
    });
  }

  console.log(`[ZeroFlow Plugins] 已输出至 ${outDir}`);
  return results;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const results = buildPlugins({
    target: opts.target,
    release: opts.release,
    outDir: opts.outDir,
    onlyPlugins: opts.onlyPlugins,
  });

  if (opts.syncHome) {
    const userDir = resolveUserPluginsDir();
    fs.mkdirSync(userDir, { recursive: true });
    for (const r of results) {
      copyDirRecursive(r.pluginDir, path.join(userDir, r.pluginName));
    }
    console.log(`[ZeroFlow Plugins] 已同步 ${results.length} 个普通插件至 ${userDir}`);
  }
}

// 仅作为 CLI 直接执行时运行；被 package.mjs 导入时仅暴露构建函数
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}

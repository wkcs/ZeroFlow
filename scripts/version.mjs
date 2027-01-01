#!/usr/bin/env node
/**
 * ZeroFlow 全仓版本号管理与自动化发版脚本（零第三方依赖，跨平台 ESM）。
 *
 * 单一真相源：根 `Cargo.toml` 的 `[workspace.package].version`。
 * 受控锁步文件：
 * - `Cargo.toml`（`[workspace.package]`）
 * - `Cargo.lock`（仅本地 workspace 成员包）
 * - `apps/desktop/src-tauri/tauri.conf.json`
 * - `apps/desktop/package.json`
 * - `packages/zeroflow-plugin-sdk/package.json`
 * - 动态扫描 `plugins/*\/zpf.toml`（`[plugin]`）
 */

import fs from "node:fs";
import path from "node:path";

const SEMVER_RE =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;

const FIXED_MANAGED_FILES = [
  { relPath: "Cargo.toml", kind: "toml-section", section: "workspace.package", isSourceOfTruth: true },
  { relPath: "apps/desktop/src-tauri/tauri.conf.json", kind: "json" },
  { relPath: "apps/desktop/package.json", kind: "json" },
  { relPath: "packages/zeroflow-plugin-sdk/package.json", kind: "json" },
];

/**
 * 解析并校验 SemVer 2.0.0 版本号（拒绝前导零、`v` 前缀或缺失段）。
 */
export function parseSemver(raw) {
  if (typeof raw !== "string") {
    throw new Error(`版本号必须为字符串，实际收到: ${typeof raw}`);
  }
  const trimmed = raw.trim();
  const match = trimmed.match(SEMVER_RE);
  if (!match) {
    throw new Error(`无效的 SemVer 2.0.0 版本号: "${raw}"（示例: 0.1.0 或 0.2.0-rc.1）`);
  }

  const prerelease = match[4] ? match[4].split(".") : [];
  for (const id of prerelease) {
    if (/^\d+$/.test(id) && id.length > 1 && id.startsWith("0")) {
      throw new Error(`SemVer 预发布数字标识禁止前导零: "${raw}"`);
    }
  }

  return {
    raw: trimmed,
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    prerelease,
    build: match[5] ?? null,
  };
}

/**
 * 比较两个合法 SemVer 2.0.0 版本号，返回 -1 / 0 / 1。
 */
export function compareSemver(aRaw, bRaw) {
  const a = parseSemver(aRaw);
  const b = parseSemver(bRaw);

  for (const key of ["major", "minor", "patch"]) {
    if (a[key] !== b[key]) {
      return a[key] > b[key] ? 1 : -1;
    }
  }

  // 无预发布标识的版本优先级高于同核心版本的预发布版本
  if (a.prerelease.length === 0 && b.prerelease.length === 0) return 0;
  if (a.prerelease.length === 0) return 1;
  if (b.prerelease.length === 0) return -1;

  const len = Math.max(a.prerelease.length, b.prerelease.length);
  for (let i = 0; i < len; i += 1) {
    const ai = a.prerelease[i];
    const bi = b.prerelease[i];
    if (ai === undefined) return -1;
    if (bi === undefined) return 1;
    if (ai === bi) continue;

    const aNum = /^\d+$/.test(ai);
    const bNum = /^\d+$/.test(bi);
    if (aNum && bNum) {
      const diff = Number(ai) - Number(bi);
      if (diff !== 0) return diff > 0 ? 1 : -1;
    } else if (aNum !== bNum) {
      // SemVer 2.0.0 规范：纯数字标识优先级低于非数字标识
      return aNum ? -1 : 1;
    } else {
      return ai > bi ? 1 : -1;
    }
  }
  return 0;
}

/**
 * 按 patch / minor / major 规则递增 SemVer 版本号。
 */
export function bumpSemver(currentRaw, level) {
  const cur = parseSemver(currentRaw);
  const hasPre = cur.prerelease.length > 0;

  switch (level) {
    case "patch":
      if (hasPre) {
        return `${cur.major}.${cur.minor}.${cur.patch}`;
      }
      return `${cur.major}.${cur.minor}.${cur.patch + 1}`;
    case "minor":
      if (hasPre && cur.patch === 0) {
        return `${cur.major}.${cur.minor}.0`;
      }
      return `${cur.major}.${cur.minor + 1}.0`;
    case "major":
      if (hasPre && cur.minor === 0 && cur.patch === 0) {
        return `${cur.major}.0.0`;
      }
      return `${cur.major + 1}.0.0`;
    default:
      throw new Error(`不支持的递增级别: "${level}"（可选值: patch / minor / major）`);
  }
}

/**
 * 规范化路径为 POSIX 相对路径，确保跨平台展示与校验一致。
 */
function toPosixRel(relPath) {
  return relPath.split(path.sep).join("/");
}

/**
 * 探测文本原有换行符（CRLF 或 LF），避免在 Windows 下写入引起无谓 diff。
 */
function detectEol(text) {
  return text.includes("\r\n") ? "\r\n" : "\n";
}

/**
 * 从 TOML 文本中读取指定 `[section]` 区块的某个字符串字段值（如 `version` 或 `name`）。
 */
function readTomlSectionField(content, sectionName, fieldName, fileLabel) {
  const lines = content.split(/\r?\n/);
  let currentSection = null;
  const fieldRe = new RegExp(`^\\s*${fieldName}\\s*=\\s*"([^"]+)"\\s*(?:#.*)?$`);

  for (const line of lines) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;

    // 区分表头 `[foo]` 与数组表头 `[[foo]]`，防止串入其他区块
    const arrayHeader = trimmed.match(/^\[\[([^\]]+)\]\]\s*(?:#.*)?$/);
    if (arrayHeader) {
      currentSection = `[[${arrayHeader[1].trim()}]]`;
      continue;
    }
    const tableHeader = trimmed.match(/^\[([^\]]+)\]\s*(?:#.*)?$/);
    if (tableHeader) {
      currentSection = tableHeader[1].trim();
      continue;
    }

    if (currentSection === sectionName) {
      const m = line.match(fieldRe);
      if (m) return m[1];
    }
  }

  throw new Error(`未在 ${fileLabel} 的 [${sectionName}] 区块中找到 ${fieldName} 字段`);
}

/**
 * 精准替换 TOML 指定 `[section]` 区块内的顶层 `version = "..."`，保留原文件注释与其余内容。
 */
function replaceTomlSectionVersion(content, sectionName, newVersion, fileLabel) {
  const eol = detectEol(content);
  const lines = content.split(/\r?\n/);
  let currentSection = null;
  let replaced = false;

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;

    const arrayHeader = trimmed.match(/^\[\[([^\]]+)\]\]\s*(?:#.*)?$/);
    if (arrayHeader) {
      currentSection = `[[${arrayHeader[1].trim()}]]`;
      continue;
    }
    const tableHeader = trimmed.match(/^\[([^\]]+)\]\s*(?:#.*)?$/);
    if (tableHeader) {
      currentSection = tableHeader[1].trim();
      continue;
    }

    if (currentSection === sectionName) {
      const m = line.match(/^(\s*version\s*=\s*")([^"]+)("(?:\s*#.*)?)$/);
      if (m) {
        lines[i] = `${m[1]}${newVersion}${m[3]}`;
        replaced = true;
        break;
      }
    }
  }

  if (!replaced) {
    throw new Error(`未在 ${fileLabel} 的 [${sectionName}] 区块中找到可替换的 version 字段`);
  }

  return lines.join(eol);
}

/**
 * 从根 `Cargo.toml` 的 `[workspace].members` 读取全部本地 workspace 成员的包名集合。
 */
function readWorkspaceMemberNames(repoRoot) {
  const rootCargoPath = path.join(repoRoot, "Cargo.toml");
  const content = fs.readFileSync(rootCargoPath, "utf8");
  const lines = content.split(/\r?\n/);

  let inWorkspace = false;
  let collectingMembers = false;
  const memberRelPaths = [];

  for (const line of lines) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;

    const header = trimmed.match(/^\[([^\]]+)\]\s*(?:#.*)?$/);
    if (header) {
      inWorkspace = header[1].trim() === "workspace";
      collectingMembers = false;
      continue;
    }
    if (!inWorkspace) continue;

    if (!collectingMembers && /^members\s*=\s*\[/.test(trimmed)) {
      collectingMembers = true;
    }
    if (collectingMembers) {
      // 剥离行尾注释后再提取双引号路径
      const noComment = trimmed.replace(/#.*$/, "");
      for (const match of noComment.matchAll(/"([^"]+)"/g)) {
        memberRelPaths.push(match[1]);
      }
      if (noComment.includes("]")) {
        collectingMembers = false;
      }
    }
  }

  if (memberRelPaths.length === 0) {
    throw new Error("无法从根 Cargo.toml 的 [workspace].members 解析成员列表");
  }

  const names = new Set();
  for (const rel of memberRelPaths) {
    const memberCargoPath = path.join(repoRoot, rel, "Cargo.toml");
    if (!fs.existsSync(memberCargoPath)) {
      throw new Error(`workspace 成员缺少 Cargo.toml: ${toPosixRel(path.join(rel, "Cargo.toml"))}`);
    }
    const memberContent = fs.readFileSync(memberCargoPath, "utf8");
    const pkgName = readTomlSectionField(
      memberContent,
      "package",
      "name",
      toPosixRel(path.join(rel, "Cargo.toml")),
    );
    names.add(pkgName);
  }
  return names;
}

/**
 * 扫描并可选同步 `Cargo.lock` 中属于本地 workspace 成员（无 `source =` 字段）的 `[[package]]` 版本号。
 */
function processCargoLock(lockContent, memberNames, newVersion = null) {
  const eol = detectEol(lockContent);
  const lines = lockContent.split(/\r?\n/);

  // 定位所有 `[[package]]` 块边界，确保只改动命中本地成员且无 source 字段的段落
  const blockStarts = [];
  for (let i = 0; i < lines.length; i += 1) {
    if (lines[i].trim() === "[[package]]") {
      blockStarts.push(i);
    }
  }

  const matched = [];
  for (let b = 0; b < blockStarts.length; b += 1) {
    const start = blockStarts[b];
    const end = b + 1 < blockStarts.length ? blockStarts[b + 1] : lines.length;

    let pkgName = null;
    let versionIdx = -1;
    let pkgVersion = null;
    let hasSource = false;

    for (let i = start + 1; i < end; i += 1) {
      const trimmed = lines[i].trim();
      if (!trimmed || trimmed.startsWith("#")) continue;

      if (trimmed.startsWith("source =") || trimmed.startsWith("source=")) {
        hasSource = true;
      }
      if (pkgName === null) {
        const nm = trimmed.match(/^name\s*=\s*"([^"]+)"$/);
        if (nm) pkgName = nm[1];
      }
      if (versionIdx === -1) {
        const vm = lines[i].match(/^(\s*version\s*=\s*")([^"]+)("\s*)$/);
        if (vm) {
          versionIdx = i;
          pkgVersion = vm[2];
        }
      }
    }

    if (pkgName && !hasSource && memberNames.has(pkgName)) {
      if (versionIdx === -1 || pkgVersion === null) {
        throw new Error(`Cargo.lock 中的本地包 "${pkgName}" 缺少 version 字段`);
      }
      matched.push({ name: pkgName, version: pkgVersion });
      if (newVersion !== null) {
        const vm = lines[versionIdx].match(/^(\s*version\s*=\s*")([^"]+)("\s*)$/);
        lines[versionIdx] = `${vm[1]}${newVersion}${vm[3]}`;
      }
    }
  }

  if (matched.length === 0) {
    throw new Error("未在 Cargo.lock 中匹配到任何本地 workspace 成员包");
  }

  return {
    entries: matched,
    updatedContent: lines.join(eol),
  };
}

/**
 * 读取 JSON 清单顶层 `version` 字段。
 */
function readJsonVersion(content, fileLabel) {
  let parsed;
  try {
    parsed = JSON.parse(content);
  } catch (err) {
    throw new Error(`解析 JSON 失败 (${fileLabel}): ${err.message}`);
  }
  if (typeof parsed?.version !== "string") {
    throw new Error(`${fileLabel} 缺少字符串类型的顶层 version 字段`);
  }
  return parsed.version;
}

/**
 * 精准更新 JSON 清单顶层 `version` 字段，最小化文本差异并校验结果 JSON 合法性。
 */
function replaceJsonVersion(content, newVersion, fileLabel) {
  // 先校验原 JSON 合法
  readJsonVersion(content, fileLabel);
  const eol = detectEol(content);
  const lines = content.split(/\r?\n/);

  // 优先原地替换顶层 2 空格缩进的 `"version": "..."` 行，保留原文件全部排版与字段顺序
  let replaced = false;
  for (let i = 0; i < lines.length; i += 1) {
    const m = lines[i].match(/^(\s{2}"version"\s*:\s*")([^"]+)(".*)$/);
    if (m) {
      lines[i] = `${m[1]}${newVersion}${m[3]}`;
      replaced = true;
      break;
    }
  }

  const nextContent = replaced
    ? lines.join(eol)
    : `${JSON.stringify({ ...JSON.parse(content), version: newVersion }, null, 2)}${eol}`;

  // 二次校验写后 JSON 合法且顶层 version 与目标一致
  const verify = JSON.parse(nextContent);
  if (verify.version !== newVersion) {
    const fallbackObj = JSON.parse(content);
    fallbackObj.version = newVersion;
    return `${JSON.stringify(fallbackObj, null, 2)}${eol}`;
  }
  return nextContent;
}

/**
 * 发现全部受控版本号清单文件（核心固定清单 + 动态扫描 `plugins/*\/zpf.toml`）。
 */
export function discoverManagedFiles(repoRoot) {
  const files = FIXED_MANAGED_FILES.map((item) => ({
    ...item,
    absPath: path.join(repoRoot, item.relPath),
  }));

  const pluginsDir = path.join(repoRoot, "plugins");
  if (fs.existsSync(pluginsDir)) {
    const entries = fs.readdirSync(pluginsDir, { withFileTypes: true });
    const pluginFiles = [];
    for (const ent of entries) {
      if (!ent.isDirectory()) continue;
      const zpfAbs = path.join(pluginsDir, ent.name, "zpf.toml");
      if (!fs.existsSync(zpfAbs)) continue;
      pluginFiles.push({
        relPath: toPosixRel(path.join("plugins", ent.name, "zpf.toml")),
        absPath: zpfAbs,
        kind: "toml-section",
        section: "plugin",
      });
    }
    pluginFiles.sort((a, b) => a.relPath.localeCompare(b.relPath));
    files.push(...pluginFiles);
  }

  const lockAbs = path.join(repoRoot, "Cargo.lock");
  if (fs.existsSync(lockAbs)) {
    files.push({
      relPath: "Cargo.lock",
      absPath: lockAbs,
      kind: "cargo-lock",
    });
  }

  return files;
}

/**
 * 读取全部受控文件的当前版本号，返回真相源版本与逐项明细。
 */
export function readManagedVersions(repoRoot) {
  const managed = discoverManagedFiles(repoRoot);
  const entries = [];
  let cargoLockEntries = [];
  let sourceVersion = null;

  for (const file of managed) {
    if (!fs.existsSync(file.absPath)) {
      throw new Error(`缺少受控版本文件: ${file.relPath}`);
    }
    const content = fs.readFileSync(file.absPath, "utf8");

    if (file.kind === "toml-section") {
      const version = readTomlSectionField(content, file.section, "version", file.relPath);
      entries.push({ relPath: file.relPath, version, isSourceOfTruth: Boolean(file.isSourceOfTruth) });
      if (file.isSourceOfTruth) {
        sourceVersion = version;
      }
    } else if (file.kind === "json") {
      const version = readJsonVersion(content, file.relPath);
      entries.push({ relPath: file.relPath, version, isSourceOfTruth: false });
    } else if (file.kind === "cargo-lock") {
      const memberNames = readWorkspaceMemberNames(repoRoot);
      const { entries: lockPkgs } = processCargoLock(content, memberNames, null);
      cargoLockEntries = lockPkgs;
    }
  }

  if (!sourceVersion) {
    throw new Error("无法从根 Cargo.toml 确定单一真相源版本号");
  }

  return { sourceVersion, entries, cargoLockEntries };
}

/**
 * 将所有受控清单文件与 `Cargo.lock` 本地 workspace 包同步更新到 `targetVersion`。
 */
export function syncVersionFiles(repoRoot, targetVersion, opts = {}) {
  const { dryRun = false } = opts;
  parseSemver(targetVersion);

  const managed = discoverManagedFiles(repoRoot);
  const memberNames = managed.some((f) => f.kind === "cargo-lock")
    ? readWorkspaceMemberNames(repoRoot)
    : null;

  const pendingWrites = [];
  const changedFiles = [];

  for (const file of managed) {
    if (!fs.existsSync(file.absPath)) {
      throw new Error(`缺少受控版本文件: ${file.relPath}`);
    }
    const original = fs.readFileSync(file.absPath, "utf8");
    let updated = original;

    if (file.kind === "toml-section") {
      updated = replaceTomlSectionVersion(original, file.section, targetVersion, file.relPath);
    } else if (file.kind === "json") {
      updated = replaceJsonVersion(original, targetVersion, file.relPath);
    } else if (file.kind === "cargo-lock") {
      updated = processCargoLock(original, memberNames, targetVersion).updatedContent;
    }

    if (updated !== original) {
      changedFiles.push(file.relPath);
      pendingWrites.push({ absPath: file.absPath, content: updated });
    }
  }

  if (!dryRun) {
    for (const item of pendingWrites) {
      fs.writeFileSync(item.absPath, item.content, "utf8");
    }
  }

  return { changedFiles, targetVersion };
}

/**
 * 校验全仓所有受控文件版本是否一致；可选校验期望 Tag 与 CHANGELOG 存在性。
 */
export function checkConsistency(repoRoot, opts = {}) {
  const { expectedTag = null } = opts;
  const errors = [];

  const { sourceVersion, entries, cargoLockEntries } = readManagedVersions(repoRoot);

  try {
    parseSemver(sourceVersion);
  } catch (err) {
    errors.push(`真相源 Cargo.toml 版本号不合法: ${err.message}`);
  }

  for (const entry of entries) {
    if (entry.version !== sourceVersion) {
      errors.push(`${entry.relPath} 版本不一致: 期望 ${sourceVersion}，实际 ${entry.version}`);
    }
  }

  for (const pkg of cargoLockEntries) {
    if (pkg.version !== sourceVersion) {
      errors.push(`Cargo.lock 本地包 "${pkg.name}" 版本不一致: 期望 ${sourceVersion}，实际 ${pkg.version}`);
    }
  }

  if (expectedTag) {
    const trimmedTag = expectedTag.trim();
    if (!trimmedTag.startsWith("v")) {
      errors.push(`Tag "${trimmedTag}" 必须以 "v" 开头（期望 v${sourceVersion}）`);
    } else {
      const tagVersion = trimmedTag.slice(1);
      if (tagVersion !== sourceVersion) {
        errors.push(`Tag 版本与仓库清单不一致: Tag 为 ${trimmedTag}，清单真相源为 ${sourceVersion}`);
      }
    }
  }

  return {
    ok: errors.length === 0,
    version: sourceVersion,
    errors,
    checkedCount: entries.length + (cargoLockEntries.length > 0 ? 1 : 0),
  };
}

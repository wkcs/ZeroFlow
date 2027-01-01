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
 *
 * 常用命令：
 *   node scripts/version.mjs status [--json]
 *   node scripts/version.mjs check [--tag vX.Y.Z] [--strict-changelog]
 *   node scripts/version.mjs bump <patch|minor|major|X.Y.Z> [--dry-run]
 *   node scripts/version.mjs notes <X.Y.Z>
 *   node scripts/version.mjs release (--bump <patch|minor|major> | --version <X.Y.Z>) \
 *       (--notes-stdin | --notes-file <path> | --from-unreleased) \
 *       [--init-baseline] [--allow-major-from-zero] [--date YYYY-MM-DD] [--dry-run]
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const SEMVER_RE =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;

const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

const DEFAULT_REPO_URL = "https://github.com/wkcs/ZeroFlow";

const ALLOWED_CHANGELOG_SECTIONS = new Set([
  "破坏性变更",
  "新增",
  "变更",
  "修复",
  "优化",
  "移除",
  "安全",
]);

const CHANGELOG_HEADER = `# 变更日志

本文件记录 ZeroFlow 的全部重要版本变更，格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本 2.0.0](https://semver.org/lang/zh-CN/)。

## [Unreleased]
`;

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
 * 转义正则表达式特殊字符。
 */
function escapeRegex(str) {
  return str.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * 获取本地时区当天日期字符串 `YYYY-MM-DD`。
 */
function todayLocalDate() {
  const now = new Date();
  const y = String(now.getFullYear());
  const m = String(now.getMonth() + 1).padStart(2, "0");
  const d = String(now.getDate()).padStart(2, "0");
  return `${y}-${m}-${d}`;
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
 * 校验中文变更点正文格式：必须包含合法的 `### <分类>` 标题与至少一条 `- ` 列表项，且不得嵌套 `## [` 版本头。
 */
export function validateReleaseNotes(rawNotes) {
  if (typeof rawNotes !== "string") {
    throw new Error("变更说明必须为字符串");
  }
  const normalized = rawNotes.replace(/\r\n/g, "\n").trim();
  if (!normalized) {
    throw new Error("变更说明不能为空，请提供至少一条中文变更点");
  }

  const lines = normalized.split("\n");
  let currentHeading = null;
  let headingCount = 0;
  let itemCount = 0;
  let currentHeadingItems = 0;

  for (const line of lines) {
    const trimmed = line.trim();
    if (!trimmed) continue;

    if (/^##\s+\[/.test(trimmed)) {
      throw new Error("变更说明中不应包含 `## [版本号]` 标题，版本标题由脚本自动生成");
    }

    const headingMatch = trimmed.match(/^###\s+(.+)$/);
    if (headingMatch) {
      if (currentHeading !== null && currentHeadingItems === 0) {
        throw new Error(`变更分类 "### ${currentHeading}" 下缺少条目（至少需要一条以 "- " 开头的说明）`);
      }
      const title = headingMatch[1].trim();
      if (!ALLOWED_CHANGELOG_SECTIONS.has(title)) {
        const allowed = [...ALLOWED_CHANGELOG_SECTIONS].join(" / ");
        throw new Error(`不支持的变更分类 "### ${title}"，请使用标准中文分类: ${allowed}`);
      }
      currentHeading = title;
      currentHeadingItems = 0;
      headingCount += 1;
      continue;
    }

    if (/^-\s+\S/.test(trimmed)) {
      if (currentHeading === null) {
        throw new Error('变更条目之前必须先声明标准分类标题（例如 "### 新增" 或 "### 修复"）');
      }
      itemCount += 1;
      currentHeadingItems += 1;
    }
  }

  if (currentHeading !== null && currentHeadingItems === 0) {
    throw new Error(`变更分类 "### ${currentHeading}" 下缺少条目（至少需要一条以 "- " 开头的说明）`);
  }
  if (headingCount === 0 || itemCount === 0) {
    throw new Error('变更说明格式无效：必须至少包含一个标准分类（如 "### 修复"）和一条 "- " 列表项');
  }

  return normalized;
}

/**
 * 剥离 `CHANGELOG.md` 末尾的 Markdown 引用链接定义块，返回纯正文内容。
 */
function stripTrailingRefLinks(markdown) {
  const lines = markdown.replace(/\r\n/g, "\n").split("\n");
  let end = lines.length;
  while (end > 0 && lines[end - 1].trim() === "") {
    end -= 1;
  }
  while (end > 0 && /^\[[^\]]+\]:\s+https?:\/\/\S+\s*$/.test(lines[end - 1].trim())) {
    end -= 1;
  }
  while (end > 0 && lines[end - 1].trim() === "") {
    end -= 1;
  }
  return lines.slice(0, end).join("\n");
}

/**
 * 根据 `CHANGELOG.md` 正文中所有 `## [X.Y.Z]` 标题重新生成底部 Compare / Release 链接。
 */
function buildChangelogRefLinks(bodyWithoutLinks, repoUrl) {
  const versions = [];
  for (const line of bodyWithoutLinks.split("\n")) {
    const m = line.match(/^## \[([^\]]+)\](?:\s+-\s+\S+)?\s*$/);
    if (m && m[1] !== "Unreleased") {
      versions.push(m[1]);
    }
  }

  if (versions.length === 0) {
    return "";
  }

  const linkLines = [`[Unreleased]: ${repoUrl}/compare/v${versions[0]}...HEAD`];
  for (let i = 0; i < versions.length; i += 1) {
    const cur = versions[i];
    const prev = versions[i + 1];
    if (prev) {
      linkLines.push(`[${cur}]: ${repoUrl}/compare/v${prev}...v${cur}`);
    } else {
      linkLines.push(`[${cur}]: ${repoUrl}/releases/tag/v${cur}`);
    }
  }
  return linkLines.join("\n");
}

/**
 * 从 `CHANGELOG.md` 精确提取指定版本章节的正文内容（去除版本标题与底部链接）。
 */
export function extractReleaseNotes(changelogContent, version) {
  parseSemver(version);
  const lines = changelogContent.replace(/\r\n/g, "\n").split("\n");
  const headerRe = new RegExp(`^## \\[${escapeRegex(version)}\\](?:\\s+-\\s+\\S+)?\\s*$`);

  let startIdx = -1;
  for (let i = 0; i < lines.length; i += 1) {
    if (headerRe.test(lines[i])) {
      startIdx = i + 1;
      break;
    }
  }
  if (startIdx === -1) {
    throw new Error(`CHANGELOG.md 中未找到版本 [${version}] 的章节`);
  }

  const collected = [];
  for (let i = startIdx; i < lines.length; i += 1) {
    const line = lines[i];
    if (/^## \[/.test(line) || /^\[[^\]]+\]:\s+https?:\/\/\S+\s*$/.test(line.trim())) {
      break;
    }
    collected.push(line);
  }

  const body = collected.join("\n").trim();
  if (!body) {
    throw new Error(`CHANGELOG.md 中版本 [${version}] 的变更内容为空`);
  }
  return body;
}

/**
 * 更新（或初始化）仓库根目录 `CHANGELOG.md`，插入新版本段落并维护底部对比链接。
 */
export function updateChangelog(repoRoot, opts) {
  const {
    version,
    date = todayLocalDate(),
    notes = null,
    fromUnreleased = false,
    repoUrl = DEFAULT_REPO_URL,
    dryRun = false,
  } = opts;

  parseSemver(version);
  if (!DATE_RE.test(date)) {
    throw new Error(`发布日期格式无效: "${date}"（期望 YYYY-MM-DD）`);
  }

  const changelogPath = path.join(repoRoot, "CHANGELOG.md");
  const existed = fs.existsSync(changelogPath);
  const originalRaw = existed ? fs.readFileSync(changelogPath, "utf8") : CHANGELOG_HEADER;
  const eol = existed ? detectEol(originalRaw) : "\n";

  const bodyNoLinks = stripTrailingRefLinks(originalRaw);
  const dupRe = new RegExp(`^## \\[${escapeRegex(version)}\\](?:\\s+-\\s+\\S+)?\\s*$`, "m");
  if (dupRe.test(bodyNoLinks)) {
    throw new Error(`CHANGELOG.md 已存在版本 [${version}]，拒绝重复写入`);
  }

  const lines = bodyNoLinks.split("\n");
  const unreleasedIdx = lines.findIndex((line) => /^## \[Unreleased\]\s*$/.test(line));
  if (unreleasedIdx === -1) {
    throw new Error("CHANGELOG.md 缺少 `## [Unreleased]` 区块标题");
  }

  // 查找 `[Unreleased]` 之后的第一个版本节位置
  let nextSectionIdx = lines.length;
  for (let i = unreleasedIdx + 1; i < lines.length; i += 1) {
    if (/^## \[/.test(lines[i])) {
      nextSectionIdx = i;
      break;
    }
  }

  const unreleasedContent = lines.slice(unreleasedIdx + 1, nextSectionIdx).join("\n").trim();

  let normalizedNotes;
  let nextUnreleasedLines;
  if (fromUnreleased) {
    if (!unreleasedContent) {
      throw new Error("CHANGELOG.md 的 [Unreleased] 区块为空，无法使用 --from-unreleased 发布");
    }
    normalizedNotes = validateReleaseNotes(unreleasedContent);
    nextUnreleasedLines = [];
  } else {
    normalizedNotes = validateReleaseNotes(notes ?? "");
    nextUnreleasedLines = unreleasedContent ? ["", ...unreleasedContent.split("\n")] : [];
  }

  const prefixLines = lines.slice(0, unreleasedIdx + 1);
  const suffixLines = lines.slice(nextSectionIdx);
  const newVersionBlock = [`## [${version}] - ${date}`, "", ...normalizedNotes.split("\n")];

  const mergedParts = [
    prefixLines.join("\n"),
    ...(nextUnreleasedLines.length > 0 ? [nextUnreleasedLines.join("\n").replace(/^\n+/, "")] : []),
    newVersionBlock.join("\n"),
    ...(suffixLines.length > 0 ? [suffixLines.join("\n").trimStart()] : []),
  ];

  const mergedBody = mergedParts.join("\n\n").trimEnd();
  const refLinks = buildChangelogRefLinks(mergedBody, repoUrl);
  const finalUnix = refLinks ? `${mergedBody}\n\n${refLinks}\n` : `${mergedBody}\n`;
  const finalContent = eol === "\r\n" ? finalUnix.replace(/\n/g, "\r\n") : finalUnix;

  if (!dryRun) {
    fs.writeFileSync(changelogPath, finalContent, "utf8");
  }

  return { content: finalContent, normalizedNotes, existed };
}

/**
 * 校验全仓所有受控文件版本是否一致；可选校验期望 Tag 与 CHANGELOG 存在性。
 */
export function checkConsistency(repoRoot, opts = {}) {
  const { expectedTag = null, strictChangelog = false } = opts;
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

  if (strictChangelog) {
    const changelogPath = path.join(repoRoot, "CHANGELOG.md");
    if (!fs.existsSync(changelogPath)) {
      errors.push("缺少根目录 CHANGELOG.md 文件");
    } else {
      try {
        const content = fs.readFileSync(changelogPath, "utf8");
        extractReleaseNotes(content, sourceVersion);
      } catch (err) {
        errors.push(err.message);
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

/**
 * 执行本地 git 子命令（不经过 shell，避免参数转义与注入风险）。
 */
function runGit(repoRoot, args, opts = {}) {
  const { input = undefined, allowFail = false } = opts;
  try {
    return execFileSync("git", args, {
      cwd: repoRoot,
      encoding: "utf8",
      input,
      stdio: [input !== undefined ? "pipe" : "ignore", "pipe", "pipe"],
    });
  } catch (err) {
    if (allowFail) return null;
    const stderr = (err.stderr || "").toString().trim();
    throw new Error(`git ${args.join(" ")} 执行失败: ${stderr || err.message}`);
  }
}

/**
 * 按 SemVer 语义倒序列出仓库中全部合法的 `v*` 版本 Tag，返回最新 Tag（无则返回 null）。
 */
function findLatestVersionTag(repoRoot) {
  const raw = runGit(repoRoot, ["tag", "--list", "v*"], { allowFail: true });
  if (!raw) return null;

  const valid = [];
  for (const line of raw.split(/\r?\n/)) {
    const tag = line.trim();
    if (!tag.startsWith("v")) continue;
    const ver = tag.slice(1);
    try {
      parseSemver(ver);
      valid.push({ tag, ver });
    } catch {
      // 忽略不符合 SemVer 2.0.0 的非版本 Tag
    }
  }
  if (valid.length === 0) return null;

  valid.sort((a, b) => compareSemver(b.ver, a.ver));
  return valid[0].tag;
}

/**
 * 检查本地是否存在同名 Tag。
 */
function gitTagExists(repoRoot, tagName) {
  const res = runGit(repoRoot, ["rev-parse", "--verify", "--quiet", `refs/tags/${tagName}`], {
    allowFail: true,
  });
  return Boolean(res && res.trim());
}

/**
 * 查询当前仓库版本状态、最新 Tag、未发布提交列表与工作区洁净度。
 */
export function getStatus(repoRoot) {
  const consistency = checkConsistency(repoRoot);
  const { entries, cargoLockEntries } = readManagedVersions(repoRoot);

  const isGitRepo = runGit(repoRoot, ["rev-parse", "--is-inside-work-tree"], { allowFail: true });
  let branch = null;
  let clean = null;
  let latestTag = null;
  let commitsSinceTag = [];

  if (isGitRepo && isGitRepo.trim() === "true") {
    const branchOut = runGit(repoRoot, ["symbolic-ref", "--short", "HEAD"], { allowFail: true });
    branch = branchOut ? branchOut.trim() : null;
    const porcelain = runGit(repoRoot, ["status", "--porcelain"]);
    clean = porcelain.trim() === "";
    latestTag = findLatestVersionTag(repoRoot);

    const logRange = latestTag ? `${latestTag}..HEAD` : "HEAD";
    const logOut = runGit(repoRoot, ["log", logRange, "--pretty=%h %s", "-n", "30"], {
      allowFail: true,
    });
    if (logOut) {
      commitsSinceTag = logOut
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean);
    }
  }

  return {
    version: consistency.version,
    latestTag,
    commitsSinceTag,
    clean,
    branch,
    consistency,
    managedCount: entries.length + (cargoLockEntries.length > 0 ? 1 : 0),
    cargoLockPackageCount: cargoLockEntries.length,
  };
}

/**
 * 一站式发版流水线：前置校验 -> 同步全部受控文件 -> 写入 CHANGELOG -> 一致性复核 -> 提交 -> 打本地 Annotated Tag。
 * 严格遵守项目约定：绝不自动执行 `git push`。
 */
export function runRelease(repoRoot, opts) {
  const {
    bump = null,
    version: explicitVersion = null,
    notes = null,
    fromUnreleased = false,
    initBaseline = false,
    allowMajorFromZero = false,
    date = todayLocalDate(),
    repoUrl = DEFAULT_REPO_URL,
    dryRun = false,
  } = opts;

  if (Boolean(bump) === Boolean(explicitVersion)) {
    throw new Error("必须且仅能指定 `--bump <patch|minor|major>` 或 `--version <X.Y.Z>` 之一");
  }
  if (!fromUnreleased && (notes === null || notes === undefined)) {
    throw new Error("必须提供变更说明来源：`--notes-stdin`、`--notes-file <path>` 或 `--from-unreleased`");
  }
  if (!DATE_RE.test(date)) {
    throw new Error(`发布日期格式无效: "${date}"（期望 YYYY-MM-DD）`);
  }

  // 1. 校验 Git 环境、分支与工作区洁净度
  const inGit = runGit(repoRoot, ["rev-parse", "--is-inside-work-tree"], { allowFail: true });
  if (!inGit || inGit.trim() !== "true") {
    throw new Error("当前目录不是 Git 仓库，无法执行 release");
  }
  const branchRaw = runGit(repoRoot, ["symbolic-ref", "--short", "HEAD"], { allowFail: true });
  if (!branchRaw || !branchRaw.trim()) {
    throw new Error("当前处于 detached HEAD 状态，请先切换到具体分支后再发版");
  }
  const branch = branchRaw.trim();

  const porcelain = runGit(repoRoot, ["status", "--porcelain"]);
  if (porcelain.trim() !== "") {
    throw new Error(
      `工作区不干净，请先将业务改动独立提交或清理未跟踪文件后再发版:\n${porcelain.trimEnd()}`,
    );
  }

  // 2. 校验当前全仓清单一致性
  const preCheck = checkConsistency(repoRoot);
  if (!preCheck.ok) {
    throw new Error(`发版前全仓版本一致性校验失败:\n- ${preCheck.errors.join("\n- ")}`);
  }
  const currentVersion = preCheck.version;
  const currentParsed = parseSemver(currentVersion);

  // 3. 解析目标版本号并执行 0.x -> 1.0.0 防护与单调递增校验
  let targetVersion;
  if (bump) {
    if (bump === "major" && currentParsed.major === 0 && !allowMajorFromZero) {
      throw new Error(
        `当前处于 0.x 阶段 (${currentVersion})，禁止直接通过 --bump major 升至 1.0.0；如已获用户明确确认，请附加 --allow-major-from-zero 或显式传入 --version 1.0.0`,
      );
    }
    targetVersion = bumpSemver(currentVersion, bump);
  } else {
    targetVersion = explicitVersion.trim().replace(/^v/, "");
    parseSemver(targetVersion);
  }

  const latestTag = findLatestVersionTag(repoRoot);
  const cmp = compareSemver(targetVersion, currentVersion);
  if (initBaseline) {
    if (latestTag) {
      throw new Error(`仓库已存在版本 Tag (${latestTag})，禁止重复使用 --init-baseline`);
    }
    if (cmp < 0) {
      throw new Error(`基线目标版本 (${targetVersion}) 不能低于当前清单版本 (${currentVersion})`);
    }
  } else if (cmp <= 0) {
    throw new Error(
      `目标版本 (${targetVersion}) 必须严格大于当前版本 (${currentVersion})；如为首次基线初始化请传入 --init-baseline`,
    );
  }

  const tagName = `v${targetVersion}`;
  if (gitTagExists(repoRoot, tagName)) {
    throw new Error(`本地 Git Tag "${tagName}" 已存在，禁止覆盖已有版本 Tag`);
  }

  // 4. 提前模拟校验 CHANGELOG 更新（不落盘），避免中途失败留下半成品
  const changelogPreview = updateChangelog(repoRoot, {
    version: targetVersion,
    date,
    notes,
    fromUnreleased,
    repoUrl,
    dryRun: true,
  });

  const syncPreview = syncVersionFiles(repoRoot, targetVersion, { dryRun: true });
  const plannedFiles = [...new Set([...syncPreview.changedFiles, "CHANGELOG.md"])];

  if (dryRun) {
    return {
      version: targetVersion,
      tag: tagName,
      commitHash: null,
      branch,
      changedFiles: plannedFiles,
      notes: changelogPreview.normalizedNotes,
      dryRun: true,
    };
  }

  // 5. 正式同步所有受控清单与写入 CHANGELOG.md，随后执行强一致性复核
  try {
    syncVersionFiles(repoRoot, targetVersion, { dryRun: false });
    updateChangelog(repoRoot, {
      version: targetVersion,
      date,
      notes,
      fromUnreleased,
      repoUrl,
      dryRun: false,
    });

    const postCheck = checkConsistency(repoRoot, {
      expectedTag: tagName,
      strictChangelog: true,
    });
    if (!postCheck.ok) {
      throw new Error(`写后一致性复核失败:\n- ${postCheck.errors.join("\n- ")}`);
    }
  } catch (err) {
    throw new Error(`${err.message}\n提示：可使用 \`git checkout -- .\`（及清理新建的 CHANGELOG.md）恢复工作区。`);
  }

  // 6. 创建独立发布提交与本地 Annotated Tag（绝不自动 push）
  runGit(repoRoot, ["add", "--", ...plannedFiles]);
  runGit(repoRoot, ["commit", "-m", `chore(release): ${tagName}`]);
  const commitHash = runGit(repoRoot, ["rev-parse", "--short", "HEAD"]).trim();

  // 使用 `--cleanup=verbatim` 防止 git 把变更日志中的 `### 分类` Markdown 标题当成注释行裁剪
  const tagMessage = `ZeroFlow ${tagName}\n\n${changelogPreview.normalizedNotes}\n`;
  runGit(repoRoot, ["tag", "-a", "--cleanup=verbatim", tagName, "-F", "-"], { input: tagMessage });

  return {
    version: targetVersion,
    tag: tagName,
    commitHash,
    branch,
    changedFiles: plannedFiles,
    notes: changelogPreview.normalizedNotes,
    dryRun: false,
  };
}

/**
 * 从当前工作目录向上定位 ZeroFlow 仓库根目录（兼容临时仿真目录与子目录调用）。
 */
function resolveRepoRoot(startDir = process.cwd()) {
  let cur = path.resolve(startDir);
  while (true) {
    const cargoPath = path.join(cur, "Cargo.toml");
    if (fs.existsSync(cargoPath)) {
      const content = fs.readFileSync(cargoPath, "utf8");
      if (/^\[workspace\]/m.test(content)) {
        return cur;
      }
    }
    const parent = path.dirname(cur);
    if (parent === cur) break;
    cur = parent;
  }
  return path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
}

function printHelp() {
  console.log(`ZeroFlow 全仓版本号管理与发版工具

用法:
  node scripts/version.mjs <子命令> [选项]

子命令:
  status [--json]
      查看真相源版本号、全仓受控文件状态、最新 Tag 与待发布提交

  check [--tag vX.Y.Z] [--strict-changelog]
      校验全仓受控清单与 Cargo.lock 版本一致；可选核对 Tag 与 CHANGELOG 章节

  bump <patch|minor|major|X.Y.Z> [--dry-run]
      仅同步修改全部受控版本号清单文件（不修改 CHANGELOG、不提交、不打 Tag）

  notes <X.Y.Z>
      从 CHANGELOG.md 提取指定版本的中文变更正文（供 Tag 与 GitHub Release 使用）

  release (--bump <patch|minor|major> | --version <X.Y.Z>)
          (--notes-stdin | --notes-file <path> | --from-unreleased)
          [--init-baseline] [--allow-major-from-zero] [--date YYYY-MM-DD] [--dry-run]
      一站式执行预检、全仓同步、更新 CHANGELOG.md、自检、生成 chore(release) 提交并打本地 Annotated Tag
      （绝不自动执行 git push）
`);
}

function runCli(argv) {
  const [cmd, ...rest] = argv;
  if (!cmd || cmd === "-h" || cmd === "--help") {
    printHelp();
    return;
  }

  const repoRoot = resolveRepoRoot();

  if (cmd === "status") {
    const asJson = rest.includes("--json");
    const status = getStatus(repoRoot);
    if (asJson) {
      console.log(JSON.stringify(status, null, 2));
      return;
    }
    console.log(`真相源版本:   ${status.version}`);
    console.log(`当前分支:     ${status.branch ?? "(非分支 / detached HEAD)"}`);
    console.log(`工作区洁净:   ${status.clean === null ? "未知" : status.clean ? "是" : "否"}`);
    console.log(`受控文件数:   ${status.managedCount}（含 Cargo.lock 内 ${status.cargoLockPackageCount} 个本地包）`);
    console.log(`一致性状态:   ${status.consistency.ok ? "一致" : `存在 ${status.consistency.errors.length} 处漂移`}`);
    if (!status.consistency.ok) {
      for (const err of status.consistency.errors) {
        console.log(`  - ${err}`);
      }
    }
    console.log(`最新 Tag:     ${status.latestTag ?? "(尚无版本 Tag)"}`);
    if (status.commitsSinceTag.length > 0) {
      console.log(`待发布提交 (${status.commitsSinceTag.length}):`);
      for (const line of status.commitsSinceTag) {
        console.log(`  - ${line}`);
      }
    } else {
      console.log("待发布提交:   0");
    }
    return;
  }

  if (cmd === "check") {
    let expectedTag = null;
    let strictChangelog = false;
    for (let i = 0; i < rest.length; i += 1) {
      const arg = rest[i];
      if (arg === "--tag") {
        if (i + 1 >= rest.length) throw new Error("参数 --tag 缺少取值");
        expectedTag = rest[++i];
      } else if (arg === "--strict-changelog") {
        strictChangelog = true;
      } else {
        throw new Error(`check 不支持参数: ${arg}`);
      }
    }
    const res = checkConsistency(repoRoot, { expectedTag, strictChangelog });
    if (!res.ok) {
      console.error(`[版本校验失败] 发现 ${res.errors.length} 处不一致:`);
      for (const err of res.errors) {
        console.error(`  - ${err}`);
      }
      process.exit(1);
    }
    const extra = [
      expectedTag ? `Tag=${expectedTag}` : null,
      strictChangelog ? "CHANGELOG=已验证" : null,
    ]
      .filter(Boolean)
      .join(", ");
    console.log(
      `[版本校验通过] 全仓 ${res.checkedCount} 个受控文件版本一致: ${res.version}${extra ? ` (${extra})` : ""}`,
    );
    return;
  }

  if (cmd === "bump") {
    let targetArg = null;
    let dryRun = false;
    for (const arg of rest) {
      if (arg === "--dry-run") {
        dryRun = true;
      } else if (!arg.startsWith("-") && targetArg === null) {
        targetArg = arg;
      } else {
        throw new Error(`bump 不支持参数: ${arg}`);
      }
    }
    if (!targetArg) {
      throw new Error("用法: node scripts/version.mjs bump <patch|minor|major|X.Y.Z> [--dry-run]");
    }
    const { sourceVersion } = readManagedVersions(repoRoot);
    const targetVersion = ["patch", "minor", "major"].includes(targetArg)
      ? bumpSemver(sourceVersion, targetArg)
      : targetArg.replace(/^v/, "");
    parseSemver(targetVersion);

    const res = syncVersionFiles(repoRoot, targetVersion, { dryRun });
    console.log(
      `${dryRun ? "[Dry-Run] " : ""}版本同步 ${sourceVersion} -> ${res.targetVersion}（变更 ${res.changedFiles.length} 个文件）:`,
    );
    for (const file of res.changedFiles) {
      console.log(`  - ${file}`);
    }
    return;
  }

  if (cmd === "notes") {
    const versionArg = rest[0];
    if (!versionArg) {
      throw new Error("用法: node scripts/version.mjs notes <X.Y.Z>");
    }
    const normalizedVersion = versionArg.trim().replace(/^v/, "");
    const changelogPath = path.join(repoRoot, "CHANGELOG.md");
    if (!fs.existsSync(changelogPath)) {
      throw new Error("仓库根目录缺少 CHANGELOG.md");
    }
    const content = fs.readFileSync(changelogPath, "utf8");
    const notes = extractReleaseNotes(content, normalizedVersion);
    process.stdout.write(`${notes}\n`);
    return;
  }

  if (cmd === "release") {
    const opts = {
      bump: null,
      version: null,
      notes: null,
      notesFile: null,
      notesStdin: false,
      fromUnreleased: false,
      initBaseline: false,
      allowMajorFromZero: false,
      date: todayLocalDate(),
      dryRun: false,
    };

    for (let i = 0; i < rest.length; i += 1) {
      const arg = rest[i];
      const next = () => {
        if (i + 1 >= rest.length) throw new Error(`参数 ${arg} 缺少取值`);
        i += 1;
        return rest[i];
      };
      switch (arg) {
        case "--bump":
          opts.bump = next();
          break;
        case "--version":
          opts.version = next();
          break;
        case "--notes-file":
          opts.notesFile = next();
          break;
        case "--notes-stdin":
          opts.notesStdin = true;
          break;
        case "--from-unreleased":
          opts.fromUnreleased = true;
          break;
        case "--init-baseline":
          opts.initBaseline = true;
          break;
        case "--allow-major-from-zero":
          opts.allowMajorFromZero = true;
          break;
        case "--date":
          opts.date = next();
          break;
        case "--dry-run":
          opts.dryRun = true;
          break;
        default:
          throw new Error(`release 不支持参数: ${arg}`);
      }
    }

    const noteSources = [opts.notesStdin, Boolean(opts.notesFile), opts.fromUnreleased].filter(Boolean).length;
    if (noteSources !== 1) {
      throw new Error("必须且仅能指定以下一种变更说明来源: --notes-stdin / --notes-file <path> / --from-unreleased");
    }

    if (opts.notesStdin) {
      opts.notes = fs.readFileSync(0, "utf8");
    } else if (opts.notesFile) {
      const resolvedNotes = path.resolve(process.cwd(), opts.notesFile);
      if (!fs.existsSync(resolvedNotes)) {
        throw new Error(`找不到变更说明文件: ${opts.notesFile}`);
      }
      opts.notes = fs.readFileSync(resolvedNotes, "utf8");
    }

    const res = runRelease(repoRoot, opts);
    if (res.dryRun) {
      console.log(`[Dry-Run] 计划发布 ZeroFlow ${res.tag}（分支: ${res.branch}）`);
      console.log(`计划提交文件 (${res.changedFiles.length}):`);
      for (const file of res.changedFiles) {
        console.log(`  - ${file}`);
      }
      console.log("\n计划写入 CHANGELOG.md 与 Tag 附注:\n");
      console.log(res.notes);
      return;
    }

    console.log(`[发布完成] ZeroFlow ${res.tag}（commit ${res.commitHash}，分支 ${res.branch}）`);
    console.log(`已同步并提交 ${res.changedFiles.length} 个文件，已创建本地 Annotated Tag: ${res.tag}`);
    console.log("\n下一步（需经确认后手动推送，本脚本绝不自动 push）:");
    console.log(`  git push origin ${res.branch} && git push origin ${res.tag}`);
    return;
  }

  throw new Error(`未知子命令: ${cmd}（使用 --help 查看用法）`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    runCli(process.argv.slice(2));
  } catch (err) {
    console.error(`[错误] ${err.message}`);
    process.exit(1);
  }
}

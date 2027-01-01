#!/usr/bin/env node
/**
 * ZeroFlow 仓库静态工程护栏脚本（零第三方依赖，跨平台 Node ESM）。
 *
 * 将 `AGENTS.md` 与 `docs/design/design-system.md` 中可机械核验的工程红线固化为自动化门禁，
 * 采用「零容忍新规 + 存量文件级棘轮（只降不升）」双轨策略：
 *   1. i18n-key-parity        中英字典键集合 100% 一致（零容忍）
 *   2. i18n-anti-slop         界面文案禁止感叹号与装饰性 Emoji（零容忍）
 *   3. docs-no-personal-paths 规范文档与技能禁止个人本机绝对路径（零容忍）
 *   4. css-design-tokens      非 tokens.css 禁 transition: all（零容忍），<11px 与 #hex 走棘轮
 *   5. ui-no-native-select    TSX 禁止使用原生 <select>（零容忍）
 *   6. rust-windows-no-window 非测试 Rust 源码新增裸 Command::new 拦截（历史项走棘轮）
 *   7. file-size-ratchet      源码文件 2,500 行上限与存量巨型文件棘轮（只降不升）
 *
 * 常用命令：
 *   node scripts/guardrails.mjs                    # 全仓检查
 *   node scripts/guardrails.mjs --changed          # 仅检查当前 git 改动/新增文件
 *   node scripts/guardrails.mjs --json             # 输出结构化 JSON 报告
 *   node scripts/guardrails.mjs --update-baseline  # 仅向下收紧已缩减的存量棘轮基线
 *   node scripts/guardrails.mjs --init-baseline    # 初始化或重建基线文件（仅维护期使用）
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

export const DEFAULT_FILE_LINE_LIMIT = 2500;

const DEFAULT_BASELINE_REL = "scripts/guardrails.baseline.json";

const IGNORED_DIRS = new Set([
  ".git",
  "node_modules",
  "target",
  "dist",
  "build",
  "release-artifacts",
  ".turbo",
]);

const PERSONAL_PATH_RE = /(?:\/Users\/|\/Volumes\/|[A-Za-z]:\\Users\\)/;
const ANTI_SLOP_EMOJI_RE = /[\u{1F300}-\u{1FAFF}\u2728\u26A0\u2705\u274C\u2757]/u;
const ANTI_SLOP_EXCLAMATION_RE = /[!！]/;

/** 将任意路径转为统一 POSIX `/` 风格的仓库相对路径，确保跨平台基线一致。 */
function toPosixRel(rootDir, absPath) {
  return path.relative(rootDir, absPath).split(path.sep).join("/");
}

/** 递归枚举指定相对根目录下的文件，返回排序后的 POSIX 相对路径数组。 */
function walkFiles(rootDir, relRoot, predicate) {
  const startDir = path.join(rootDir, relRoot);
  if (!fs.existsSync(startDir)) return [];
  const results = [];
  const stack = [startDir];

  while (stack.length > 0) {
    const current = stack.pop();
    const stat = fs.statSync(current);
    if (stat.isFile()) {
      const rel = toPosixRel(rootDir, current);
      if (!predicate || predicate(rel)) results.push(rel);
      continue;
    }
    if (!stat.isDirectory()) continue;
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      if (entry.isDirectory()) {
        if (IGNORED_DIRS.has(entry.name)) continue;
        stack.push(path.join(current, entry.name));
      } else if (entry.isFile()) {
        const full = path.join(current, entry.name);
        const rel = toPosixRel(rootDir, full);
        if (!predicate || predicate(rel)) results.push(rel);
      }
    }
  }
  return results.sort();
}

/** 按换行符保留行号地剥离 CSS 块注释（/* ... *\/）。 */
function stripCssCommentsPreserveLines(source) {
  return source.replace(/\/\*[\s\S]*?\*\//g, (match) => match.replace(/[^\n]/g, " "));
}

/**
 * 剥离 TS/TSX 注释（/* ... *\/ 与 // ...），同时保护字符串与模板字面量中的 `//`（如 URL），
 * 严格保留原始换行数以便精确报告行号。
 */
function stripTsCommentsPreserveLines(source) {
  let out = "";
  let i = 0;
  const len = source.length;
  let quote = null;

  while (i < len) {
    const ch = source[i];
    const next = i + 1 < len ? source[i + 1] : "";

    if (quote) {
      out += ch;
      if (ch === "\\" && i + 1 < len) {
        out += next;
        i += 2;
        continue;
      }
      if (ch === quote) quote = null;
      i += 1;
      continue;
    }

    if (ch === '"' || ch === "'" || ch === "`") {
      quote = ch;
      out += ch;
      i += 1;
      continue;
    }

    if (ch === "/" && next === "/") {
      while (i < len && source[i] !== "\n") {
        out += " ";
        i += 1;
      }
      continue;
    }

    if (ch === "/" && next === "*") {
      out += "  ";
      i += 2;
      while (i < len) {
        if (source[i] === "*" && i + 1 < len && source[i + 1] === "/") {
          out += "  ";
          i += 2;
          break;
        }
        out += source[i] === "\n" ? "\n" : " ";
        i += 1;
      }
      continue;
    }

    out += ch;
    i += 1;
  }

  return out;
}

/** 从 TypeScript i18n 字典文件中提取 `{ key, value, line }` 列表（支持跨行值）。 */
function parseI18nCatalog(source) {
  const cleaned = stripTsCommentsPreserveLines(source);
  const entries = [];
  const entryRe = /"([A-Za-z0-9_.-]+)"\s*:\s*"((?:[^"\\]|\\.)*)"/g;
  let match;
  while ((match = entryRe.exec(cleaned)) !== null) {
    const line = cleaned.slice(0, match.index).split("\n").length;
    entries.push({ key: match[1], value: match[2], line });
  }
  return entries;
}

/** 读取 JSON 基线文件；不存在时返回空默认结构。 */
function loadBaseline(baselinePath) {
  const empty = {
    version: 1,
    fileLineLimit: DEFAULT_FILE_LINE_LIMIT,
    cssHex: {},
    cssFontLt11: {},
    rustRawCommand: {},
    fileSize: {},
  };
  if (!fs.existsSync(baselinePath)) return empty;
  const raw = JSON.parse(fs.readFileSync(baselinePath, "utf8"));
  return {
    version: raw.version ?? 1,
    fileLineLimit: raw.fileLineLimit ?? DEFAULT_FILE_LINE_LIMIT,
    cssHex: { ...(raw.cssHex ?? {}) },
    cssFontLt11: { ...(raw.cssFontLt11 ?? {}) },
    rustRawCommand: { ...(raw.rustRawCommand ?? {}) },
    fileSize: { ...(raw.fileSize ?? {}) },
  };
}

/** 将对象按 key 排序，保证写入 JSON 的 diff 稳定可读。 */
function sortRecord(obj) {
  const sorted = {};
  for (const key of Object.keys(obj).sort()) {
    sorted[key] = obj[key];
  }
  return sorted;
}

/** 从 git 获取当前工作区已修改及未跟踪的相对文件列表。 */
function detectGitChangedFiles(rootDir) {
  try {
    const statusOut = execFileSync("git", ["status", "--porcelain", "-uall"], {
      cwd: rootDir,
      encoding: "utf8",
    });
    const files = new Set();
    for (const rawLine of statusOut.split(/\r?\n/)) {
      if (!rawLine || rawLine.length < 4) continue;
      let filePart = rawLine.slice(3).trim();
      // 处理重命名条目 "old -> new"
      const arrowIdx = filePart.lastIndexOf(" -> ");
      if (arrowIdx !== -1) filePart = filePart.slice(arrowIdx + 4).trim();
      // 去除可能存在的引号包裹
      if (filePart.startsWith('"') && filePart.endsWith('"')) {
        filePart = filePart.slice(1, -1);
      }
      if (filePart) files.add(filePart.split(path.sep).join("/"));
    }
    return [...files].sort();
  } catch {
    return [];
  }
}

/** 按 changedSet 过滤候选路径列表（未开启增量模式时原样返回）。 */
function filterByChanged(files, changedSet) {
  if (!changedSet) return files;
  return files.filter((f) => changedSet.has(f));
}

/** 计算文件行数（与 `wc -l` / 编辑器常规行数一致）。 */
function countLines(content) {
  if (!content) return 0;
  const lines = content.split("\n");
  return content.endsWith("\n") ? lines.length - 1 : lines.length;
}

/** 扫描非测试 Rust 文件中未做 Windows CREATE_NO_WINDOW 防护的裸 `Command::new(`。 */
function scanRustUnsafeCommands(content) {
  const lines = content.split("\n");
  const hits = [];
  let inCfgTest = false;

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    const trimmed = line.trim();
    if (trimmed.startsWith("#[cfg(test)]")) {
      inCfgTest = true;
    }
    if (inCfgTest) continue;
    if (trimmed.startsWith("//")) continue;
    if (!/\bCommand::new\(/.test(line)) continue;
    if (line.includes("hidden_command")) continue;

    // 检查上下文窗口（前 6 行至后 12 行）是否包含平台排除或窗口隐藏防护
    const start = Math.max(0, i - 6);
    const end = Math.min(lines.length, i + 13);
    const ctx = lines.slice(start, end).join("\n");
    const guarded =
      ctx.includes("CREATE_NO_WINDOW") ||
      ctx.includes("configure_isolated_command") ||
      ctx.includes("cfg(not(windows))") ||
      ctx.includes('target_os = "macos"') ||
      ctx.includes('target_os = "linux"');

    if (!guarded) {
      hits.push({ line: i + 1, snippet: trimmed });
    }
  }
  return hits;
}

/**
 * 扫描仓库全部指标与规则结果，返回 `{ ok, rules, measured, reducible, summary }`。
 */
export function runGuardrails(options = {}) {
  const rootDir = path.resolve(options.rootDir ?? process.cwd());
  const baselinePath = path.resolve(rootDir, options.baselinePath ?? DEFAULT_BASELINE_REL);
  const baseline = loadBaseline(baselinePath);
  const fileLineLimit = baseline.fileLineLimit ?? DEFAULT_FILE_LINE_LIMIT;

  let changedSet = null;
  if (options.changedOnly) {
    const list = Array.isArray(options.changedFiles)
      ? options.changedFiles.map((f) => f.split(path.sep).join("/"))
      : detectGitChangedFiles(rootDir);
    changedSet = new Set(list);
  }

  const measured = {
    cssHex: {},
    cssFontLt11: {},
    rustRawCommand: {},
    fileSize: {},
  };
  const reducible = [];
  const rules = [];

  // -------------------------------------------------------------------------
  // 规则 1 & 2：i18n-key-parity 与 i18n-anti-slop
  // -------------------------------------------------------------------------
  const zhRel = "apps/desktop/src/i18n/messages/zh-Hans.ts";
  const enRel = "apps/desktop/src/i18n/messages/en.ts";
  const checkI18n = !changedSet || changedSet.has(zhRel) || changedSet.has(enRel);
  const zhAbs = path.join(rootDir, zhRel);
  const enAbs = path.join(rootDir, enRel);

  const parityErrors = [];
  const slopErrors = [];

  if (checkI18n && fs.existsSync(zhAbs) && fs.existsSync(enAbs)) {
    const zhEntries = parseI18nCatalog(fs.readFileSync(zhAbs, "utf8"));
    const enEntries = parseI18nCatalog(fs.readFileSync(enAbs, "utf8"));
    const zhMap = new Map(zhEntries.map((e) => [e.key, e]));
    const enMap = new Map(enEntries.map((e) => [e.key, e]));

    for (const [key, entry] of zhMap) {
      if (!enMap.has(key)) {
        parityErrors.push({
          file: enRel,
          line: entry.line,
          message: `英文词典缺少键 "${key}"（已存在于 ${zhRel}:${entry.line}）`,
        });
      }
    }
    for (const [key, entry] of enMap) {
      if (!zhMap.has(key)) {
        parityErrors.push({
          file: zhRel,
          line: entry.line,
          message: `中文词典缺少键 "${key}"（已存在于 ${enRel}:${entry.line}）`,
        });
      }
    }

    for (const [rel, entries] of [
      [zhRel, zhEntries],
      [enRel, enEntries],
    ]) {
      for (const entry of entries) {
        if (ANTI_SLOP_EXCLAMATION_RE.test(entry.value)) {
          slopErrors.push({
            file: rel,
            line: entry.line,
            message: `文案键 "${entry.key}" 含禁止的感叹号（去 AI 味规范要求克制陈述）`,
          });
        }
        if (ANTI_SLOP_EMOJI_RE.test(entry.value)) {
          slopErrors.push({
            file: rel,
            line: entry.line,
            message: `文案键 "${entry.key}" 含禁止的装饰性 Emoji（请改用 lucide-react 图标或纯文本）`,
          });
        }
      }
    }
  }

  rules.push({
    id: "i18n-key-parity",
    title: "中英双语词典键对齐",
    ok: parityErrors.length === 0,
    errors: parityErrors,
  });
  rules.push({
    id: "i18n-anti-slop",
    title: "UI 文案去 AI 味（禁感叹号与装饰 Emoji）",
    ok: slopErrors.length === 0,
    errors: slopErrors,
  });

  // -------------------------------------------------------------------------
  // 规则 3：docs-no-personal-paths
  // -------------------------------------------------------------------------
  const docCandidates = [
    ...["AGENTS.md", "CLAUDE.md"].filter((f) => fs.existsSync(path.join(rootDir, f))),
    ...walkFiles(rootDir, ".agents", (rel) => rel.endsWith(".md")),
    ...walkFiles(rootDir, "docs/design", (rel) => rel.endsWith(".md")),
    ...walkFiles(rootDir, "docs/engineering", (rel) => rel.endsWith(".md")),
    ...walkFiles(rootDir, "docs/adr", (rel) => rel.endsWith(".md")),
  ];
  const docFiles = filterByChanged(docCandidates, changedSet);
  const pathErrors = [];

  for (const rel of docFiles) {
    const lines = fs.readFileSync(path.join(rootDir, rel), "utf8").split("\n");
    for (let i = 0; i < lines.length; i += 1) {
      if (PERSONAL_PATH_RE.test(lines[i])) {
        pathErrors.push({
          file: rel,
          line: i + 1,
          message: `检测到本机绝对路径，请改为仓库内相对路径: ${lines[i].trim().slice(0, 100)}`,
        });
      }
    }
  }
  rules.push({
    id: "docs-no-personal-paths",
    title: "规范文档与技能禁含个人绝对路径",
    ok: pathErrors.length === 0,
    errors: pathErrors,
  });

  // -------------------------------------------------------------------------
  // 规则 4：css-design-tokens（transition: all 零容忍；#hex 与 <11px 走棘轮）
  // -------------------------------------------------------------------------
  const cssCandidates = walkFiles(
    rootDir,
    "apps/desktop/src/styles",
    (rel) => rel.endsWith(".css") && !rel.endsWith("/tokens.css")
  );
  const cssFiles = filterByChanged(cssCandidates, changedSet);
  const cssErrors = [];

  for (const rel of cssFiles) {
    const cleaned = stripCssCommentsPreserveLines(fs.readFileSync(path.join(rootDir, rel), "utf8"));
    const lines = cleaned.split("\n");
    const hexLines = [];
    const smallFontLines = [];

    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      if (/transition\s*:\s*all\b/.test(line)) {
        cssErrors.push({
          file: rel,
          line: i + 1,
          message: "禁止使用 transition: all，请显式声明过渡属性（如 background-color、opacity、transform）",
        });
      }
      const hexMatches = line.match(/#[0-9a-fA-F]{3,8}\b/g);
      if (hexMatches) {
        for (let k = 0; k < hexMatches.length; k += 1) hexLines.push(i + 1);
      }
      const fontRe = /font-size\s*:\s*([0-9]+(?:\.[0-9]+)?)px/g;
      let fm;
      while ((fm = fontRe.exec(line)) !== null) {
        if (Number.parseFloat(fm[1]) < 11) {
          smallFontLines.push(i + 1);
        }
      }
    }

    if (hexLines.length > 0) measured.cssHex[rel] = hexLines.length;
    const hexLimit = baseline.cssHex[rel] ?? 0;
    if (hexLines.length > hexLimit) {
      cssErrors.push({
        file: rel,
        line: hexLines[hexLimit] ?? hexLines[0],
        message: `硬编码 #hex 色值数量 ${hexLines.length} 超出棘轮基线 ${hexLimit}，请改用 tokens.css 变量`,
      });
    } else if (!changedSet && hexLines.length < hexLimit) {
      reducible.push(`cssHex[${rel}]: ${hexLimit} -> ${hexLines.length}`);
    }

    if (smallFontLines.length > 0) measured.cssFontLt11[rel] = smallFontLines.length;
    const fontLimit = baseline.cssFontLt11[rel] ?? 0;
    if (smallFontLines.length > fontLimit) {
      cssErrors.push({
        file: rel,
        line: smallFontLines[fontLimit] ?? smallFontLines[0],
        message: `低于 11px 字号数量 ${smallFontLines.length} 超出棘轮基线 ${fontLimit}（中文可读性底线为 11px）`,
      });
    } else if (!changedSet && smallFontLines.length < fontLimit) {
      reducible.push(`cssFontLt11[${rel}]: ${fontLimit} -> ${smallFontLines.length}`);
    }
  }
  rules.push({
    id: "css-design-tokens",
    title: "CSS 令牌、字号底线与动效规范",
    ok: cssErrors.length === 0,
    errors: cssErrors,
  });

  // -------------------------------------------------------------------------
  // 规则 5：ui-no-native-select（全仓零容忍，忽略注释）
  // -------------------------------------------------------------------------
  const tsxCandidates = walkFiles(rootDir, "apps/desktop/src", (rel) => rel.endsWith(".tsx"));
  const tsxFiles = filterByChanged(tsxCandidates, changedSet);
  const selectErrors = [];

  for (const rel of tsxFiles) {
    const cleaned = stripTsCommentsPreserveLines(fs.readFileSync(path.join(rootDir, rel), "utf8"));
    const lines = cleaned.split("\n");
    for (let i = 0; i < lines.length; i += 1) {
      if (/<select(?:\s|>|\/)/.test(lines[i])) {
        selectErrors.push({
          file: rel,
          line: i + 1,
          message: "禁止在桌面端使用原生 <select>，请统一复用 apps/desktop/src/components/ui/Select",
        });
      }
    }
  }
  rules.push({
    id: "ui-no-native-select",
    title: "禁止使用原生 <select>",
    ok: selectErrors.length === 0,
    errors: selectErrors,
  });

  // -------------------------------------------------------------------------
  // 规则 6：rust-windows-no-window（非测试 Rust 源码走文件级棘轮）
  // -------------------------------------------------------------------------
  const rustCandidates = [
    ...walkFiles(rootDir, "crates", (rel) => rel.endsWith(".rs")),
    ...walkFiles(rootDir, "plugins", (rel) => rel.endsWith(".rs")),
    ...walkFiles(rootDir, "apps/desktop/src-tauri/src", (rel) => rel.endsWith(".rs")),
  ].filter(
    (rel) =>
      !rel.endsWith("/proc.rs") &&
      !rel.includes("/tests/") &&
      !rel.endsWith("_test.rs") &&
      !rel.endsWith("_tests.rs")
  );
  const rustFiles = filterByChanged(rustCandidates, changedSet);
  const rustErrors = [];

  for (const rel of rustFiles) {
    const hits = scanRustUnsafeCommands(fs.readFileSync(path.join(rootDir, rel), "utf8"));
    if (hits.length > 0) measured.rustRawCommand[rel] = hits.length;
    const limit = baseline.rustRawCommand[rel] ?? 0;
    if (hits.length > limit) {
      const sample = hits[limit] ?? hits[0];
      rustErrors.push({
        file: rel,
        line: sample.line,
        message: `未做 Windows CREATE_NO_WINDOW 防护的 Command::new 数量 ${hits.length} 超出基线 ${limit}（请改用 hidden_command 或 configure_isolated_command）`,
      });
    } else if (!changedSet && hits.length < limit) {
      reducible.push(`rustRawCommand[${rel}]: ${limit} -> ${hits.length}`);
    }
  }
  rules.push({
    id: "rust-windows-no-window",
    title: "Windows 子进程无黑框防护（CREATE_NO_WINDOW）",
    ok: rustErrors.length === 0,
    errors: rustErrors,
  });

  // -------------------------------------------------------------------------
  // 规则 7：file-size-ratchet（单文件 2,500 行上限与存量棘轮）
  // -------------------------------------------------------------------------
  const sizeCandidates = [
    ...walkFiles(rootDir, "crates", (rel) => rel.endsWith(".rs")),
    ...walkFiles(rootDir, "plugins", (rel) => rel.endsWith(".rs")),
    ...walkFiles(rootDir, "apps/desktop/src-tauri/src", (rel) => rel.endsWith(".rs")),
    ...walkFiles(rootDir, "apps/desktop/src", (rel) => /\.(?:ts|tsx|css)$/.test(rel)),
  ].filter(
    (rel) =>
      !rel.includes("/tests/") &&
      !rel.includes(".test.") &&
      !rel.includes(".spec.") &&
      !rel.endsWith("_test.rs")
  );
  const sizeFiles = filterByChanged(sizeCandidates, changedSet);
  const sizeErrors = [];

  for (const rel of sizeFiles) {
    const lineCount = countLines(fs.readFileSync(path.join(rootDir, rel), "utf8"));
    const recorded = baseline.fileSize[rel];
    const effectiveLimit = recorded ?? fileLineLimit;
    if (lineCount > fileLineLimit) {
      measured.fileSize[rel] = lineCount;
    }
    if (lineCount > effectiveLimit) {
      sizeErrors.push({
        file: rel,
        line: lineCount,
        message: recorded
          ? `大文件行数 ${lineCount} 超出棘轮上限 ${recorded}，请将新逻辑拆分到独立子模块`
          : `新建或修改文件行数 ${lineCount} 超出上限 ${fileLineLimit}，请按领域拆分模块`,
      });
    } else if (!changedSet && recorded && lineCount < recorded) {
      reducible.push(
        `fileSize[${rel}]: ${recorded} -> ${lineCount <= fileLineLimit ? "已移出棘轮" : lineCount}`
      );
    }
  }
  rules.push({
    id: "file-size-ratchet",
    title: `单文件行数上限（${fileLineLimit} 行）与存量棘轮`,
    ok: sizeErrors.length === 0,
    errors: sizeErrors,
  });

  const failedRules = rules.filter((r) => !r.ok);
  const totalErrors = rules.reduce((acc, r) => acc + r.errors.length, 0);

  return {
    ok: failedRules.length === 0,
    changedOnly: Boolean(changedSet),
    checkedChangedCount: changedSet ? changedSet.size : null,
    rules,
    measured: {
      cssHex: sortRecord(measured.cssHex),
      cssFontLt11: sortRecord(measured.cssFontLt11),
      rustRawCommand: sortRecord(measured.rustRawCommand),
      fileSize: sortRecord(measured.fileSize),
    },
    reducible,
    summary: {
      totalRules: rules.length,
      passedRules: rules.length - failedRules.length,
      failedRules: failedRules.length,
      totalErrors,
    },
  };
}

/** 初始化/重建棘轮基线文件（仅在首次建立或显式维护时使用）。 */
export function initBaseline(options = {}) {
  const rootDir = path.resolve(options.rootDir ?? process.cwd());
  const baselinePath = path.resolve(rootDir, options.baselinePath ?? DEFAULT_BASELINE_REL);
  const report = runGuardrails({ rootDir, baselinePath });
  const nextBaseline = {
    version: 1,
    fileLineLimit: DEFAULT_FILE_LINE_LIMIT,
    cssHex: report.measured.cssHex,
    cssFontLt11: report.measured.cssFontLt11,
    rustRawCommand: report.measured.rustRawCommand,
    fileSize: report.measured.fileSize,
  };
  fs.mkdirSync(path.dirname(baselinePath), { recursive: true });
  fs.writeFileSync(baselinePath, `${JSON.stringify(nextBaseline, null, 2)}\n`, "utf8");
  return { baselinePath, baseline: nextBaseline };
}

/**
 * 仅向下收紧棘轮基线；若存在任何超出当前基线的项，直接抛错拒绝放宽。
 */
export function updateBaseline(options = {}) {
  const rootDir = path.resolve(options.rootDir ?? process.cwd());
  const baselinePath = path.resolve(rootDir, options.baselinePath ?? DEFAULT_BASELINE_REL);
  const prev = loadBaseline(baselinePath);
  const report = runGuardrails({ rootDir, baselinePath });

  const ratchetRuleIds = new Set(["css-design-tokens", "rust-windows-no-window", "file-size-ratchet"]);
  const violations = report.rules
    .filter((r) => ratchetRuleIds.has(r.id) && !r.ok)
    .flatMap((r) => r.errors);
  if (violations.length > 0) {
    throw new Error(
      `检测到 ${violations.length} 项超出基线的违规，拒绝放宽棘轮上限：\n` +
        violations.map((v) => `  - ${v.file}:${v.line} ${v.message}`).join("\n")
    );
  }

  const nextBaseline = {
    version: 1,
    fileLineLimit: prev.fileLineLimit ?? DEFAULT_FILE_LINE_LIMIT,
    cssHex: report.measured.cssHex,
    cssFontLt11: report.measured.cssFontLt11,
    rustRawCommand: report.measured.rustRawCommand,
    fileSize: report.measured.fileSize,
  };
  fs.writeFileSync(baselinePath, `${JSON.stringify(nextBaseline, null, 2)}\n`, "utf8");
  return {
    updated: report.reducible.length > 0,
    changes: report.reducible,
    baseline: nextBaseline,
  };
}

/** 解析命令行参数并执行 CLI 入口。 */
function main(argv) {
  const opts = {
    rootDir: path.resolve(path.dirname(fileURLToPath(import.meta.url)), ".."),
    changedOnly: false,
    json: false,
    updateBaseline: false,
    initBaseline: false,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--changed") opts.changedOnly = true;
    else if (arg === "--json") opts.json = true;
    else if (arg === "--update-baseline") opts.updateBaseline = true;
    else if (arg === "--init-baseline") opts.initBaseline = true;
    else if (arg === "--root" && argv[i + 1]) {
      opts.rootDir = path.resolve(argv[i + 1]);
      i += 1;
    } else if (arg === "--help" || arg === "-h") {
      console.log(
        [
          "用法: node scripts/guardrails.mjs [选项]",
          "  --changed           仅校验当前 git 改动与新增文件",
          "  --json              以 JSON 格式输出完整报告",
          "  --update-baseline   向下收紧已缩减的存量棘轮基线（拒绝放宽）",
          "  --init-baseline     初始化当前仓库的棘轮基线文件",
          "  --root <dir>        指定检查仓库根目录（默认当前脚本所属仓库根）",
        ].join("\n")
      );
      process.exit(0);
    } else {
      console.error(`未知参数: ${arg}`);
      process.exit(2);
    }
  }

  if (opts.initBaseline) {
    const res = initBaseline({ rootDir: opts.rootDir });
    if (opts.json) {
      console.log(JSON.stringify(res, null, 2));
    } else {
      console.log(`已初始化护栏基线: ${toPosixRel(opts.rootDir, res.baselinePath)}`);
    }
    return;
  }

  if (opts.updateBaseline) {
    try {
      const res = updateBaseline({ rootDir: opts.rootDir });
      if (opts.json) {
        console.log(JSON.stringify(res, null, 2));
      } else if (res.changes.length === 0) {
        console.log("护栏基线已是最新状态，无需收紧。");
      } else {
        console.log(`已收紧 ${res.changes.length} 项存量棘轮基线：`);
        for (const c of res.changes) console.log(`  - ${c}`);
      }
    } catch (err) {
      console.error(err.message);
      process.exit(1);
    }
    return;
  }

  const report = runGuardrails({
    rootDir: opts.rootDir,
    changedOnly: opts.changedOnly,
  });

  if (opts.json) {
    console.log(JSON.stringify(report, null, 2));
    process.exit(report.ok ? 0 : 1);
  }

  const modeLabel = opts.changedOnly
    ? `增量模式（${report.checkedChangedCount} 个改动文件）`
    : "全仓模式";
  console.log(`ZeroFlow 静态工程护栏检查 — ${modeLabel}`);
  for (const rule of report.rules) {
    const mark = rule.ok ? "PASS" : "FAIL";
    console.log(`  [${mark}] ${rule.id} — ${rule.title}`);
    for (const err of rule.errors) {
      console.log(`         ${err.file}:${err.line}  ${err.message}`);
    }
  }
  if (report.reducible.length > 0) {
    console.log(
      `\n提示：检测到 ${report.reducible.length} 项存量指标已低于基线，可运行 \`node scripts/guardrails.mjs --update-baseline\` 永久收紧：`
    );
    for (const item of report.reducible) console.log(`  - ${item}`);
  }
  console.log(
    `\n结论：${report.summary.passedRules}/${report.summary.totalRules} 条规则通过，共 ${report.summary.totalErrors} 处违规。`
  );
  process.exit(report.ok ? 0 : 1);
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  main(process.argv.slice(2));
}

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  DEFAULT_FILE_LINE_LIMIT,
  initBaseline,
  runGuardrails,
  updateBaseline,
} from "./guardrails.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SCRIPT_PATH = path.join(__dirname, "guardrails.mjs");

/** 在临时目录创建带默认洁净骨架的模拟 ZeroFlow 仓库，返回目录与清理函数。 */
function createFixtureRepo(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "zf-guardrails-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  writeRel(dir, "AGENTS.md", "# AGENTS\n见 [design-system.md](docs/design/design-system.md)\n");
  writeRel(dir, "CLAUDE.md", "@AGENTS.md\n");
  writeRel(dir, "docs/design/design-system.md", "# Design\n正常相对链接。\n");
  writeRel(
    dir,
    "apps/desktop/src/i18n/messages/zh-Hans.ts",
    'export const zhHans = {\n  "common.save": "保存",\n  "common.search": "搜索",\n} as const;\n'
  );
  writeRel(
    dir,
    "apps/desktop/src/i18n/messages/en.ts",
    'export const en = {\n  "common.save": "Save",\n  "common.search": "Search",\n} as const;\n'
  );
  writeRel(
    dir,
    "apps/desktop/src/styles/tokens.css",
    ":root { --zf-bg-surface: #ffffff; --zf-text-primary: #242426; }\n"
  );
  writeRel(
    dir,
    "apps/desktop/src/styles/layout.css",
    ".zf-card { background: var(--zf-bg-surface); font-size: 13px; transition: opacity 140ms ease; }\n"
  );
  writeRel(
    dir,
    "apps/desktop/src/components/ui/Select.tsx",
    "/* 完全替代原生 <select> 组件 */\nexport function Select() { return <div />; }\n"
  );
  writeRel(
    dir,
    "crates/zf-vault/src/proc.rs",
    'pub fn hidden_command(p: &str) -> std::process::Command { std::process::Command::new(p) }\n'
  );
  writeRel(
    dir,
    "crates/zf-engine/src/runner.rs",
    'pub fn run() { let _ = zf_vault::proc::hidden_command("git"); }\n'
  );
  writeRel(
    dir,
    "scripts/guardrails.baseline.json",
    JSON.stringify(
      {
        version: 1,
        fileLineLimit: DEFAULT_FILE_LINE_LIMIT,
        cssHex: {},
        cssFontLt11: {},
        rustRawCommand: {},
        fileSize: {},
      },
      null,
      2
    )
  );
  return dir;
}

function writeRel(root, relPath, content) {
  const full = path.join(root, relPath);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, content, "utf8");
}

function findRule(report, id) {
  const rule = report.rules.find((r) => r.id === id);
  assert.ok(rule, `未找到规则 ${id}`);
  return rule;
}

test("洁净模拟仓库通过全部 7 条静态护栏规则", (t) => {
  const dir = createFixtureRepo(t);
  const report = runGuardrails({ rootDir: dir });
  assert.equal(report.ok, true);
  assert.equal(report.rules.length, 7);
  for (const r of report.rules) {
    assert.equal(r.ok, true, `规则 ${r.id} 应当通过，实际错误: ${JSON.stringify(r.errors)}`);
  }
});

test("i18n-key-parity 精准检出中英文键缺失或多余", (t) => {
  const dir = createFixtureRepo(t);
  writeRel(
    dir,
    "apps/desktop/src/i18n/messages/zh-Hans.ts",
    'export const zhHans = {\n  "common.save": "保存",\n  "common.onlyZh": "仅中文",\n} as const;\n'
  );
  const report = runGuardrails({ rootDir: dir });
  const rule = findRule(report, "i18n-key-parity");
  assert.equal(report.ok, false);
  assert.equal(rule.ok, false);
  assert.ok(rule.errors.some((e) => e.message.includes("common.onlyZh")));
  assert.ok(rule.errors.some((e) => e.message.includes("common.search")));
});

test("i18n-anti-slop 拦截感叹号与装饰性 Emoji", (t) => {
  const dir = createFixtureRepo(t);
  writeRel(
    dir,
    "apps/desktop/src/i18n/messages/zh-Hans.ts",
    'export const zhHans = {\n  "common.save": "保存成功！",\n  "common.search": "✨ 智能搜索",\n} as const;\n'
  );
  writeRel(
    dir,
    "apps/desktop/src/i18n/messages/en.ts",
    'export const en = {\n  "common.save": "Saved!",\n  "common.search": "🚀 Search",\n} as const;\n'
  );
  const report = runGuardrails({ rootDir: dir });
  const rule = findRule(report, "i18n-anti-slop");
  assert.equal(rule.ok, false);
  assert.equal(rule.errors.length, 4);
});

test("docs-no-personal-paths 拦截规范文档中的本机绝对路径但豁免历史 superpowers 计划", (t) => {
  const dir = createFixtureRepo(t);
  writeRel(dir, "docs/superpowers/plans/old.md", "历史路径 /Users/nick/old-worktree\n");
  assert.equal(findRule(runGuardrails({ rootDir: dir }), "docs-no-personal-paths").ok, true);

  writeRel(dir, "AGENTS.md", "坏链 [tokens](file:///Volumes/disk/ZeroFlow/tokens.css)\n");
  const report = runGuardrails({ rootDir: dir });
  const rule = findRule(report, "docs-no-personal-paths");
  assert.equal(rule.ok, false);
  assert.equal(rule.errors[0].file, "AGENTS.md");
});

test("css-design-tokens 零容忍 transition: all 且对 hex 与 <11px 执行棘轮锁定", (t) => {
  const dir = createFixtureRepo(t);
  // 注释中的内容不应误报
  writeRel(
    dir,
    "apps/desktop/src/styles/layout.css",
    "/* #ff0000 transition: all; font-size: 9px; */\n.a { color: var(--zf-text-primary); }\n"
  );
  assert.equal(findRule(runGuardrails({ rootDir: dir }), "css-design-tokens").ok, true);

  // 新增 transition: all 与硬编码 hex 与 10px
  writeRel(
    dir,
    "apps/desktop/src/styles/layout.css",
    ".a { color: #123456; font-size: 10px; transition: all 0.2s; }\n"
  );
  const bad = runGuardrails({ rootDir: dir });
  const rule = findRule(bad, "css-design-tokens");
  assert.equal(rule.ok, false);
  assert.ok(rule.errors.some((e) => e.message.includes("transition: all")));
  assert.ok(rule.errors.some((e) => e.message.includes("#hex")));
  assert.ok(rule.errors.some((e) => e.message.includes("11px")));

  // 登记 hex=1、fontLt11=1 后移除 transition: all，应通过棘轮；再加 1 处 hex 则报错
  writeRel(
    dir,
    "scripts/guardrails.baseline.json",
    JSON.stringify({
      version: 1,
      fileLineLimit: DEFAULT_FILE_LINE_LIMIT,
      cssHex: { "apps/desktop/src/styles/layout.css": 1 },
      cssFontLt11: { "apps/desktop/src/styles/layout.css": 1 },
      rustRawCommand: {},
      fileSize: {},
    })
  );
  writeRel(
    dir,
    "apps/desktop/src/styles/layout.css",
    ".a { color: #123456; font-size: 10px; }\n"
  );
  assert.equal(findRule(runGuardrails({ rootDir: dir }), "css-design-tokens").ok, true);

  writeRel(
    dir,
    "apps/desktop/src/styles/layout.css",
    ".a { color: #123456; background: #abcdef; font-size: 10px; }\n"
  );
  assert.equal(findRule(runGuardrails({ rootDir: dir }), "css-design-tokens").ok, false);
});

test("ui-no-native-select 忽略注释并精准拦截 TSX 中的原生 <select>", (t) => {
  const dir = createFixtureRepo(t);
  assert.equal(findRule(runGuardrails({ rootDir: dir }), "ui-no-native-select").ok, true);

  writeRel(
    dir,
    "apps/desktop/src/views/DemoView.tsx",
    "export function Demo() {\n  return <select value=\"a\"><option value=\"a\">A</option></select>;\n}\n"
  );
  const rule = findRule(runGuardrails({ rootDir: dir }), "ui-no-native-select");
  assert.equal(rule.ok, false);
  assert.equal(rule.errors[0].file, "apps/desktop/src/views/DemoView.tsx");
});

test("rust-windows-no-window 放行已防护或测试调用并拦截新增裸 Command::new", (t) => {
  const dir = createFixtureRepo(t);
  writeRel(
    dir,
    "crates/zf-engine/src/safe.rs",
    [
      '#[cfg(target_os = "macos")]',
      'fn open_mac() { let _ = std::process::Command::new("open"); }',
      "fn run_async() {",
      '    let mut cmd = tokio::process::Command::new("git");',
      "    zf_runtime_kit::proc::configure_isolated_command(&mut cmd);",
      "}",
      "#[cfg(test)]",
      "mod tests {",
      '    fn helper() { let _ = std::process::Command::new("echo"); }',
      "}",
    ].join("\n")
  );
  assert.equal(findRule(runGuardrails({ rootDir: dir }), "rust-windows-no-window").ok, true);

  writeRel(
    dir,
    "crates/zf-engine/src/unsafe_spawn.rs",
    'pub fn bad() { let _ = std::process::Command::new("git").output(); }\n'
  );
  const rule = findRule(runGuardrails({ rootDir: dir }), "rust-windows-no-window");
  assert.equal(rule.ok, false);
  assert.equal(rule.errors[0].file, "crates/zf-engine/src/unsafe_spawn.rs");
});

test("file-size-ratchet 拦截新建超大文件且允许棘轮只降不升", (t) => {
  const dir = createFixtureRepo(t);
  const bigContent = Array.from({ length: 2600 }, (_, i) => `// line ${i}`).join("\n") + "\n";
  writeRel(dir, "crates/zf-engine/src/huge.rs", bigContent);
  // 测试文件不受行数上限限制
  writeRel(dir, "crates/zf-engine/tests/huge_e2e.rs", bigContent);

  const bad = runGuardrails({ rootDir: dir });
  const rule = findRule(bad, "file-size-ratchet");
  assert.equal(rule.ok, false);
  assert.equal(rule.errors.length, 1);
  assert.equal(rule.errors[0].file, "crates/zf-engine/src/huge.rs");

  // 初始化基线锁定 2600 行后应通过
  initBaseline({ rootDir: dir });
  assert.equal(findRule(runGuardrails({ rootDir: dir }), "file-size-ratchet").ok, true);

  // 增长到 2605 行后失败，且 updateBaseline 必须拒绝放宽上限
  writeRel(dir, "crates/zf-engine/src/huge.rs", bigContent + "// extra\n".repeat(5));
  assert.equal(findRule(runGuardrails({ rootDir: dir }), "file-size-ratchet").ok, false);
  assert.throws(() => updateBaseline({ rootDir: dir }), /拒绝放宽|超出基线/);

  // 缩减到 2550 行后，updateBaseline 允许向下收紧基线
  const smaller = Array.from({ length: 2550 }, (_, i) => `// line ${i}`).join("\n") + "\n";
  writeRel(dir, "crates/zf-engine/src/huge.rs", smaller);
  const updated = updateBaseline({ rootDir: dir });
  assert.equal(updated.baseline.fileSize["crates/zf-engine/src/huge.rs"], 2550);
});

test("changedOnly 增量模式仅校验改动文件集合", (t) => {
  const dir = createFixtureRepo(t);
  writeRel(dir, "apps/desktop/src/views/Untouched.tsx", "export const X = () => <select />;\n");
  // 未触碰 Untouched.tsx 时，增量模式放行
  const report = runGuardrails({
    rootDir: dir,
    changedOnly: true,
    changedFiles: ["AGENTS.md"],
  });
  assert.equal(report.ok, true);

  // 当 Untouched.tsx 在改动列表里时立即拦截
  const report2 = runGuardrails({
    rootDir: dir,
    changedOnly: true,
    changedFiles: ["apps/desktop/src/views/Untouched.tsx"],
  });
  assert.equal(report2.ok, false);
  assert.equal(findRule(report2, "ui-no-native-select").ok, false);
});

test("CLI --json 返回可解析 JSON 且状态码正确", (t) => {
  const dir = createFixtureRepo(t);
  const stdout = execFileSync(process.execPath, [SCRIPT_PATH, "--root", dir, "--json"], {
    encoding: "utf8",
  });
  const parsed = JSON.parse(stdout);
  assert.equal(parsed.ok, true);
  assert.equal(parsed.rules.length, 7);
});

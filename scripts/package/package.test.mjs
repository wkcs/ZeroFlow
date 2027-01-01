import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { gunzipSync } from "node:zlib";

import { packPluginsTarGz } from "./package.mjs";

function parseUstarEntries(tarBuf) {
  const entries = [];
  let offset = 0;
  while (offset + 512 <= tarBuf.length) {
    const header = tarBuf.subarray(offset, offset + 512);
    if (header.every((b) => b === 0)) break;

    const magic = header.subarray(257, 263).toString("ascii");
    assert.equal(magic, "ustar\0", "tar 头部 magic 必须为 POSIX ustar");

    const storedChecksum = parseInt(
      header.subarray(148, 156).toString("ascii").replace(/\0.*$/, "").trim(),
      8
    );
    let computed = 0;
    for (let i = 0; i < 512; i += 1) {
      computed += i >= 148 && i < 156 ? 0x20 : header[i];
    }
    assert.equal(computed, storedChecksum, "tar 头部校验和必须匹配");

    const base = header.subarray(0, 100).toString("utf8").replace(/\0.*$/, "");
    const prefix = header.subarray(345, 500).toString("utf8").replace(/\0.*$/, "");
    const fullName = prefix ? `${prefix}/${base}` : base;
    const mode = parseInt(
      header.subarray(100, 108).toString("ascii").replace(/\0.*$/, "").trim(),
      8
    );
    const size = parseInt(
      header.subarray(124, 136).toString("ascii").replace(/\0.*$/, "").trim(),
      8
    );

    const dataStart = offset + 512;
    const content = tarBuf.subarray(dataStart, dataStart + size);
    entries.push({ name: fullName, mode, size, content });
    offset = dataStart + Math.ceil(size / 512) * 512;
  }
  return entries;
}

test("packPluginsTarGz 生成标准 ustar .tar.gz 归档并保留执行权限与元数据", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "zf-pkg-plugins-test-"));
  try {
    const stageDir = path.join(tmp, "zf-plugins");
    const claudeLibDir = path.join(stageDir, "zf.runtime.claude", "lib");
    const feishuLibDir = path.join(stageDir, "zf.channel.feishu", "lib");
    fs.mkdirSync(claudeLibDir, { recursive: true });
    fs.mkdirSync(feishuLibDir, { recursive: true });
    fs.writeFileSync(
      path.join(stageDir, "zf.runtime.claude", "zpf.toml"),
      '[plugin]\nname = "zf.runtime.claude"\nversion = "0.5.6"\n',
      "utf8"
    );
    fs.writeFileSync(path.join(claudeLibDir, "libzf_runtime_claude.so"), Buffer.from("elf-claude"));
    fs.writeFileSync(
      path.join(stageDir, "zf.channel.feishu", "zpf.toml"),
      '[plugin]\nname = "zf.channel.feishu"\nversion = "0.5.6"\n',
      "utf8"
    );
    fs.writeFileSync(path.join(feishuLibDir, "libzf_channel_feishu.so"), Buffer.from("elf-feishu"));

    const outFile = path.join(tmp, "out", "zf-plugins-0.5.6-x86_64-unknown-linux-gnu.tar.gz");
    packPluginsTarGz({
      stageDir,
      outFile,
      version: "0.5.6",
      target: "x86_64-unknown-linux-gnu",
    });

    const tarBuf = gunzipSync(fs.readFileSync(outFile));
    const entries = parseUstarEntries(tarBuf);
    const byName = new Map(entries.map((e) => [e.name, e]));

    assert.ok(byName.has(".bundle-meta"), "归档根目录必须包含 .bundle-meta");
    const metaText = byName.get(".bundle-meta").content.toString("utf8");
    assert.match(metaText, /^version=0\.5\.6$/m);
    assert.match(metaText, /^target=x86_64-unknown-linux-gnu$/m);
    assert.match(metaText, /^plugins=zf\.channel\.feishu,zf\.runtime\.claude$/m);

    assert.equal(byName.get("zf.runtime.claude/zpf.toml").mode, 0o644);
    assert.equal(byName.get("zf.runtime.claude/lib/libzf_runtime_claude.so").mode, 0o755);
    assert.equal(
      byName.get("zf.runtime.claude/lib/libzf_runtime_claude.so").content.toString("utf8"),
      "elf-claude"
    );
    assert.equal(byName.get("zf.channel.feishu/lib/libzf_channel_feishu.so").mode, 0o755);

    // 确认未污染源 stageDir
    assert.equal(fs.existsSync(path.join(stageDir, ".bundle-meta")), false);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

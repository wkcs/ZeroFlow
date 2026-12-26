import hljs from "highlight.js/lib/core";
import bash from "highlight.js/lib/languages/bash";
import c from "highlight.js/lib/languages/c";
import cpp from "highlight.js/lib/languages/cpp";
import csharp from "highlight.js/lib/languages/csharp";
import css from "highlight.js/lib/languages/css";
import diff from "highlight.js/lib/languages/diff";
import dockerfile from "highlight.js/lib/languages/dockerfile";
import go from "highlight.js/lib/languages/go";
import ini from "highlight.js/lib/languages/ini";
import java from "highlight.js/lib/languages/java";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import kotlin from "highlight.js/lib/languages/kotlin";
import makefile from "highlight.js/lib/languages/makefile";
import markdown from "highlight.js/lib/languages/markdown";
import nginx from "highlight.js/lib/languages/nginx";
import plaintext from "highlight.js/lib/languages/plaintext";
import python from "highlight.js/lib/languages/python";
import rust from "highlight.js/lib/languages/rust";
import scss from "highlight.js/lib/languages/scss";
import shell from "highlight.js/lib/languages/shell";
import sql from "highlight.js/lib/languages/sql";
import swift from "highlight.js/lib/languages/swift";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";

// 静态按需注册 ~25 种高频工程语言，保持桌面端包体积轻量且离线可用
hljs.registerLanguage("bash", bash);
hljs.registerLanguage("c", c);
hljs.registerLanguage("cpp", cpp);
hljs.registerLanguage("csharp", csharp);
hljs.registerLanguage("css", css);
hljs.registerLanguage("diff", diff);
hljs.registerLanguage("dockerfile", dockerfile);
hljs.registerLanguage("go", go);
hljs.registerLanguage("ini", ini);
hljs.registerLanguage("java", java);
hljs.registerLanguage("javascript", javascript);
hljs.registerLanguage("json", json);
hljs.registerLanguage("kotlin", kotlin);
hljs.registerLanguage("makefile", makefile);
hljs.registerLanguage("markdown", markdown);
hljs.registerLanguage("nginx", nginx);
hljs.registerLanguage("plaintext", plaintext);
hljs.registerLanguage("python", python);
hljs.registerLanguage("rust", rust);
hljs.registerLanguage("scss", scss);
hljs.registerLanguage("shell", shell);
hljs.registerLanguage("sql", sql);
hljs.registerLanguage("swift", swift);
hljs.registerLanguage("typescript", typescript);
hljs.registerLanguage("xml", xml);
hljs.registerLanguage("yaml", yaml);

const LANG_ALIAS: Record<string, string> = {
  rs: "rust",
  ts: "typescript",
  tsx: "typescript",
  js: "javascript",
  jsx: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  py: "python",
  sh: "bash",
  zsh: "bash",
  fish: "bash",
  console: "shell",
  yml: "yaml",
  toml: "ini",
  conf: "ini",
  html: "xml",
  htm: "xml",
  svg: "xml",
  md: "markdown",
  mdx: "markdown",
  patch: "diff",
  kt: "kotlin",
  kts: "kotlin",
  cs: "csharp",
  "c++": "cpp",
  cc: "cpp",
  cxx: "cpp",
  h: "c",
  hpp: "cpp",
  docker: "dockerfile",
  mk: "makefile",
  txt: "plaintext",
  text: "plaintext",
  plain: "plaintext",
};

const MAX_HIGHLIGHT_CHARS = 80_000;

export function escapeHtml(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

/** 归一化语言标识至已注册的 highlight.js 语言名。 */
export function normalizeHighlightLang(lang?: string): string | null {
  if (!lang) return null;
  const cleaned = lang.trim().toLowerCase().replace(/^language-/, "");
  if (!cleaned) return null;
  const mapped = LANG_ALIAS[cleaned] ?? cleaned;
  return hljs.getLanguage(mapped) ? mapped : null;
}

/** 根据文件路径、MIME 与产物类型推断语法高亮语言。 */
export function inferHighlightLanguage(
  filePath?: string,
  mime?: string,
  artifactType?: string
): string {
  if (filePath) {
    const lower = filePath.toLowerCase();
    const base = lower.split("/").pop() ?? lower;
    if (base === "dockerfile") return "dockerfile";
    if (base === "makefile") return "makefile";
    const dotIdx = base.lastIndexOf(".");
    if (dotIdx >= 0) {
      const ext = base.slice(dotIdx + 1);
      const norm = normalizeHighlightLang(ext);
      if (norm) return norm;
    }
  }
  if (mime === "text/markdown" || artifactType === "markdown") return "markdown";
  if (mime === "text/x-diff") return "diff";
  if (mime === "application/json") return "json";
  if (artifactType === "code") return "diff";
  return "plaintext";
}

/** 将代码块高亮为安全的 HTML 字符串（超长代码自动降级为转义纯文本）。 */
export function highlightCodeToHtml(code: string, language?: string): string {
  if (!code) return "";
  if (code.length > MAX_HIGHLIGHT_CHARS) {
    return escapeHtml(code);
  }
  const lang = normalizeHighlightLang(language);
  if (!lang || lang === "plaintext") {
    return escapeHtml(code);
  }
  try {
    return hljs.highlight(code, { language: lang, ignoreIllegals: true }).value;
  } catch {
    return escapeHtml(code);
  }
}

/** 逐行高亮单行代码（用于 Diff 与源码行级批注视图）。 */
export function highlightLineToHtml(line: string, language?: string): string {
  if (!line) return " ";
  const lang = normalizeHighlightLang(language);
  if (!lang || lang === "plaintext") {
    return escapeHtml(line);
  }
  try {
    return hljs.highlight(line, { language: lang, ignoreIllegals: true }).value || " ";
  } catch {
    return escapeHtml(line);
  }
}

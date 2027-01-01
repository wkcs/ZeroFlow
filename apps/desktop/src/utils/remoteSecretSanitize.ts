/**
 * 跨机推送智能体与工作流 YAML 时的前端凭据脱敏与明文密钥检测工具。
 *
 * 与 Rust 端 `apps/desktop/src-tauri/src/commands.rs` 的敏感键名、敏感头、
 * JWT、含口令连接串、Bearer/Basic、令牌前缀及 PEM/PGP 私钥块检测规则保持 1:1 对齐；
 * 严格兼容 macOS 11 WKWebView（全文件禁用正则后行断言语法）。
 */
import type { AgentHookConfig, AgentProfileInput } from "../types";

const VAULT_SECRET_PREFIX = "vault:";
const SECRET_MASK = "••••••••";

const SECRET_KEY_SUBSTRINGS = [
  "secret",
  "token",
  "password",
  "passwd",
  "credential",
  "private_key",
  "private-key",
  "privatekey",
  "api_key",
  "api-key",
  "apikey",
  "access_key",
  "access-key",
  "accesskey",
  "authkey",
  "signing_key",
  "signing-key",
  "client_cert",
  "client-cert",
  "clientcert",
  "connection_string",
  "connection-string",
  "connectionstring",
  "authorization",
  "cookie",
  "passphrase",
  "bearer",
  "pwd",
  "webhook",
  "dsn",
];

const SECRET_KEY_SEGMENTS = new Set(["key", "auth", "pass", "pat", "ak", "sk"]);

/** 常见合法非敏感业务配置键（避免误拦工作流 YAML 中的预算/键名/开关等字段）。 */
const NON_SECRET_CONFIG_KEYS = new Set([
  "max_tokens",
  "max-tokens",
  "token_budget",
  "token-budget",
  "token_limit",
  "token-limit",
  "token_count",
  "token-count",
  "input_tokens",
  "output_tokens",
  "total_tokens",
  "tokens_estimated",
  "artifact_key",
  "artifact-key",
  "node_key",
  "node-key",
  "entry_key",
  "entry-key",
  "flow_key",
  "flow-key",
  "workflow_key",
  "workflow-key",
  "stage_key",
  "stage-key",
  "task_key",
  "task-key",
  "source_key",
  "target_key",
  "cache_key",
  "cache-key",
  "group_key",
  "group-key",
  "sort_key",
  "sort-key",
  "primary_key",
  "foreign_key",
  "i18n_key",
  "auth_mode",
  "auth-mode",
  "auth_type",
  "auth-type",
  "auth_strategy",
  "auth-strategy",
  "auth_provider",
  "webhook_enabled",
  "webhook-enabled",
  "webhook_events",
  "webhook-events",
  "webhook_retry",
]);

const SECRET_HEADER_MARKS = [
  "authorization",
  "proxy-authorization",
  "x-api-key",
  "api-key",
  "cookie",
  "set-cookie",
  "x-auth-token",
  "x-access-token",
  "x-amz-security-token",
  "private-token",
];

const TOKEN_PATTERNS = [
  "sk-",
  "pk_",
  "ghp_",
  "gho_",
  "ghu_",
  "ghs_",
  "github_pat_",
  "glpat-",
  "hf_",
  "npm_",
  "pypi-",
  "xoxb-",
  "xoxp-",
  "xoxa-",
  "akia",
  "aiza",
];

const PLACEHOLDER_TOKENS = new Set([
  "xxx",
  "xxxx",
  "xxxxx",
  "xxxxxx",
  "changeme",
  "change-me",
  "replace_me",
  "replace-me",
  "placeholder",
  "your_token",
  "your-token",
  "your_api_key",
  "your-api-key",
  "your_key",
  "example",
  "dummy",
  "todo",
  "none",
  "null",
  "redacted",
]);

const PEM_BEGIN_RE = /-----BEGIN [A-Z0-9 ]*PRIVATE KEY[A-Z0-9 ]*-----/;
const PEM_END_RE = /-----END [A-Z0-9 ]*PRIVATE KEY[A-Z0-9 ]*-----/;

function isAsciiAlnum(ch: string): boolean {
  const code = ch.charCodeAt(0);
  return (
    (code >= 48 && code <= 57) ||
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122)
  );
}

function stripSurroundingQuotes(raw: string): string {
  const trimmed = raw.trim();
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith("\"") && trimmed.endsWith("\"")) ||
      (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    return trimmed.slice(1, -1).trim();
  }
  return trimmed;
}

/** 安全剥离未包裹在引号内的 YAML 行尾注释 ` # ...`。 */
function stripYamlInlineComment(raw: string): string {
  let inSingle = false;
  let inDouble = false;
  let escaped = false;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i];
    if (escaped) {
      escaped = false;
      continue;
    }
    if (ch === "\\" && inDouble) {
      escaped = true;
      continue;
    }
    if (ch === "'" && !inDouble) {
      inSingle = !inSingle;
      continue;
    }
    if (ch === "\"" && !inSingle) {
      inDouble = !inDouble;
      continue;
    }
    if (ch === "#" && !inSingle && !inDouble) {
      if (i === 0 || /\s/.test(raw[i - 1])) {
        return raw.slice(0, i).trim();
      }
    }
  }
  return raw.trim();
}

/**
 * 基于配对花括号计数器提取所有顶层 `${...}` 表达式，兼容任意深度嵌套（无 lookbehind）。
 */
function extractDollarBracedExpressions(
  raw: string
): Array<{ full: string; start: number; end: number; inner: string }> {
  const results: Array<{ full: string; start: number; end: number; inner: string }> = [];
  let i = 0;
  while (i < raw.length - 1) {
    if (raw[i] === "$" && raw[i + 1] === "{") {
      const start = i;
      let depth = 1;
      let j = i + 2;
      while (j < raw.length && depth > 0) {
        if (raw[j] === "{" && j > 0 && raw[j - 1] === "$") {
          depth += 1;
        } else if (raw[j] === "{") {
          depth += 1;
        } else if (raw[j] === "}") {
          depth -= 1;
        }
        j += 1;
      }
      if (depth === 0) {
        results.push({
          full: raw.slice(start, j),
          start,
          end: j,
          inner: raw.slice(start + 2, j - 1),
        });
        i = j;
        continue;
      }
    }
    i += 1;
  }
  return results;
}

/** 解析 POSIX 参数展开 `${VAR:-default}` / `${VAR-default}` / `${VAR:=default}` / `${VAR=default}`。 */
function parsePosixEnvExpansion(
  inner: string
): { varName: string; op: string; defaultValue: string } | null {
  const m = inner.match(/^([A-Za-z_][A-Za-z0-9_]*)(:-|:=|-|=)([\s\S]*)$/);
  if (!m) return null;
  return { varName: m[1], op: m[2], defaultValue: m[3] };
}

/** 从文本起始位置完整读取 `${...}`（支持嵌套花括号）或普通空白分隔令牌。 */
function readTokenOrBracedRef(tail: string): string {
  const trimmed = tail.trimStart();
  if (trimmed.startsWith("${")) {
    const exprs = extractDollarBracedExpressions(trimmed);
    if (exprs.length > 0 && exprs[0].start === 0) {
      return exprs[0].full;
    }
  }
  const match = trimmed.match(/^[^\s"'`,;}\]]+/);
  return match?.[0] ?? "";
}

/** 判断配置键名是否属于敏感凭据字段（含非敏感配置键白名单豁免）。 */
export function isSecretKey(rawKey: string): boolean {
  const lower = stripSurroundingQuotes(rawKey).toLowerCase();
  if (!lower) return false;
  if (NON_SECRET_CONFIG_KEYS.has(lower)) return false;
  if (SECRET_KEY_SUBSTRINGS.some((pat) => lower.includes(pat))) {
    return true;
  }
  return lower.split(/[_.\-]/).some((seg) => SECRET_KEY_SEGMENTS.has(seg));
}

/** 判断字符串是否为布尔/空值字面量（口令/令牌等敏感键不得放行纯数字如 `password: 123456`）。 */
function isNullOrBoolLiteral(raw: string): boolean {
  const unquoted = stripSurroundingQuotes(raw).toLowerCase();
  return (
    unquoted === "" ||
    unquoted === "true" ||
    unquoted === "false" ||
    unquoted === "null" ||
    unquoted === "~"
  );
}

/** 判断字符串是否为三段 base64url JWT（首段以 `eyJ` 开头）。 */
export function isJwtToken(raw: string): boolean {
  const trimmed = raw
    .trim()
    .replace(/^["'`,;()[\]]+|["'`,;()[\]]+$/g, "");
  if (!trimmed.startsWith("eyJ")) return false;
  const parts = trimmed.split(".");
  if (parts.length !== 3) return false;
  const isB64Url = (seg: string) =>
    seg.length >= 8 && /^[A-Za-z0-9\-_]+$/.test(seg);
  return isB64Url(parts[0]) && isB64Url(parts[1]) && isB64Url(parts[2]);
}

/**
 * 判断值是否为安全的环境变量引用、`vault:` 占位引用或显式占位符。
 * 支持任意嵌套配对花括号（如 `${API_KEY:-${BACKUP_KEY}}`），
 * 并严格拦截带明文默认值的 `${VAR:-RealPass}` / `${VAR-RealPass}` / `${VAR:=RealPass}` / `${VAR=RealPass}`。
 */
export function isSafeReferenceValue(raw: string, depth = 0): boolean {
  if (depth > 5) return false;
  const trimmed = stripSurroundingQuotes(raw);
  if (!trimmed) return true;
  if (trimmed.toLowerCase().startsWith(VAULT_SECRET_PREFIX)) return true;
  if (/^\$[A-Za-z_][A-Za-z0-9_]*$/.test(trimmed)) return true;
  if (/^env:[A-Za-z_][A-Za-z0-9_]*$/i.test(trimmed)) return true;

  // 完整匹配单个 `${...}`（兼容嵌套花括号）
  if (trimmed.startsWith("${") && trimmed.endsWith("}")) {
    const exprs = extractDollarBracedExpressions(trimmed);
    if (exprs.length === 1 && exprs[0].start === 0 && exprs[0].end === trimmed.length) {
      const inner = exprs[0].inner;
      if (/^[A-Za-z_][A-Za-z0-9_]*$/.test(inner)) {
        return true;
      }
      const parsed = parsePosixEnvExpansion(inner);
      if (parsed) {
        const defVal = parsed.defaultValue.trim();
        return defVal === "" || isSafeReferenceValue(defVal, depth + 1);
      }
      return false;
    }
  }

  const lower = trimmed.toLowerCase();
  if (PLACEHOLDER_TOKENS.has(lower)) return true;
  if (/^<[^>]+>$/.test(trimmed)) return true;
  return false;
}

/** 判断敏感键的值是否安全（安全引用、带 Bearer/Basic 前缀的安全引用或空/布尔字面量；绝不豁免纯数字口令）。 */
function isSafeSecretFieldValue(raw: string): boolean {
  if (isNullOrBoolLiteral(raw) || isSafeReferenceValue(raw)) return true;
  const unquoted = stripSurroundingQuotes(raw);
  const schemeMatch = unquoted.match(/^(?:bearer|basic)\s+([\s\S]+)$/i);
  if (schemeMatch) {
    const token = readTokenOrBracedRef(schemeMatch[1]);
    return token === schemeMatch[1].trim() && isSafeReferenceValue(token);
  }
  return false;
}

/**
 * 递归检查 `${...}` 展开中是否携带不安全的明文默认值：
 * 只要某层变量名命中 `isSecretKey` 或其父层涉及敏感引用且默认值非安全引用，即判定为穿透风险。
 */
function hasUnsafeEnvDefaultInternal(raw: string, forceCheck: boolean, depth: number): boolean {
  if (depth > 5) return false;
  const exprs = extractDollarBracedExpressions(raw);
  for (const expr of exprs) {
    const parsed = parsePosixEnvExpansion(expr.inner);
    if (!parsed) continue;
    const defVal = parsed.defaultValue.trim();
    const isSensitiveVar = forceCheck || isSecretKey(parsed.varName);
    if (!defVal) continue;
    // 若默认值本身是纯变量引用（如 `${BACKUP_KEY}`），安全
    if (isSafeReferenceValue(defVal, depth + 1)) continue;
    // 若默认值包含嵌套 `${...}`，递归检查其内部
    if (defVal.includes("${")) {
      if (hasUnsafeEnvDefaultInternal(defVal, isSensitiveVar, depth + 1)) {
        return true;
      }
      // 剥离内部嵌套表达式后若仍残留非空白明文字符且处于敏感变量上下文，拦截
      if (isSensitiveVar) {
        return true;
      }
      continue;
    }
    if (isSensitiveVar) {
      return true;
    }
  }
  return false;
}

function hasUnsafeEnvDefault(raw: string): boolean {
  return hasUnsafeEnvDefaultInternal(raw, false, 0);
}

/** 检测文本中是否嵌入含 userinfo 口令的连接串或 URL（如 `postgres://user:pass@host`）。 */
export function containsUserinfoPassword(raw: string): boolean {
  let rest = raw;
  while (true) {
    const pos = rest.indexOf("://");
    if (pos < 0) return false;
    const after = rest.slice(pos + 3);
    const match = after.search(/[/?#\s"'')>]/);
    const authority = match >= 0 ? after.slice(0, match) : after;
    const atIdx = authority.lastIndexOf("@");
    if (atIdx >= 0) {
      const userinfo = authority.slice(0, atIdx);
      if (userinfo.includes(":")) {
        const passPart = userinfo.slice(userinfo.indexOf(":") + 1);
        if (!isSafeReferenceValue(passPart)) {
          return true;
        }
      }
    }
    rest = after;
  }
}

/** 判断 token 是否符合真实 Base64 Basic 凭据特征（避免误拦 "Basic workflow" / "basic summary"）。 */
function looksLikeBase64BasicCred(token: string): boolean {
  if (token.length < 12) return false;
  if (!/^[A-Za-z0-9+/=]+$/.test(token)) return false;
  if (token.includes("=")) return true;
  let classes = 0;
  if (/[a-z]/.test(token)) classes += 1;
  if (/[A-Z]/.test(token)) classes += 1;
  if (/[0-9]/.test(token)) classes += 1;
  if (/[+/]/.test(token)) classes += 1;
  if (classes >= 3) return true;
  // 兼容纯浏览器/Node 环境安全解码检查是否形如 `user:pass`
  if (token.length % 4 === 0 && typeof atob === "function") {
    try {
      const decoded = atob(token);
      if (decoded.includes(":") && /^[\x20-\x7e]+$/.test(decoded)) {
        return true;
      }
    } catch {
      // 非合法 base64，忽略
    }
  }
  return false;
}

/** 边界安全检查文本中任意位置的 `Bearer <token>` 或 `Basic <token>` 凭据。 */
function hasAuthSchemeSecret(
  raw: string,
  scheme: "bearer" | "basic",
  allowEnvRef = false,
  requireBase64ForBasic = false
): boolean {
  const lower = raw.toLowerCase();
  const mark = `${scheme} `;
  let from = 0;
  while (true) {
    const pos = lower.indexOf(mark, from);
    if (pos < 0) return false;
    from = pos + 1;
    const prevOk = pos === 0 || (!isAsciiAlnum(lower[pos - 1]) && lower[pos - 1] !== "_");
    if (!prevOk) continue;
    const tail = raw.slice(pos + mark.length);
    const token = readTokenOrBracedRef(tail);
    if (token.length < 4) continue;
    if (allowEnvRef && isSafeReferenceValue(token)) continue;
    if (scheme === "basic" && requireBase64ForBasic && !looksLikeBase64BasicCred(token)) {
      continue;
    }
    return true;
  }
}

/** 边界安全检查小写文本任意位置的常见令牌前缀（防 `ask-` 短词首命中绕过）。 */
function hasTokenPrefix(lower: string): boolean {
  for (const pat of TOKEN_PATTERNS) {
    let from = 0;
    while (true) {
      const pos = lower.indexOf(pat, from);
      if (pos < 0) break;
      from = pos + 1;
      const prevOk = pos === 0 || !isAsciiAlnum(lower[pos - 1]);
      if (!prevOk) continue;
      const tail = lower.slice(pos + pat.length);
      const match = tail.match(/^[a-z0-9_\-]+/);
      if ((match?.[0].length ?? 0) >= 6) {
        return true;
      }
    }
  }
  return false;
}

/** 边界安全检查文本中是否嵌入敏感 HTTP 头（完整捕获 `Authorization: Bearer ${...}` 等嵌套引用）。 */
function hasEmbeddedSecretHeader(raw: string, allowEnvRef = false): boolean {
  const lower = raw.toLowerCase();
  for (const name of SECRET_HEADER_MARKS) {
    const mark = `${name}:`;
    let from = 0;
    while (true) {
      const pos = lower.indexOf(mark, from);
      if (pos < 0) break;
      from = pos + 1;
      const prevOk = pos === 0 || !isAsciiAlnum(lower[pos - 1]);
      if (!prevOk) continue;
      if (!allowEnvRef) return true;
      const tail = raw.slice(pos + mark.length).trimStart();
      if (!tail) continue;
      // 若为引号包裹头值，剥离引号后检查内部完整值；否则按方案或单令牌配对提取
      let headerVal = "";
      if (tail.startsWith("\"") || tail.startsWith("'")) {
        const quote = tail[0];
        const endIdx = tail.indexOf(quote, 1);
        headerVal = endIdx > 0 ? tail.slice(1, endIdx).trim() : tail.slice(1).trim();
      } else {
        const schemeMatch = tail.match(/^(bearer|basic|token)\s+([\s\S]+)$/i);
        if (schemeMatch) {
          const schemeToken = readTokenOrBracedRef(schemeMatch[2]);
          if (schemeToken && !isSafeReferenceValue(schemeToken)) {
            return true;
          }
          continue;
        }
        headerVal = readTokenOrBracedRef(tail);
      }
      if (!headerVal) continue;
      const innerScheme = headerVal.match(/^(?:bearer|basic|token)\s+([\s\S]+)$/i);
      const checkVal = innerScheme ? readTokenOrBracedRef(innerScheme[1]) : headerVal;
      if (!isSafeReferenceValue(checkVal)) {
        return true;
      }
    }
  }
  return false;
}

/** 检查文本中是否嵌入三段 base64url JWT。 */
function hasEmbeddedJwt(value: string): boolean {
  return value.split(/[\s=:"'`,;()[\]]+/).some((tok) => isJwtToken(tok));
}

/** 扫描行内 flow mapping / JSON 片段中的 `"key": "val"` / `'key': 'val'` / `key: val` 敏感项。 */
function scanInlineKeyValues(line: string, lineNo: number, findings: Set<string>): void {
  // 1. 匹配 YAML flow mapping / JSON 对象 `{ ... }`；显式排除 `${VAR:-default}`（禁用 lookbehind 兼容 macOS 11）
  const flowBlockRe = /\{([^{}]*)\}/g;
  let blockMatch: RegExpExecArray | null;
  while ((blockMatch = flowBlockRe.exec(line)) !== null) {
    if (blockMatch.index > 0 && line[blockMatch.index - 1] === "$") {
      continue;
    }
    const inner = blockMatch[1];
    const pairRe = /(?:"([^"]+)"|'([^']+)'|([A-Za-z_][A-Za-z0-9_.\-]*))\s*:\s*("[^"]*"|'[^']*'|[^,}]+)/g;
    let pm: RegExpExecArray | null;
    while ((pm = pairRe.exec(inner)) !== null) {
      const key = pm[1] ?? pm[2] ?? pm[3] ?? "";
      const val = (pm[4] ?? "").trim();
      if (isSecretKey(key) && val && !isSafeSecretFieldValue(val)) {
        findings.add(`第 ${lineNo} 行：内嵌映射 ${key} 包含明文值`);
      }
    }
  }

  // 2. 匹配任意位置出现的引号键敏感赋值（如 JSON 字符串或行内 `"api_key": "..."`）
  const quotedKvRe = /(?:"([A-Za-z_][A-Za-z0-9_.\-]*)"|'([A-Za-z_][A-Za-z0-9_.\-]*)')\s*:\s*("[^"]*"|'[^']*'|[^\s,}\]]+)/g;
  let qm: RegExpExecArray | null;
  while ((qm = quotedKvRe.exec(line)) !== null) {
    const key = qm[1] ?? qm[2] ?? "";
    const val = (qm[3] ?? "").trim();
    if (isSecretKey(key) && val && !isSafeSecretFieldValue(val)) {
      findings.add(`第 ${lineNo} 行：${key} 包含明文值`);
    }
  }
}

/**
 * 判断字符串值是否包含 `vault:` 引用、密钥掩码、PEM/PGP 私钥、JWT、含口令连接串、
 * 敏感头、明文令牌前缀、真实 Base64 Basic 凭据或 `${VAR:-<明文>}` 穿透。
 * （用于智能体 `env` / `hooks` 严苛剥离——即使 `vault:` 引用也不得跨机推送。）
 */
export function isSecretString(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed) return false;
  const lower = trimmed.toLowerCase();
  if (
    lower.includes(VAULT_SECRET_PREFIX) ||
    trimmed === SECRET_MASK ||
    PEM_BEGIN_RE.test(trimmed) ||
    trimmed.includes("-----BEGIN ") ||
    hasUnsafeEnvDefault(trimmed) ||
    containsUserinfoPassword(trimmed) ||
    hasEmbeddedSecretHeader(trimmed, false) ||
    hasAuthSchemeSecret(trimmed, "bearer", false) ||
    hasAuthSchemeSecret(trimmed, "basic", false, true) ||
    hasTokenPrefix(lower) ||
    hasEmbeddedJwt(trimmed)
  ) {
    return true;
  }
  return TOKEN_PATTERNS.some((p) => lower.startsWith(p));
}

/** 仅在明确凭据类 CLI 命令上下文中校验短选项口令（防误杀 `mkdir -p` / `find -print` / `cp -a` / `ssh -p 2222` / `pytest -k`）。 */
function segmentHasCliSecretShortFlag(segment: string): boolean {
  const trimmed = segment.trim();
  if (!trimmed) return false;
  // 提取命令名（跳过前置 env 赋值如 `FOO=1 mysql ...` 或路径 `/usr/bin/mysql`）
  const tokens = trimmed.match(/(?:"[^"]*"|'[^']*'|[^\s]+)/g) ?? [];
  let cmdIdx = 0;
  while (cmdIdx < tokens.length && /^[A-Za-z_][A-Za-z0-9_]*=/.test(tokens[cmdIdx])) {
    cmdIdx += 1;
  }
  const rawCmd = tokens[cmdIdx] ?? "";
  const binName = rawCmd.split("/").pop()?.toLowerCase() ?? "";
  const args = tokens.slice(cmdIdx + 1);

  if (
    binName === "mysql" ||
    binName === "mysqldump" ||
    binName === "mariadb" ||
    binName === "mysqladmin"
  ) {
    for (let i = 0; i < args.length; i += 1) {
      const a = args[i];
      if (a === "-p" && i + 1 < args.length) {
        const nextVal = stripSurroundingQuotes(args[i + 1]);
        if (nextVal && !isSafeReferenceValue(nextVal)) return true;
      } else if (a.startsWith("-p") && a.length > 2) {
        const inlineVal = stripSurroundingQuotes(a.slice(2));
        if (inlineVal && !isSafeReferenceValue(inlineVal)) return true;
      }
    }
  }

  if (binName === "redis-cli") {
    for (let i = 0; i < args.length; i += 1) {
      const a = args[i];
      if (a === "-a" && i + 1 < args.length) {
        const nextVal = stripSurroundingQuotes(args[i + 1]);
        if (nextVal && !isSafeReferenceValue(nextVal)) return true;
      } else if (a.startsWith("-a") && a.length > 2) {
        const inlineVal = stripSurroundingQuotes(a.slice(2));
        if (inlineVal && !isSafeReferenceValue(inlineVal)) return true;
      }
    }
  }

  if (binName === "curl" || binName === "wget") {
    for (let i = 0; i < args.length; i += 1) {
      const a = args[i];
      if (a === "-u" && i + 1 < args.length) {
        const userPass = stripSurroundingQuotes(args[i + 1]);
        if (userPass.includes(":")) {
          const passPart = userPass.slice(userPass.indexOf(":") + 1);
          if (passPart && !isSafeReferenceValue(passPart)) return true;
        }
      } else if (a.startsWith("-u") && a.length > 2) {
        const userPass = stripSurroundingQuotes(a.slice(2));
        if (userPass.includes(":")) {
          const passPart = userPass.slice(userPass.indexOf(":") + 1);
          if (passPart && !isSafeReferenceValue(passPart)) return true;
        }
      } else if ((a === "-H" || a === "--header") && i + 1 < args.length) {
        const headerText = stripSurroundingQuotes(args[i + 1]);
        if (hasEmbeddedSecretHeader(headerText, true)) return true;
      }
    }
  }

  return false;
}

/** 判断单条 Hook 命令是否包含敏感凭据、命令级短选项口令、引号键值或环境变量赋值（放行 `Bearer ${API_TOKEN}` 安全引用）。 */
function hookContainsSecret(hook: AgentHookConfig): boolean {
  const cmd = hook.command ?? "";
  const lower = cmd.toLowerCase();
  if (
    lower.includes(VAULT_SECRET_PREFIX) ||
    cmd.includes(SECRET_MASK) ||
    PEM_BEGIN_RE.test(cmd) ||
    cmd.includes("-----BEGIN ") ||
    hasUnsafeEnvDefault(cmd) ||
    containsUserinfoPassword(cmd) ||
    hasEmbeddedSecretHeader(cmd, true) ||
    hasAuthSchemeSecret(cmd, "bearer", true, false) ||
    hasAuthSchemeSecret(cmd, "basic", true, true) ||
    hasTokenPrefix(lower) ||
    hasEmbeddedJwt(cmd)
  ) {
    return true;
  }

  // 1. 环境变量/内联赋值（放宽边界至引号、括号、分隔符）
  const assignRe = /(?:^|[\s;&|"'(\[])(?:export\s+|set\s+)?([A-Za-z_][A-Za-z0-9_.\-]*)\s*=\s*("[^"]*"|'[^']*'|[^\s;&|)\]]+)/g;
  let m: RegExpExecArray | null;
  while ((m = assignRe.exec(cmd)) !== null) {
    const key = m[1];
    const val = stripSurroundingQuotes(m[2]);
    if (isSecretKey(key) && val && !isSafeReferenceValue(val)) {
      return true;
    }
    if (isSecretString(val)) {
      return true;
    }
  }

  // 2. 长选项 `--api-key xxx` / `--token=xxx`
  const longFlagRe = /(?:^|[\s;&|"'(\[])--([A-Za-z0-9_\-]+)(?:=|\s+)("[^"]*"|'[^']*'|[^\s;&|)\]]+)/g;
  while ((m = longFlagRe.exec(cmd)) !== null) {
    const key = m[1];
    const val = stripSurroundingQuotes(m[2]);
    if (isSecretKey(key) && val && !isSafeReferenceValue(val)) {
      return true;
    }
  }

  // 3. 按命令段精确检查凭据命令的短选项口令（杜绝误杀 mkdir -p / find -print / ssh -p 2222 / pytest -k）
  const segments = cmd.split(/&&|\|\||[;|]/);
  for (const seg of segments) {
    if (segmentHasCliSecretShortFlag(seg)) {
      return true;
    }
  }

  // 4. 引号内嵌键值（如 JSON 字符串 `-d '{"api_key":"real"}'`）
  const inlineFindings = new Set<string>();
  scanInlineKeyValues(cmd, 1, inlineFindings);
  if (inlineFindings.size > 0) return true;

  return false;
}

export interface SanitizedAgentResult {
  sanitized: AgentProfileInput;
  skippedSecretFields: string[];
}

/**
 * 跨机推送智能体前的脱敏处理：
 * - 剥离所有命中敏感键名或敏感值特征的 `env` 项（含 `vault:` 引用与明文密钥）；
 * - 剥离命令行中携带敏感凭据的 `hooks` 条目；
 * - 返回脱敏后的 `AgentProfileInput` 与被剥离字段清单。
 */
export function sanitizeAgentForRemotePush(agent: AgentProfileInput): SanitizedAgentResult {
  const skippedSecretFields: string[] = [];
  const nextEnv: Record<string, string> = {};

  for (const [k, v] of Object.entries(agent.env ?? {})) {
    const strVal = typeof v === "string" ? v : String(v ?? "");
    if (isSecretKey(k) || isSecretString(strVal)) {
      skippedSecretFields.push(`env.${k}`);
      continue;
    }
    nextEnv[k] = strVal;
  }

  const nextHooks: AgentHookConfig[] = [];
  for (const hook of agent.hooks ?? []) {
    if (hookContainsSecret(hook)) {
      skippedSecretFields.push(`hooks.${hook.id || hook.event}`);
      continue;
    }
    nextHooks.push(hook);
  }

  return {
    sanitized: {
      ...agent,
      env: nextEnv,
      hooks: nextHooks,
    },
    skippedSecretFields,
  };
}

/** 判断 YAML 值是否为块标量指示符（支持 `|`/`|-`/`|+`/`|2-`/`|+2`/`>`/`>-`/`>+`/`>-2` 等）。 */
function isYamlBlockScalarIndicator(val: string): boolean {
  return /^[|>](?:[0-9]+[+-]?|[+-][0-9]*)?$/.test(val.trim());
}

/** 检测单行文本本身是否包含直接明文凭据特征（不涉及键名判断）。 */
function checkDirectLineSecretFeatures(
  trimmed: string,
  lineNo: number,
  findings: Set<string>
): void {
  const lower = trimmed.toLowerCase();
  if (hasTokenPrefix(lower)) {
    findings.add(`第 ${lineNo} 行：疑似明文令牌前缀`);
  }
  if (hasEmbeddedJwt(trimmed)) {
    findings.add(`第 ${lineNo} 行：疑似明文 JWT 令牌`);
  }
  if (containsUserinfoPassword(trimmed)) {
    findings.add(`第 ${lineNo} 行：连接串含明文口令`);
  }
  if (hasAuthSchemeSecret(trimmed, "bearer", true, false)) {
    findings.add(`第 ${lineNo} 行：疑似明文 Bearer 凭据`);
  }
  if (hasAuthSchemeSecret(trimmed, "basic", true, true)) {
    findings.add(`第 ${lineNo} 行：疑似明文 Basic 凭据`);
  }
  if (hasEmbeddedSecretHeader(trimmed, true)) {
    findings.add(`第 ${lineNo} 行：疑似嵌入明文敏感 HTTP 头`);
  }
  if (hasUnsafeEnvDefault(trimmed)) {
    findings.add(`第 ${lineNo} 行：环境变量引用含疑似明文默认值`);
  }
}

/**
 * 扫描工作流 YAML 是否包含明文凭据：
 * - 检测多行/单行 PEM 与 PGP 私钥块、三段 JWT、含口令连接串、非占位符 Bearer / Base64 Basic / 令牌前缀；
 * - 检测嵌入敏感 HTTP 头（完整放行 `Authorization: Bearer ${API_TOKEN}`）；
 * - 检测 YAML 敏感键直接赋值（含引号键、flow mapping / JSON 内嵌键、多行块标量及嵌套子块）；
 * - 放行结构化配置子块（如 `auth:\n  mode: oauth2`、`webhook:\n  events:\n    - flow.completed`）
 *   及非敏感预算/键名字段；
 * - 严格拦截 `${VAR:-RealPass}` / `${VAR-RealPass}` / 嵌套 `${LOG:-${API_KEY:-Real}}` 穿透；
 * - 返回命中的敏感项描述列表（不含原始明文密钥值，防二次泄露）。
 */
export function detectPlaintextSecretsInYaml(yamlText: string): string[] {
  const findings = new Set<string>();
  const lines = yamlText.split(/\r?\n/);

  let inPemBlock = false;
  let pendingSecretBlock: {
    key: string;
    baseIndent: number;
    allowSubKeys: boolean;
    activeSubKey: {
      key: string;
      indent: number;
      isSecret: boolean;
      isBlockScalar: boolean;
      fromListItem: boolean;
    } | null;
  } | null = null;

  for (let i = 0; i < lines.length; i += 1) {
    const lineNo = i + 1;
    const raw = lines[i];
    const trimmed = raw.trim();
    const indent = raw.match(/^\s*/)?.[0].length ?? 0;
    const lower = trimmed.toLowerCase();

    // PEM / PGP 私钥块检测（含单行与多行块）
    if (PEM_BEGIN_RE.test(trimmed)) {
      findings.add(`第 ${lineNo} 行：PEM/PGP 私钥块`);
      if (!PEM_END_RE.test(trimmed)) {
        inPemBlock = true;
      }
      continue;
    }
    if (inPemBlock) {
      if (PEM_END_RE.test(trimmed)) {
        inPemBlock = false;
      }
      continue;
    }

    // 退出已结束的敏感多行块状态
    if (pendingSecretBlock && trimmed && indent <= pendingSecretBlock.baseIndent) {
      pendingSecretBlock = null;
    }

    if (!trimmed) continue;

    if (trimmed.startsWith("#")) {
      if (hasTokenPrefix(lower) || hasEmbeddedJwt(trimmed) || containsUserinfoPassword(trimmed)) {
        findings.add(`第 ${lineNo} 行：注释内疑似明文凭据`);
      }
      continue;
    }

    const strippedLine = stripYamlInlineComment(trimmed);

    // 处于敏感键多行块标量或空值缩进子块内
    if (pendingSecretBlock && indent > pendingSecretBlock.baseIndent) {
      if (!pendingSecretBlock.allowSubKeys) {
        // 明确为 `|` / `>` 块标量：整行按敏感值严格校验
        if (strippedLine && !isSafeSecretFieldValue(strippedLine)) {
          findings.add(`第 ${lineNo} 行：${pendingSecretBlock.key} 多行值包含疑似明文内容`);
        }
        continue;
      }

      // 缩进回退至最近子键同级或更外层时清空子键上下文（兼容紧凑序列 `events:\n- item` 同列写法）
      if (pendingSecretBlock.activeSubKey && indent <= pendingSecretBlock.activeSubKey.indent) {
        const keepCompactListSubKey =
          !pendingSecretBlock.activeSubKey.fromListItem &&
          !pendingSecretBlock.activeSubKey.isBlockScalar &&
          indent === pendingSecretBlock.activeSubKey.indent &&
          strippedLine.startsWith("- ");
        if (!keepCompactListSubKey) {
          pendingSecretBlock.activeSubKey = null;
        }
      }

      // 若当前正处于某个子键的块标量文本内部（如 `webhook:\n  description: |\n    send workflow event`）
      if (
        pendingSecretBlock.activeSubKey?.isBlockScalar &&
        indent > pendingSecretBlock.activeSubKey.indent
      ) {
        checkDirectLineSecretFeatures(strippedLine, lineNo, findings);
        scanInlineKeyValues(strippedLine, lineNo, findings);
        if (
          pendingSecretBlock.activeSubKey.isSecret &&
          strippedLine &&
          !isSafeSecretFieldValue(strippedLine)
        ) {
          findings.add(
            `第 ${lineNo} 行：${pendingSecretBlock.key}.${pendingSecretBlock.activeSubKey.key} 多行值包含疑似明文内容`
          );
        }
        continue;
      }

      // 空值后缩进子块：按结构化对象/列表规则校验
      if (strippedLine.startsWith("- ")) {
        const listVal = stripYamlInlineComment(strippedLine.slice(2)).trim();
        checkDirectLineSecretFeatures(listVal, lineNo, findings);
        scanInlineKeyValues(listVal, lineNo, findings);
        const listKv = listVal.match(
          /^(?:"([^"]+)"|'([^']+)'|([A-Za-z_][A-Za-z0-9_.\-]*))\s*:\s*(.*)$/
        );
        if (listKv) {
          const itemKey = listKv[1] ?? listKv[2] ?? listKv[3] ?? "";
          const itemVal = stripYamlInlineComment(listKv[4] ?? "");
          const itemIsSecret = isSecretKey(itemKey);
          // 记录 list 项键名实际起始列（如 `    - description: |` 记为 6），避免同级 `secret:` 被误当作块正文
          const listPrefixMatch = /^-\s+/.exec(strippedLine);
          const keyIndent = indent + (listPrefixMatch ? listPrefixMatch[0].length : 2);
          pendingSecretBlock.activeSubKey = {
            key: itemKey,
            indent: keyIndent,
            isSecret: itemIsSecret,
            isBlockScalar: isYamlBlockScalarIndicator(itemVal),
            fromListItem: true,
          };
          if (
            itemIsSecret &&
            itemVal &&
            !isYamlBlockScalarIndicator(itemVal) &&
            !(itemVal.startsWith("{") && itemVal.endsWith("}")) &&
            !isSafeSecretFieldValue(itemVal)
          ) {
            findings.add(`第 ${lineNo} 行：${pendingSecretBlock.key}.${itemKey} 包含明文值`);
          }
        } else {
          // 纯标量列表项：直接挂在敏感父键或敏感子键下时严格拦截，仅在非敏感子键（如 events）下放行普通枚举
          const subCtx = pendingSecretBlock.activeSubKey;
          if ((!subCtx || subCtx.isSecret) && listVal && !isSafeSecretFieldValue(listVal)) {
            const label = subCtx
              ? `${pendingSecretBlock.key}.${subCtx.key}`
              : pendingSecretBlock.key;
            findings.add(`第 ${lineNo} 行：${label} 列表项包含明文值`);
          }
        }
        continue;
      }
      const subKv = strippedLine.match(
        /^(?:"([^"]+)"|'([^']+)'|([A-Za-z_][A-Za-z0-9_.\-]*))\s*:\s*(.*)$/
      );
      if (subKv) {
        const subKey = subKv[1] ?? subKv[2] ?? subKv[3] ?? "";
        const subVal = stripYamlInlineComment(subKv[4] ?? "");
        const subIsSecret = isSecretKey(subKey);
        checkDirectLineSecretFeatures(strippedLine, lineNo, findings);
        scanInlineKeyValues(strippedLine, lineNo, findings);
        pendingSecretBlock.activeSubKey = {
          key: subKey,
          indent,
          isSecret: subIsSecret,
          isBlockScalar: isYamlBlockScalarIndicator(subVal),
          fromListItem: false,
        };
        if (
          subIsSecret &&
          subVal &&
          !isYamlBlockScalarIndicator(subVal) &&
          !(subVal.startsWith("{") && subVal.endsWith("}")) &&
          !isSafeSecretFieldValue(subVal)
        ) {
          findings.add(`第 ${lineNo} 行：${pendingSecretBlock.key}.${subKey} 包含明文值`);
        }
        continue;
      }
      // 既非子键也非列表项的折行纯值（如 `api_key:\n  ${MY_KEY} # from env` 或 `api_key:\n  raw_secret`）
      if (strippedLine && !isSafeSecretFieldValue(strippedLine)) {
        findings.add(`第 ${lineNo} 行：${pendingSecretBlock.key} 多行值包含疑似明文内容`);
      }
      continue;
    }

    // 1. 直接令牌形态与认证头检查
    checkDirectLineSecretFeatures(strippedLine, lineNo, findings);

    // 2. 扫描 flow mapping `{ ... }` 与引号内嵌 JSON 键值对
    scanInlineKeyValues(strippedLine, lineNo, findings);

    // 3. 检查 YAML 键值映射（支持裸键、单双引号键、块标量、空值接缩进子块）
    const kvMatch = strippedLine.match(
      /^(?:-\s+)?(?:"([^"]+)"|'([^']+)'|([A-Za-z_][A-Za-z0-9_.\-]*))\s*:\s*(.*)$/
    );
    if (kvMatch) {
      const key = kvMatch[1] ?? kvMatch[2] ?? kvMatch[3] ?? "";
      const val = stripYamlInlineComment(kvMatch[4] ?? "");

      if (isSecretKey(key)) {
        if (!val || isYamlBlockScalarIndicator(val)) {
          pendingSecretBlock = {
            key,
            baseIndent: indent,
            allowSubKeys: !val,
            activeSubKey: null,
          };
          continue;
        }
        if (val.startsWith("{") && val.endsWith("}")) {
          continue;
        }
        if (!isSafeSecretFieldValue(val)) {
          findings.add(`第 ${lineNo} 行：${key} 包含明文值`);
        }
      }
    }

    // 4. 检查内联环境变量赋值（如 `export OPENAI_API_KEY=xxx` 或 `TOKEN=xxx`）
    const assignRe = /(?:^|[\s;&|"'(\[])(?:export\s+|set\s+)?([A-Za-z_][A-Za-z0-9_.\-]*)\s*=\s*("[^"]*"|'[^']*'|[^\s;&|)\]]+)/g;
    let m: RegExpExecArray | null;
    while ((m = assignRe.exec(strippedLine)) !== null) {
      const key = m[1];
      const val = stripSurroundingQuotes(m[2]);
      if (isSecretKey(key) && val && !isSafeSecretFieldValue(val)) {
        findings.add(`第 ${lineNo} 行：${key} 含明文赋值`);
      }
    }
  }

  return Array.from(findings);
}

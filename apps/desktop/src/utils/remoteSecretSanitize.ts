/**
 * 跨机推送智能体与工作流 YAML 时的前端凭据脱敏与明文密钥检测工具。
 *
 * 与 Rust 端 `apps/desktop/src-tauri/src/commands.rs` 的敏感键名、敏感头、
 * JWT、含口令连接串、Bearer、令牌前缀及 PEM 私钥块检测规则保持 1:1 对齐，
 * 杜绝明文凭据或本机 `vault:` 引用经跨机推送泄露到远端。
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

const SECRET_HEADER_MARKS = [
  "authorization:",
  "proxy-authorization:",
  "x-api-key:",
  "api-key:",
  "cookie:",
  "set-cookie:",
  "x-auth-token:",
  "x-access-token:",
  "x-amz-security-token:",
  "private-token:",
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

const SECRET_STRING_PREFIXES = [...TOKEN_PATTERNS, "bearer ", "basic "];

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

function isAsciiAlnum(ch: string): boolean {
  const code = ch.charCodeAt(0);
  return (
    (code >= 48 && code <= 57) ||
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122)
  );
}

/** 判断配置键名是否属于敏感凭据字段（与 Rust `is_secret_key` 对齐）。 */
export function isSecretKey(rawKey: string): boolean {
  const lower = rawKey.trim().toLowerCase();
  if (!lower) return false;
  if (SECRET_KEY_SUBSTRINGS.some((pat) => lower.includes(pat))) {
    return true;
  }
  return lower.split(/[_.\-]/).some((seg) => SECRET_KEY_SEGMENTS.has(seg));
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

/** 判断值是否为安全的环境变量引用或 `vault:` 占位引用。 */
function isSafeReferenceValue(raw: string): boolean {
  const trimmed = raw.trim().replace(/^["']|["']$/g, "");
  if (!trimmed) return true;
  if (trimmed.toLowerCase().startsWith(VAULT_SECRET_PREFIX)) return true;
  // 纯环境变量引用：${VAR} 或 $VAR（允许多个引用与简单分隔符组合，但不得含额外字面口令）
  if (/^\$\{[A-Za-z_][A-Za-z0-9_]*(:-[^}]*)?\}$/.test(trimmed)) return true;
  if (/^\$[A-Za-z_][A-Za-z0-9_]*$/.test(trimmed)) return true;
  if (/^env:[A-Za-z_][A-Za-z0-9_]*$/i.test(trimmed)) return true;
  const lower = trimmed.toLowerCase();
  if (PLACEHOLDER_TOKENS.has(lower)) return true;
  if (/^<[^>]+>$/.test(trimmed)) return true;
  return false;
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
        // 若口令部分是 `${VAR}` 或 `$VAR` 引用则允许放行
        if (!isSafeReferenceValue(passPart)) {
          return true;
        }
      }
    }
    rest = after;
  }
}

/** 边界安全检查小写文本任意位置的 `bearer <token>`。 */
function hasBearerSecret(lower: string, allowEnvRef = false): boolean {
  let from = 0;
  while (true) {
    const pos = lower.indexOf("bearer ", from);
    if (pos < 0) return false;
    from = pos + 1;
    const prevOk = pos === 0 || (!isAsciiAlnum(lower[pos - 1]) && lower[pos - 1] !== "_");
    if (!prevOk) continue;
    const tail = lower.slice(pos + "bearer ".length).trimStart();
    const tokenMatch = tail.match(/^[^\s"'`,;]+/);
    const token = tokenMatch?.[0] ?? "";
    if (token.length < 6) continue;
    if (allowEnvRef && isSafeReferenceValue(token)) continue;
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

/** 边界安全检查小写文本是否嵌入敏感 HTTP 头。 */
function hasEmbeddedSecretHeader(lower: string): boolean {
  for (const mark of SECRET_HEADER_MARKS) {
    let from = 0;
    while (true) {
      const pos = lower.indexOf(mark, from);
      if (pos < 0) break;
      from = pos + 1;
      const prevOk = pos === 0 || !isAsciiAlnum(lower[pos - 1]);
      if (!prevOk) continue;
      return true;
    }
  }
  return false;
}

/** 检查文本中是否嵌入三段 base64url JWT。 */
function hasEmbeddedJwt(value: string): boolean {
  return value.split(/[\s=:"'`,;()[\]]+/).some((tok) => isJwtToken(tok));
}

/**
 * 判断字符串值是否包含 `vault:` 引用、密钥掩码、PEM 私钥、JWT、含口令连接串、敏感头或明文令牌前缀。
 * （用于智能体 `env` / `hooks` 严苛剥离——即使 `vault:` 引用也不得跨机推送。）
 */
export function isSecretString(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed) return false;
  const lower = trimmed.toLowerCase();
  if (
    lower.includes(VAULT_SECRET_PREFIX) ||
    trimmed === SECRET_MASK ||
    trimmed.includes("-----BEGIN ") ||
    containsUserinfoPassword(trimmed) ||
    hasEmbeddedSecretHeader(lower) ||
    hasBearerSecret(lower, false) ||
    hasTokenPrefix(lower) ||
    hasEmbeddedJwt(trimmed)
  ) {
    return true;
  }
  return SECRET_STRING_PREFIXES.some((p) => lower.startsWith(p));
}

/** 判断单条 Hook 命令是否包含敏感凭据或敏感参数赋值。 */
function hookContainsSecret(hook: AgentHookConfig): boolean {
  const cmd = hook.command ?? "";
  if (isSecretString(cmd)) return true;
  // 检测常见 `--token=xxx` / `API_KEY=xxx` / `-H "Authorization: ..."`
  const assignRe = /(?:^|\s)(?:export\s+|set\s+)?([A-Za-z_][A-Za-z0-9_.\-]*)\s*=\s*("[^"]*"|'[^']*'|[^\s]+)/g;
  let m: RegExpExecArray | null;
  while ((m = assignRe.exec(cmd)) !== null) {
    const key = m[1];
    const val = m[2].replace(/^["']|["']$/g, "");
    if (isSecretKey(key) && val && !isSafeReferenceValue(val)) {
      return true;
    }
    if (isSecretString(val)) {
      return true;
    }
  }
  const flagRe = /(?:^|\s)--([A-Za-z0-9_\-]+)(?:=|\s+)("[^"]*"|'[^']*'|[^\s]+)/g;
  while ((m = flagRe.exec(cmd)) !== null) {
    const key = m[1];
    const val = m[2].replace(/^["']|["']$/g, "");
    if (isSecretKey(key) && val && !isSafeReferenceValue(val)) {
      return true;
    }
  }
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

/**
 * 扫描工作流 YAML 是否包含明文凭据：
 * - 检测多行/单行 PEM 私钥块、三段 JWT、含口令连接串、非占位符 Bearer / 令牌前缀；
 * - 检测 YAML 敏感键直接赋值（如 `api_key:` / `token:` / `webhook:` / `password:`），
 *   自动放行 `${ENV_VAR}`、`$ENV_VAR`、`env:VAR` 与 `vault:` 引用；
 * - 返回命中的敏感项描述列表（不含原始明文密钥值，防二次泄露）。
 */
export function detectPlaintextSecretsInYaml(yamlText: string): string[] {
  const findings = new Set<string>();
  const lines = yamlText.split(/\r?\n/);

  let inPemBlock = false;
  for (let i = 0; i < lines.length; i += 1) {
    const lineNo = i + 1;
    const raw = lines[i];
    const trimmed = raw.trim();
    const lower = trimmed.toLowerCase();

    // 跳过纯注释行（但仍检查注释中意外黏贴的私钥块与令牌前缀）
    if (/-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/.test(trimmed)) {
      inPemBlock = true;
      findings.add(`第 ${lineNo} 行：PEM 私钥块`);
      continue;
    }
    if (inPemBlock) {
      if (/-----END [A-Z0-9 ]*PRIVATE KEY-----/.test(trimmed)) {
        inPemBlock = false;
      }
      continue;
    }

    if (trimmed.startsWith("#")) {
      if (hasTokenPrefix(lower) || hasEmbeddedJwt(trimmed) || containsUserinfoPassword(trimmed)) {
        findings.add(`第 ${lineNo} 行：注释内疑似明文凭据`);
      }
      continue;
    }

    // 1. 直接令牌形态检查（允许 `${ENV}` / `vault:` 出现在 Bearer 后）
    if (hasTokenPrefix(lower)) {
      findings.add(`第 ${lineNo} 行：疑似明文令牌前缀`);
    }
    if (hasEmbeddedJwt(trimmed)) {
      findings.add(`第 ${lineNo} 行：疑似明文 JWT 令牌`);
    }
    if (containsUserinfoPassword(trimmed)) {
      findings.add(`第 ${lineNo} 行：连接串含明文口令`);
    }
    if (hasBearerSecret(lower, true)) {
      findings.add(`第 ${lineNo} 行：疑似明文 Bearer 凭据`);
    }

    // 2. 检查 YAML 键值映射中的敏感键直接赋值（例如 `api_key: "abc123"`、`webhook: https://...`）
    const kvMatch = trimmed.match(/^(?:-\s+)?([A-Za-z_][A-Za-z0-9_.\-]*)\s*:\s*(.+)$/);
    if (kvMatch) {
      const key = kvMatch[1];
      let val = kvMatch[2].trim();
      // 忽略 YAML 块标量标记（内容会在后续行扫描）或空值
      if (val === "|" || val === ">" || val === "|-" || val === ">-" || val === "" || val === "null" || val === "~") {
        continue;
      }
      // 去掉行尾注释（仅当未包裹在引号内）
      if (
        !(
          (val.startsWith("\"") && val.endsWith("\"")) ||
          (val.startsWith("'") && val.endsWith("'"))
        )
      ) {
        const hashIdx = val.indexOf(" #");
        if (hashIdx >= 0) val = val.slice(0, hashIdx).trim();
      }
      const unquoted = val.replace(/^["']|["']$/g, "").trim();
      if (isSecretKey(key) && unquoted && !isSafeReferenceValue(unquoted)) {
        findings.add(`第 ${lineNo} 行：${key} 包含明文值`);
      }
    }

    // 3. 检查内联环境变量赋值（如 `export OPENAI_API_KEY=xxx` 或 `TOKEN=xxx`）
    const assignRe = /(?:^|[\s;&|])(?:export\s+|set\s+)?([A-Za-z_][A-Za-z0-9_.\-]*)\s*=\s*("[^"]*"|'[^']*'|[^\s;&|]+)/g;
    let m: RegExpExecArray | null;
    while ((m = assignRe.exec(trimmed)) !== null) {
      const key = m[1];
      const val = m[2].replace(/^["']|["']$/g, "").trim();
      if (isSecretKey(key) && val && !isSafeReferenceValue(val)) {
        findings.add(`第 ${lineNo} 行：${key} 含明文赋值`);
      }
    }
  }

  return Array.from(findings);
}

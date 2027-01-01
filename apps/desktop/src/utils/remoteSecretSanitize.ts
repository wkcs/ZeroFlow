/**
 * 跨机推送智能体与工作流 YAML 时的前端凭据脱敏与明文密钥检测工具。
 *
 * 与 Rust 端 `apps/desktop/src-tauri/src/commands.rs` 的敏感键名、敏感头、
 * JWT、含口令连接串、Bearer/Basic、令牌前缀及 PEM/PGP 私钥块检测规则保持 1:1 对齐，
 * 并强化对 YAML 多行块标量、折行值、引号键、flow mapping/JSON 内嵌键与 `${VAR:-default}` 穿透的防护。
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

/** 判断字符串是否为纯数字或布尔字面量（防止误拦如 `token_count: 100`、`webhook_enabled: true`）。 */
function isScalarLiteral(raw: string): boolean {
  const unquoted = stripSurroundingQuotes(raw).toLowerCase();
  if (!unquoted) return true;
  if (unquoted === "true" || unquoted === "false" || unquoted === "null" || unquoted === "~") {
    return true;
  }
  return /^-?\d+(?:\.\d+)?$/.test(unquoted);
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
 * 严格防穿透：对于 `${VAR:-default}` 或 `${VAR-default}`，仅当 `default` 为空或本身满足安全引用时放行。
 */
export function isSafeReferenceValue(raw: string, depth = 0): boolean {
  if (depth > 3) return false;
  const trimmed = stripSurroundingQuotes(raw);
  if (!trimmed) return true;
  if (trimmed.toLowerCase().startsWith(VAULT_SECRET_PREFIX)) return true;
  // 纯 `${VAR}` 或 `$VAR` 或 `env:VAR`
  if (/^\$\{[A-Za-z_][A-Za-z0-9_]*\}$/.test(trimmed)) return true;
  if (/^\$[A-Za-z_][A-Za-z0-9_]*$/.test(trimmed)) return true;
  if (/^env:[A-Za-z_][A-Za-z0-9_]*$/i.test(trimmed)) return true;
  // `${VAR:-default}` / `${VAR-default}`：递归校验默认值是否安全
  const defaultMatch = trimmed.match(/^\$\{[A-Za-z_][A-Za-z0-9_]*:-?(.*)\}$/);
  if (defaultMatch) {
    const defVal = defaultMatch[1].trim();
    return defVal === "" || isSafeReferenceValue(defVal, depth + 1);
  }
  const lower = trimmed.toLowerCase();
  if (PLACEHOLDER_TOKENS.has(lower)) return true;
  if (/^<[^>]+>$/.test(trimmed)) return true;
  return false;
}

/** 判断敏感键的值是否安全（安全引用、带 Bearer/Basic 前缀的安全引用或纯数字/布尔标量）。 */
function isSafeSecretFieldValue(raw: string): boolean {
  if (isScalarLiteral(raw) || isSafeReferenceValue(raw)) return true;
  const unquoted = stripSurroundingQuotes(raw);
  const schemeMatch = unquoted.match(/^(?:bearer|basic)\s+(.+)$/i);
  if (schemeMatch) {
    return isSafeReferenceValue(schemeMatch[1].trim());
  }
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
        if (!isSafeReferenceValue(passPart)) {
          return true;
        }
      }
    }
    rest = after;
  }
}

/** 边界安全检查文本中任意位置的 `Bearer <token>` 或 `Basic <token>` 凭据。 */
function hasAuthSchemeSecret(raw: string, scheme: "bearer" | "basic", allowEnvRef = false): boolean {
  const lower = raw.toLowerCase();
  const mark = `${scheme} `;
  let from = 0;
  while (true) {
    const pos = lower.indexOf(mark, from);
    if (pos < 0) return false;
    from = pos + 1;
    const prevOk = pos === 0 || (!isAsciiAlnum(lower[pos - 1]) && lower[pos - 1] !== "_");
    if (!prevOk) continue;
    const tail = raw.slice(pos + mark.length).trimStart();
    // 优先完整捕获 `${VAR}` / `${VAR:-default}`，避免 `}` 被截断导致安全引用误判
    const tokenMatch = tail.match(/^(\$\{[^}]+\}|[^\s"'`,;}\]]+)/);
    const token = tokenMatch?.[1] ?? "";
    if (token.length < 4) continue;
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

/** 边界安全检查文本中是否嵌入敏感 HTTP 头（如 `Authorization: xxx`），可选放行引用值。 */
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
      const tail = raw.slice(pos + mark.length).trim();
      const valMatch = tail.match(/^("[^"]*"|'[^']*'|[^\s,;}\]]+)/);
      const headerVal = stripSurroundingQuotes(valMatch?.[1] ?? "");
      if (!headerVal) continue;
      // 若是 `Bearer xxx` / `Basic xxx`，提取方案后的凭据部分校验
      const schemeMatch = headerVal.match(/^(?:bearer|basic)\s+(.+)$/i);
      const checkVal = schemeMatch ? schemeMatch[1].trim() : headerVal;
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
  // 1. 匹配 YAML flow mapping / JSON 对象 `{ ... }`，排除 `${VAR:-default}` 环境变量展开语法
  const flowBlockRe = /(?<!\$)\{([^{}]*)\}/g;
  let blockMatch: RegExpExecArray | null;
  while ((blockMatch = flowBlockRe.exec(line)) !== null) {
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
 * 检测字符串内是否含有 `${VAR:-<明文默认值>}` 或 `${VAR-<明文默认值>}` 穿透：
 * 仅当变量名自身命中敏感键规则且默认值非安全引用/占位符时判定为风险，避免误拦 `${LOG_LEVEL:-info}`。
 */
function hasUnsafeEnvDefault(raw: string): boolean {
  const re = /\$\{([A-Za-z_][A-Za-z0-9_]*):-?([^}]*)\}/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(raw)) !== null) {
    const varName = m[1];
    const defVal = m[2].trim();
    if (isSecretKey(varName) && defVal && !isSafeReferenceValue(defVal)) {
      return true;
    }
  }
  return false;
}

/**
 * 判断字符串值是否包含 `vault:` 引用、密钥掩码、PEM/PGP 私钥、JWT、含口令连接串、
 * 敏感头、明文令牌前缀或 `${VAR:-<明文>}` 穿透。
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
    hasAuthSchemeSecret(trimmed, "basic", false) ||
    hasTokenPrefix(lower) ||
    hasEmbeddedJwt(trimmed)
  ) {
    return true;
  }
  return SECRET_STRING_PREFIXES.some((p) => lower.startsWith(p));
}

/** 判断单条 Hook 命令是否包含敏感凭据、短选项口令、引号键值或环境变量赋值。 */
function hookContainsSecret(hook: AgentHookConfig): boolean {
  const cmd = hook.command ?? "";
  if (isSecretString(cmd)) return true;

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

  // 3. 常见敏感短选项：`-p<val>` / `-p <val>` / `-k <val>` / `-a <val>` / `-u <user:pass>`
  const shortUserRe = /(?:^|[\s;&|"'(\[])-u(?:\s+|=)?("[^"]*"|'[^']*'|[^\s;&|)\]]+)/g;
  while ((m = shortUserRe.exec(cmd)) !== null) {
    const val = stripSurroundingQuotes(m[1]);
    if (val.includes(":")) {
      const passPart = val.slice(val.indexOf(":") + 1);
      if (passPart && !isSafeReferenceValue(passPart)) {
        return true;
      }
    }
  }
  const shortPassRe = /(?:^|[\s;&|"'(\[])-(?:p|k|a)(?:\s+|=|(?=\S))("[^"]*"|'[^']*'|[^\s;&|)\]]+)/g;
  while ((m = shortPassRe.exec(cmd)) !== null) {
    const val = stripSurroundingQuotes(m[1]);
    // 跳过仅作为无值布尔开关使用的情况（如 `-k` 后紧跟另一个 `-flag` 或 URL/路径）
    if (!val || val.startsWith("-") || val.startsWith("http://") || val.startsWith("https://")) {
      continue;
    }
    if (!isSafeReferenceValue(val)) {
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

/** 判断 YAML 值是否为块标量指示符（`|`, `|-`, `|+`, `>`, `>-`, `>+`, `|2-` 等）。 */
function isYamlBlockScalarIndicator(val: string): boolean {
  return /^[|>][0-9]*[+-]?$/.test(val.trim());
}

/**
 * 扫描工作流 YAML 是否包含明文凭据：
 * - 检测多行/单行 PEM 与 PGP 私钥块、三段 JWT、含口令连接串、非占位符 Bearer / Basic / 令牌前缀；
 * - 检测嵌入敏感 HTTP 头（如 `Authorization:` / `X-Api-Key:` / `Cookie:` 等）；
 * - 检测 YAML 敏感键直接赋值（含引号键、flow mapping / JSON 内嵌键、多行块标量及折行敏感值）；
 * - 自动放行 `${ENV_VAR}`、`$ENV_VAR`、`env:VAR`、`vault:` 与安全默认值的 `${VAR:-placeholder}`，
 *   但拦截 `${VAR:-RealSecret}` 穿透；
 * - 返回命中的敏感项描述列表（不含原始明文密钥值，防二次泄露）。
 */
export function detectPlaintextSecretsInYaml(yamlText: string): string[] {
  const findings = new Set<string>();
  const lines = yamlText.split(/\r?\n/);

  let inPemBlock = false;
  let pendingSecretBlock: { key: string; baseIndent: number; allowSubKeys: boolean } | null = null;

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

    // 若当前处于敏感键对应的多行块标量或折行值内部，检查缩进内容是否含明文
    if (pendingSecretBlock && indent > pendingSecretBlock.baseIndent) {
      const subKv = pendingSecretBlock.allowSubKeys
        ? trimmed.match(/^(?:-\s+)?(?:"([^"]+)"|'([^']+)'|([A-Za-z_][A-Za-z0-9_.\-]*))\s*:\s*(.*)$/)
        : null;
      if (subKv) {
        const subKey = subKv[1] ?? subKv[2] ?? subKv[3] ?? "";
        const subVal = subKv[4].trim();
        if (subVal && !isYamlBlockScalarIndicator(subVal) && !isSafeSecretFieldValue(subVal)) {
          findings.add(`第 ${lineNo} 行：${pendingSecretBlock.key}.${subKey} 包含明文值`);
        }
      } else if (!isSafeSecretFieldValue(trimmed)) {
        findings.add(`第 ${lineNo} 行：${pendingSecretBlock.key} 多行值包含疑似明文内容`);
      }
      continue;
    }

    // 1. 直接令牌形态与认证头检查（允许 `${ENV}` / `vault:` 出现在 Bearer/Basic 或敏感头后）
    if (hasTokenPrefix(lower)) {
      findings.add(`第 ${lineNo} 行：疑似明文令牌前缀`);
    }
    if (hasEmbeddedJwt(trimmed)) {
      findings.add(`第 ${lineNo} 行：疑似明文 JWT 令牌`);
    }
    if (containsUserinfoPassword(trimmed)) {
      findings.add(`第 ${lineNo} 行：连接串含明文口令`);
    }
    if (hasAuthSchemeSecret(trimmed, "bearer", true)) {
      findings.add(`第 ${lineNo} 行：疑似明文 Bearer 凭据`);
    }
    if (hasAuthSchemeSecret(trimmed, "basic", true)) {
      findings.add(`第 ${lineNo} 行：疑似明文 Basic 凭据`);
    }
    if (hasEmbeddedSecretHeader(trimmed, true)) {
      findings.add(`第 ${lineNo} 行：疑似嵌入明文敏感 HTTP 头`);
    }
    if (hasUnsafeEnvDefault(trimmed)) {
      findings.add(`第 ${lineNo} 行：环境变量引用含疑似明文默认值`);
    }

    // 2. 扫描 flow mapping `{ ... }` 与引号内嵌 JSON 键值对
    scanInlineKeyValues(trimmed, lineNo, findings);

    // 3. 检查 YAML 键值映射（支持裸键、单双引号键、块标量、空值接缩进子块）
    const kvMatch = trimmed.match(
      /^(?:-\s+)?(?:"([^"]+)"|'([^']+)'|([A-Za-z_][A-Za-z0-9_.\-]*))\s*:\s*(.*)$/
    );
    if (kvMatch) {
      const key = kvMatch[1] ?? kvMatch[2] ?? kvMatch[3] ?? "";
      let val = (kvMatch[4] ?? "").trim();

      // 去掉未包裹在引号内的行尾注释
      if (
        val &&
        !(
          (val.startsWith("\"") && val.endsWith("\"")) ||
          (val.startsWith("'") && val.endsWith("'"))
        )
      ) {
        const hashIdx = val.indexOf(" #");
        if (hashIdx >= 0) val = val.slice(0, hashIdx).trim();
      }

      if (isSecretKey(key)) {
        if (!val || isYamlBlockScalarIndicator(val)) {
          pendingSecretBlock = {
            key,
            baseIndent: indent,
            allowSubKeys: !val,
          };
          continue;
        }
        // 已由 flow mapping / JSON 检查覆盖的 `{...}` 不再重复报错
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
    while ((m = assignRe.exec(trimmed)) !== null) {
      const key = m[1];
      const val = stripSurroundingQuotes(m[2]);
      if (isSecretKey(key) && val && !isSafeSecretFieldValue(val)) {
        findings.add(`第 ${lineNo} 行：${key} 含明文赋值`);
      }
    }
  }

  return Array.from(findings);
}

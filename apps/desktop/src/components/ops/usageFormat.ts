/**
 * 用量统计视图专用的纯函数格式化与色板映射工具
 * 零外部非标准依赖，严格做空值、NaN、Infinity 与负数边界兜底。
 */

/** 「其他」聚合项及越界索引对应的图表语义色令牌 */
export const OTHER_SERIES_COLOR_VAR = "var(--zf-chart-other)";

/** 8 组多系列图表语义色令牌列表 */
export const CHART_SERIES_COLOR_VARS = [
  "var(--zf-chart-series-1)",
  "var(--zf-chart-series-2)",
  "var(--zf-chart-series-3)",
  "var(--zf-chart-series-4)",
  "var(--zf-chart-series-5)",
  "var(--zf-chart-series-6)",
  "var(--zf-chart-series-7)",
  "var(--zf-chart-series-8)",
] as const;

const EXACT_INT_FORMATTER = new Intl.NumberFormat("en-US", {
  maximumFractionDigits: 0,
});

const WEEKDAYS_CN = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"] as const;

const KIND_DISPLAY_LABELS: Record<string, string> = {
  workflow: "工作流",
  chat: "普通对话",
  assistant: "助手",
  copilot: "编排助手",
  cli_log: "本机 CLI 日志",
};

/** 去除小数点后冗余的零与孤立小数点（如 "12.0" -> "12"，"94.20" -> "94.2"） */
function trimTrailingDecimals(fixed: string): string {
  if (!fixed.includes(".")) return fixed;
  return fixed.replace(/\.?0+$/, "");
}

/**
 * 格式化精确整数（千分位逗号分隔）；非有限值安全兜底为 "0"。
 */
export function formatExactNumber(n: number): string {
  if (!Number.isFinite(n)) return "0";
  const rounded = Math.round(n);
  return EXACT_INT_FORMATTER.format(rounded === 0 ? 0 : rounded);
}

/**
 * 将 Token 或请求计数格式化为中文紧凑表达：
 * - `>= 1亿` 显示 `X.X亿`（整除省去 `.0`）
 * - `>= 1万` 显示 `X.X万`（整除省去 `.0`，接近 1 亿自动进位为 `1亿`）
 * - `< 10000` 显示千分位整数
 * - 负数 / NaN / Infinity 安全兜底 `"0"`
 */
export function formatCompactTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0";
  const rounded = Math.round(n);
  if (rounded <= 0) return "0";
  if (rounded < 10_000) {
    return EXACT_INT_FORMATTER.format(rounded);
  }
  // 99,995,000 以上按 1 位小数四舍五入时会进位为 10000.0万，直接切换为 亿 单位
  if (rounded >= 99_995_000) {
    const yi = trimTrailingDecimals((rounded / 100_000_000).toFixed(1));
    return `${yi}亿`;
  }
  const wan = trimTrailingDecimals((rounded / 10_000).toFixed(1));
  return `${wan}万`;
}

/**
 * 格式化美元估算金额：
 * - `null` / `undefined` / 非有限数返回 `"—"`
 * - 大额（`>= 100`）取整带千分位（如 `$8,654`）
 * - 中额（`1 ~ 99.99`）保留 2 位小数（如 `$12.40`）
 * - 小额（`< 1`）常规模式保留 2–3 位（如 `$0.05`、`$0.004`），`compact` 模式下极小额折叠为 `<$0.01`
 */
export function formatUsd(
  amount: number | null | undefined,
  compact = false
): string {
  if (amount === null || amount === undefined || !Number.isFinite(amount)) {
    return "—";
  }
  const abs = Math.abs(amount);
  const sign = amount < 0 ? "-" : "";

  if (abs === 0) {
    return compact ? "$0" : "$0.00";
  }
  // 99.995 以上保留两位小数会进位到 100.00，直接按大额整数输出
  if (abs >= 99.995) {
    return `${sign}$${EXACT_INT_FORMATTER.format(Math.round(abs))}`;
  }
  if (abs >= 1) {
    return `${sign}$${abs.toFixed(2)}`;
  }
  if (abs >= 0.01) {
    return `${sign}$${abs.toFixed(2)}`;
  }
  if (compact) {
    return `${sign}<$0.01`;
  }
  if (abs >= 0.001) {
    return `${sign}$${abs.toFixed(3)}`;
  }
  return `${sign}<$0.001`;
}

/**
 * 将 `0..1` 比例格式化为百分比字符串（如 `0.942 -> "94.2%"`，`0.25 -> "25%"`）。
 * 非有限数安全兜底为 `"0%"`。
 */
export function formatPercent(ratio: number, digits = 1): string {
  if (!Number.isFinite(ratio)) return "0%";
  const safeDigits = Number.isFinite(digits)
    ? Math.max(0, Math.min(4, Math.trunc(digits)))
    : 1;
  const pct = ratio * 100;
  if (Math.abs(pct) < 1e-9) return "0%";

  const fixed = pct.toFixed(safeDigits);
  if (pct > 0 && Number(fixed) === 0 && safeDigits > 0) {
    const threshold = (1 / 10 ** safeDigits).toFixed(safeDigits);
    return `<${threshold}%`;
  }
  const trimmed = trimTrailingDecimals(fixed);
  return `${trimmed === "-0" ? "0" : trimmed}%`;
}

/**
 * 格式化耗时毫秒为紧凑可读的工程时长文本（如 `420ms`、`14.2s`、`2m 15s`、`1h 20m`）。
 * 负数或非有限数返回 `"—"`。
 */
export function formatDurationMs(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return "—";
  if (ms < 1000) {
    const roundedMs = Math.round(ms);
    if (roundedMs >= 1000) return "1s";
    return `${roundedMs}ms`;
  }
  if (ms < 59_950) {
    const sec = trimTrailingDecimals((ms / 1000).toFixed(1));
    return `${sec}s`;
  }
  const totalSeconds = Math.round(ms / 1000);
  if (totalSeconds < 3600) {
    const minutes = Math.floor(totalSeconds / 60);
    const seconds = totalSeconds % 60;
    return seconds === 0 ? `${minutes}m` : `${minutes}m ${seconds}s`;
  }
  const totalMinutes = Math.round(ms / 60_000);
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  return minutes === 0 ? `${hours}h` : `${hours}h ${minutes}m`;
}

/**
 * 将起止毫秒时间戳格式化为本地日期区间文案（如 `"2026/1/12 – 2027/1/1"`）。
 * 若起止落在同一天，仅返回单日 `"YYYY/M/D"`；非法时间戳返回 `"—"`。
 */
export function formatDateRangeText(fromMs: number, toMs: number): string {
  if (!Number.isFinite(fromMs) || !Number.isFinite(toMs)) return "—";
  const start = new Date(Math.min(fromMs, toMs));
  const end = new Date(Math.max(fromMs, toMs));
  const startText = `${start.getFullYear()}/${start.getMonth() + 1}/${start.getDate()}`;
  const endText = `${end.getFullYear()}/${end.getMonth() + 1}/${end.getDate()}`;
  return startText === endText ? startText : `${startText} – ${endText}`;
}

/**
 * 将毫秒时间戳格式化为本地中文完整日期含星期（如 `"2026年1月12日周一"`）。
 */
export function formatSingleDayCn(ms: number): string {
  if (!Number.isFinite(ms)) return "—";
  const d = new Date(ms);
  return `${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日${WEEKDAYS_CN[d.getDay()]}`;
}

/**
 * 将毫秒时间戳格式化为本地中文月日短标签（如 `"1月12日"`）。
 */
export function formatShortMonthDay(ms: number): string {
  if (!Number.isFinite(ms)) return "—";
  const d = new Date(ms);
  return `${d.getMonth() + 1}月${d.getDate()}日`;
}

/**
 * 根据系列序号安全映射图表语义色令牌：
 * - `0..7` 映射到 `var(--zf-chart-series-1..8)`
 * - 超出范围、负数或非有限数统一回落到 `OTHER_SERIES_COLOR_VAR`（`var(--zf-chart-other)`）
 */
export function getSeriesColorVar(index: number): string {
  if (!Number.isFinite(index)) return OTHER_SERIES_COLOR_VAR;
  const i = Math.trunc(index);
  if (i >= 0 && i < CHART_SERIES_COLOR_VARS.length) {
    return CHART_SERIES_COLOR_VARS[i];
  }
  return OTHER_SERIES_COLOR_VAR;
}

/**
 * 将后端用量调用类型键映射为中文展示标签。
 */
export function getKindDisplayLabel(kind: string): string {
  const key = kind.trim();
  if (!key) return "其他";
  return KIND_DISPLAY_LABELS[key] ?? key;
}

/**
 * 在浏览器 / WebView 中安全触发纯文本文件导出下载（CSV / JSON 等）。
 */
export function downloadTextFile(
  filename: string,
  content: string,
  mime: string
): void {
  if (typeof document === "undefined" || typeof URL === "undefined") {
    return;
  }
  const safeMime = mime.trim() || "text/plain;charset=utf-8";
  const blob = new Blob([content], { type: safeMime });
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  link.rel = "noopener";
  link.style.display = "none";

  document.body.appendChild(link);
  try {
    link.click();
  } finally {
    document.body.removeChild(link);
    // 延迟释放对象 URL，避免部分 WebView 在异步拉起下载前过早回收资源
    if (typeof window !== "undefined") {
      window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    } else {
      URL.revokeObjectURL(url);
    }
  }
}

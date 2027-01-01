// ============================================================================
// 用量统计引擎（zf-usage）契约：与 Rust 后端 JSON 字段 100% 锁定
// ============================================================================

export type UsageSource = "zeroflow" | "log";
export type UsageKind = "workflow" | "chat" | "assistant" | "copilot" | "cli_log";
export type UsageScope = "all" | "zeroflow";
export type UsageRangePreset =
  | "today"
  | "7d"
  | "30d"
  | "90d"
  | "1y"
  | "all"
  | "custom";
export type SeriesGranularity = "hour" | "day" | "week";
export type ExportFormat = "csv" | "json";
export type LogDiscoveryStatus = "discovered" | "not_found" | "disabled" | "error";

export interface UsageSummaryQuery {
  range_preset: UsageRangePreset;
  from_ms?: number | null;
  to_ms?: number | null;
  /** 本地时区相对 UTC 的分钟偏移（如东八区为 +480，传入 `-new Date().getTimezoneOffset()`） */
  tz_offset_minutes: number;
  scope: UsageScope;
  runtime_id?: string | null;
  model?: string | null;
  project_path?: string | null;
  kind?: UsageKind | null;
}

export interface UsageHeroDayPoint {
  date: string;
  tokens: number;
  cost_usd: number;
  is_today: boolean;
}

export interface UsageHeroSummary {
  today_tokens: number;
  today_cost_usd: number;
  last_30d_tokens: number;
  last_30d_cost_usd: number;
  daily_30d: UsageHeroDayPoint[];
}

export interface UsageRangeInfo {
  preset: UsageRangePreset;
  from_ms: number;
  to_ms: number;
  first_at_ms: number | null;
  prices_as_of: string;
}

export interface UsageTotals {
  input: number;
  output: number;
  reasoning: number;
  cache_read: number;
  cache_write: number;
  cache_write_1h: number;
  total_tokens: number;
  requests: number;
  unknown_requests: number;
  turns: number;
  cost_usd: number;
  unpriced_tokens: number;
  cache_saved_usd: number;
  cache_share: number;
  active_days: number;
  span_days: number;
}

export interface UsageSparkPoint {
  label: string;
  tokens: number;
  requests: number;
  cost_usd: number;
}

export interface UsageSeriesPoint {
  key: string;
  label: string;
  start_ms: number;
  end_ms: number;
  total_tokens: number;
  requests: number;
  cost_usd: number;
  by_runtime: Record<string, number>;
}

export interface UsageSeries {
  granularity: SeriesGranularity;
  points: UsageSeriesPoint[];
  avg_tokens: number;
  active_periods: number;
  total_periods: number;
  peak_label: string | null;
  peak_tokens: number;
}

export interface UsageRuntimeTotal {
  runtime_id: string;
  total_tokens: number;
  requests: number;
  cost_usd: number;
}

export interface UsageBreakdownItem {
  id: string;
  label: string;
  total_tokens: number;
  input: number;
  output: number;
  reasoning: number;
  cache_read: number;
  cache_write: number;
  requests: number;
  cost_usd: number;
  unpriced_tokens: number;
  share: number;
}

export interface UsageBreakdowns {
  models: UsageBreakdownItem[];
  projects: UsageBreakdownItem[];
  runtimes: UsageBreakdownItem[];
  kinds: UsageBreakdownItem[];
}

export interface UsageActivityDay {
  date: string;
  weekday: number;
  total_tokens: number;
  requests: number;
  cost_usd: number;
  level: number;
  is_today: boolean;
}

export interface UsageHourBucket {
  hour: number;
  total_tokens: number;
  requests: number;
  cost_usd: number;
  share: number;
}

export interface UsageHourlyDistribution {
  hours: UsageHourBucket[];
  peak_start: number;
  peak_end: number;
  peak_tokens: number;
  peak_share: number;
}

export interface UsageSummaryPayload {
  hero: UsageHeroSummary;
  range: UsageRangeInfo;
  totals: UsageTotals;
  spark: UsageSparkPoint[];
  series: UsageSeries;
  by_runtime_totals: UsageRuntimeTotal[];
  breakdowns: UsageBreakdowns;
  activity_12m: UsageActivityDay[];
  hourly: UsageHourlyDistribution;
  sources_used: Record<string, UsageSource>;
}

export interface UsageScanProgress {
  current_runtime: string | null;
  files_total: number;
  files_done: number;
  bytes_total: number;
  bytes_done: number;
}

export interface UsageSettings {
  scan_local_logs: boolean;
  disabled_runtimes: string[];
  custom_paths: Record<string, string[]>;
}

export type UsageSettingsInput = UsageSettings;

export interface UsageLogSourceStatus {
  runtime_id: string;
  enabled: boolean;
  status: LogDiscoveryStatus;
  default_paths: string[];
  custom_paths: string[];
  matched_files: number;
  imported_requests: number;
  first_at_ms: number | null;
  last_at_ms: number | null;
  last_scan_at_ms: number | null;
  error: string | null;
}

export interface UsageStatusPayload {
  enabled: boolean;
  scanning: boolean;
  scan_progress: UsageScanProgress | null;
  last_scan_at_ms: number | null;
  first_at_ms: number | null;
  settings: UsageSettings;
  sources: UsageLogSourceStatus[];
}

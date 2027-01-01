import { getPlatformOS, getSampleHomeDir, getSampleProjectsRoot } from "../platform";
import type {
  ExportFormat,
  UsageActivityDay,
  UsageBreakdownItem,
  UsageHeroDayPoint,
  UsageHourBucket,
  UsageKind,
  UsageLogSourceStatus,
  UsageRangePreset,
  UsageSeriesPoint,
  UsageSettings,
  UsageSource,
  UsageStatusPayload,
  UsageSummaryPayload,
  UsageSummaryQuery,
} from "../types";

const SAMPLE_OS = getPlatformOS();
const SAMPLE_SEP = SAMPLE_OS === "windows" ? "\\" : "/";
const SAMPLE_ROOT = getSampleProjectsRoot(SAMPLE_OS);
const SAMPLE_HOME = getSampleHomeDir(SAMPLE_OS);

export { buildMockUsageSummary, buildMockUsageStatus, buildMockUsageExport };

export function markMockUsageScanned(): void {
  mockUsageLastScanAtMs = Date.now();
}

export function updateMockUsageSettings(settings: UsageSettings): void {
  mockUsageSettings = {
    scan_local_logs: Boolean(settings.scan_local_logs),
    disabled_runtimes: [...settings.disabled_runtimes],
    custom_paths: Object.fromEntries(
      Object.entries(settings.custom_paths ?? {}).map(([k, v]) => [k, [...v]])
    ),
  };
  mockUsageLastScanAtMs = Date.now();
}

// ============================================================================
// 预览模式高仿真用量引擎（365 天多运行时、双源防重、全维下钻与 CSV/JSON 导出）
// ============================================================================

interface MockUsageRecord {
  at_ms: number;
  source: UsageSource;
  runtime_id: string;
  kind: UsageKind;
  model: string;
  project_path: string;
  input: number;
  output: number;
  reasoning: number;
  cache_read: number;
  cache_write: number;
  cache_write_1h: number;
  requests: number;
  unknown_requests: number;
  turns: number;
  cost_usd: number;
  unpriced_tokens: number;
  cache_saved_usd: number;
}

interface MockPriceSpec {
  input: number;
  output: number;
  cache_read: number;
  cache_write: number;
  cache_write_1h: number;
}

const MOCK_PRICES_AS_OF = "2026-12-31";
const MOCK_PRICE_BOOK: Record<string, MockPriceSpec> = {
  "claude-sonnet-4-6": {
    input: 3 / 1e6,
    output: 15 / 1e6,
    cache_read: 0.3 / 1e6,
    cache_write: 3.75 / 1e6,
    cache_write_1h: 6 / 1e6,
  },
  "claude-opus-4-6": {
    input: 15 / 1e6,
    output: 75 / 1e6,
    cache_read: 1.5 / 1e6,
    cache_write: 18.75 / 1e6,
    cache_write_1h: 30 / 1e6,
  },
  "gpt-5-codex": {
    input: 2.5 / 1e6,
    output: 10 / 1e6,
    cache_read: 0.25 / 1e6,
    cache_write: 2.5 / 1e6,
    cache_write_1h: 2.5 / 1e6,
  },
  "gpt-6.2-sol": {
    input: 3 / 1e6,
    output: 12 / 1e6,
    cache_read: 0.3 / 1e6,
    cache_write: 3 / 1e6,
    cache_write_1h: 3 / 1e6,
  },
  "gemini-2.5-pro": {
    input: 1.25 / 1e6,
    output: 10 / 1e6,
    cache_read: 0.31 / 1e6,
    cache_write: 1.25 / 1e6,
    cache_write_1h: 1.25 / 1e6,
  },
  "deepseek-r1": {
    input: 0.55 / 1e6,
    output: 2.19 / 1e6,
    cache_read: 0.14 / 1e6,
    cache_write: 0.55 / 1e6,
    cache_write_1h: 0.55 / 1e6,
  },
  "grok-4": {
    input: 3 / 1e6,
    output: 15 / 1e6,
    cache_read: 0.75 / 1e6,
    cache_write: 3 / 1e6,
    cache_write_1h: 3 / 1e6,
  },
  "qwen3-coder": {
    input: 0.8 / 1e6,
    output: 2.4 / 1e6,
    cache_read: 0.16 / 1e6,
    cache_write: 0.8 / 1e6,
    cache_write_1h: 0.8 / 1e6,
  },
  "fable-5": {
    input: 10 / 1e6,
    output: 50 / 1e6,
    cache_read: 1 / 1e6,
    cache_write: 12.5 / 1e6,
    cache_write_1h: 20 / 1e6,
  },
  "hy-2.0-think": {
    input: 0.6 / 1e6,
    output: 2.2 / 1e6,
    cache_read: 0.12 / 1e6,
    cache_write: 0.6 / 1e6,
    cache_write_1h: 0.6 / 1e6,
  },
  "glm-5": {
    input: 0.95 / 1e6,
    output: 3.15 / 1e6,
    cache_read: 0.19 / 1e6,
    cache_write: 0.95 / 1e6,
    cache_write_1h: 0.95 / 1e6,
  },
  "mimo-v2-flash": {
    input: 0.25 / 1e6,
    output: 0.9 / 1e6,
    cache_read: 0.05 / 1e6,
    cache_write: 0.25 / 1e6,
    cache_write_1h: 0.25 / 1e6,
  },
};

const ALL_MOCK_LOG_SOURCES: Array<{
  runtime_id: string;
  default_paths: string[];
  discovered: boolean;
  files: number;
}> = [
  {
    runtime_id: "claude-code",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.claude${SAMPLE_SEP}projects`],
    discovered: true,
    files: 48,
  },
  {
    runtime_id: "codex",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.codex${SAMPLE_SEP}sessions`],
    discovered: true,
    files: 36,
  },
  {
    runtime_id: "antigravity",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.gemini${SAMPLE_SEP}antigravity${SAMPLE_SEP}conversations`],
    discovered: true,
    files: 29,
  },
  {
    runtime_id: "opencode",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.local${SAMPLE_SEP}share${SAMPLE_SEP}opencode${SAMPLE_SEP}opencode.db`],
    discovered: true,
    files: 1,
  },
  {
    runtime_id: "codebuddy",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.codebuddy${SAMPLE_SEP}projects`],
    discovered: true,
    files: 19,
  },
  {
    runtime_id: "grok-build",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.grok${SAMPLE_SEP}sessions`],
    discovered: true,
    files: 14,
  },
  {
    runtime_id: "dsh",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.dsh${SAMPLE_SEP}sessions`],
    discovered: true,
    files: 11,
  },
  {
    runtime_id: "pi",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.pi${SAMPLE_SEP}agent${SAMPLE_SEP}sessions`],
    discovered: true,
    files: 9,
  },
  {
    runtime_id: "qoder",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.qoder${SAMPLE_SEP}projects`],
    discovered: false,
    files: 0,
  },
  {
    runtime_id: "gemini",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.gemini${SAMPLE_SEP}tmp`],
    discovered: false,
    files: 0,
  },
  {
    runtime_id: "copilot",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.copilot${SAMPLE_SEP}session-state`],
    discovered: false,
    files: 0,
  },
];

let mockUsageSettings: UsageSettings = {
  scan_local_logs: true,
  disabled_runtimes: [],
  custom_paths: {},
};
let mockUsageLastScanAtMs: number = Date.now() - 42_000;
let cachedMockUsageRecords: MockUsageRecord[] | null = null;

function createSeededRng(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 0x100000000;
  };
}

function pad2(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

/** 根据本地时区偏移将 UTC 毫秒投影到本地日历分量（使用 UTC getters 读取偏移后 Date） */
function toShiftedDate(utcMs: number, tzOffsetMinutes: number): Date {
  return new Date(utcMs + tzOffsetMinutes * 60_000);
}

function formatShiftedDateKey(d: Date): string {
  return `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())}`;
}

function getShiftedDayStartUtcMs(utcMs: number, tzOffsetMinutes: number): number {
  const shifted = toShiftedDate(utcMs, tzOffsetMinutes);
  const shiftedMidnight = Date.UTC(
    shifted.getUTCFullYear(),
    shifted.getUTCMonth(),
    shifted.getUTCDate(),
    0,
    0,
    0,
    0
  );
  return shiftedMidnight - tzOffsetMinutes * 60_000;
}

/** 生成 365 天确定性多运行时用量记录 */
function getMockUsageRecords(): MockUsageRecord[] {
  if (cachedMockUsageRecords) return cachedMockUsageRecords;
  const rng = createSeededRng(20270101);
  const nowMs = Date.now();
  const tzMin = -new Date().getTimezoneOffset();
  const todayStartUtc = getShiftedDayStartUtcMs(nowMs, tzMin);
  const dayMs = 86_400_000;

  const projects = [
    `${SAMPLE_ROOT}${SAMPLE_SEP}Zero${SAMPLE_SEP}ZeroFlow`,
    `${SAMPLE_ROOT}${SAMPLE_SEP}Zero${SAMPLE_SEP}ZeroPluginFW`,
    `${SAMPLE_ROOT}${SAMPLE_SEP}nexus-gateway`,
    `${SAMPLE_ROOT}${SAMPLE_SEP}aurora-ui`,
    `${SAMPLE_ROOT}${SAMPLE_SEP}data-pipeline`,
    "",
  ];
  const projectWeights = [0.38, 0.22, 0.16, 0.13, 0.08, 0.03];

  const runtimeSpecs: Array<{
    id: string;
    weight: number;
    models: Array<{ id: string; weight: number; reasoningRatio: number }>;
    cacheRatio: number;
    hasZeroFlow: boolean;
  }> = [
    {
      id: "claude-code",
      weight: 0.34,
      models: [
        { id: "claude-sonnet-4-6", weight: 0.62, reasoningRatio: 0.04 },
        { id: "claude-opus-4-6", weight: 0.24, reasoningRatio: 0.08 },
        { id: "fable-5", weight: 0.14, reasoningRatio: 0.1 },
      ],
      cacheRatio: 0.89,
      hasZeroFlow: true,
    },
    {
      id: "codex",
      weight: 0.25,
      models: [
        { id: "gpt-5-codex", weight: 0.65, reasoningRatio: 0.09 },
        { id: "gpt-6.2-sol", weight: 0.35, reasoningRatio: 0.11 },
      ],
      cacheRatio: 0.84,
      hasZeroFlow: true,
    },
    {
      id: "antigravity",
      weight: 0.14,
      models: [
        { id: "gemini-2.5-pro", weight: 0.64, reasoningRatio: 0.07 },
        { id: "claude-sonnet-4-6", weight: 0.36, reasoningRatio: 0.04 },
      ],
      cacheRatio: 0.86,
      hasZeroFlow: true,
    },
    {
      id: "opencode",
      weight: 0.08,
      models: [
        { id: "claude-sonnet-4-6", weight: 0.35, reasoningRatio: 0.03 },
        { id: "deepseek-r1", weight: 0.2, reasoningRatio: 0.14 },
        { id: "glm-5", weight: 0.25, reasoningRatio: 0.1 },
        { id: "mimo-v2-flash", weight: 0.2, reasoningRatio: 0.08 },
      ],
      cacheRatio: 0.78,
      hasZeroFlow: true,
    },
    {
      id: "codebuddy",
      weight: 0.06,
      models: [
        { id: "claude-sonnet-4-6", weight: 0.42, reasoningRatio: 0.03 },
        { id: "hy-2.0-think", weight: 0.32, reasoningRatio: 0.12 },
        { id: "local-preview-experimental", weight: 0.26, reasoningRatio: 0.05 },
      ],
      cacheRatio: 0.74,
      hasZeroFlow: false,
    },
    {
      id: "grok-build",
      weight: 0.05,
      models: [{ id: "grok-4", weight: 1, reasoningRatio: 0.06 }],
      cacheRatio: 0.72,
      hasZeroFlow: false,
    },
    {
      id: "dsh",
      weight: 0.045,
      models: [{ id: "deepseek-r1", weight: 1, reasoningRatio: 0.16 }],
      cacheRatio: 0.76,
      hasZeroFlow: false,
    },
    {
      id: "pi",
      weight: 0.035,
      models: [{ id: "qwen3-coder", weight: 1, reasoningRatio: 0.04 }],
      cacheRatio: 0.7,
      hasZeroFlow: true,
    },
  ];

  // 小时活跃权重：上午 10-12，下午 14-18，晚间 20-23 为编码主高峰
  const hourWeights = [
    0.15, 0.08, 0.05, 0.03, 0.02, 0.04, 0.09, 0.22,
    0.48, 0.85, 1.18, 1.12, 0.62, 0.78, 1.24, 1.38,
    1.32, 1.15, 0.82, 0.68, 0.94, 1.08, 0.76, 0.36,
  ];
  const hourCum: number[] = [];
  let hAcc = 0;
  for (const w of hourWeights) {
    hAcc += w;
    hourCum.push(hAcc);
  }
  const pickHour = (): number => {
    const r = rng() * hAcc;
    for (let h = 0; h < 24; h++) {
      if (r <= hourCum[h]) return h;
    }
    return 15;
  };

  const pickWeighted = <T,>(items: T[], weights: number[]): T => {
    const sum = weights.reduce((a, b) => a + b, 0);
    let r = rng() * sum;
    for (let i = 0; i < items.length; i++) {
      r -= weights[i];
      if (r <= 0) return items[i];
    }
    return items[items.length - 1];
  };

  const zfKinds: UsageKind[] = ["workflow", "chat", "assistant", "copilot"];
  const zfKindWeights = [0.46, 0.3, 0.14, 0.1];

  const makeEntry = (
    atMs: number,
    source: UsageSource,
    runtimeId: string,
    kind: UsageKind,
    model: string,
    projectPath: string,
    scale: number,
    cacheRatio: number,
    reasoningRatio: number
  ): MockUsageRecord => {
    const baseTotal = Math.max(8_000, Math.round((45_000 + rng() * 340_000) * scale));
    const cacheRead = Math.round(baseTotal * Math.min(0.94, Math.max(0.45, cacheRatio + (rng() - 0.5) * 0.12)));
    const rem = Math.max(1_000, baseTotal - cacheRead);
    const cacheWrite = Math.round(rem * (0.22 + rng() * 0.16));
    const cacheWrite1h = rng() > 0.72 ? Math.round(cacheWrite * 0.3) : 0;
    const input = Math.round(rem * (0.42 + rng() * 0.15));
    const reasoning = Math.round(rem * reasoningRatio);
    const output = Math.max(400, rem - cacheWrite - input - reasoning);
    const totalTokens = input + output + reasoning + cacheRead + cacheWrite;
    const requests = Math.max(1, Math.round(1 + rng() * 4 * Math.min(2.2, scale)));
    const turns = Math.max(1, Math.round(requests * (0.7 + rng() * 0.5)));
    const unknownRequests = rng() < 0.02 ? 1 : 0;

    const price = MOCK_PRICE_BOOK[model];
    let costUsd = 0;
    let unpricedTokens = 0;
    let cacheSavedUsd = 0;
    if (price) {
      costUsd =
        input * price.input +
        (output + reasoning) * price.output +
        cacheRead * price.cache_read +
        Math.max(0, cacheWrite - cacheWrite1h) * price.cache_write +
        cacheWrite1h * price.cache_write_1h;
      cacheSavedUsd = cacheRead * Math.max(0, price.input - price.cache_read);
    } else {
      unpricedTokens = totalTokens;
    }

    return {
      at_ms: atMs,
      source,
      runtime_id: runtimeId,
      kind,
      model,
      project_path: projectPath,
      input,
      output,
      reasoning,
      cache_read: cacheRead,
      cache_write: cacheWrite,
      cache_write_1h: cacheWrite1h,
      requests,
      unknown_requests: unknownRequests,
      turns,
      cost_usd: costUsd,
      unpriced_tokens: unpricedTokens,
      cache_saved_usd: cacheSavedUsd,
    };
  };

  const records: MockUsageRecord[] = [];
  const totalDays = 365;

  for (let daysAgo = totalDays - 1; daysAgo >= 0; daysAgo--) {
    const dayStart = todayStartUtc - daysAgo * dayMs;
    const shifted = toShiftedDate(dayStart + 12 * 3_600_000, tzMin);
    const dow = shifted.getUTCDay(); // 0 周日 .. 6 周六
    const isWeekend = dow === 0 || dow === 6;

    // 模拟偶发休假静默日（约 12% 周末与 4% 工作日无活动），让 12 个月热力图真实自然
    if (daysAgo > 2 && rng() < (isWeekend ? 0.34 : 0.06)) {
      continue;
    }

    // 越靠近最近 60 天研发强度略高，并包含偶发冲刺高峰日
    const recencyBoost = daysAgo < 30 ? 1.45 : daysAgo < 90 ? 1.2 : 0.85;
    const sprintBoost = rng() > 0.88 ? 2.15 : 1;
    const weekendFactor = isWeekend ? 0.45 : 1;
    const dayScale = recencyBoost * sprintBoost * weekendFactor;

    const eventsToday =
      daysAgo === 0
        ? 10
        : Math.max(2, Math.round((4 + rng() * 8) * weekendFactor * (daysAgo < 30 ? 1.3 : 1)));

    const nowHour = toShiftedDate(nowMs, tzMin).getUTCHours();

    for (let e = 0; e < eventsToday; e++) {
      let hour = pickHour();
      if (daysAgo === 0) {
        hour = Math.min(hour, Math.max(0, nowHour));
      }
      const minute = Math.floor(rng() * 60);
      const atMs = Math.min(nowMs - 30_000, dayStart + hour * 3_600_000 + minute * 60_000);

      const rtSpec = pickWeighted(
        runtimeSpecs,
        runtimeSpecs.map((r) => r.weight)
      );
      const modelSpec = pickWeighted(
        rtSpec.models,
        rtSpec.models.map((m) => m.weight)
      );
      const projectPath = pickWeighted(projects, projectWeights);

      // 日志源记录（外部 CLI 扫描汇总）
      records.push(
        makeEntry(
          atMs,
          "log",
          rtSpec.id,
          "cli_log",
          modelSpec.id,
          projectPath,
          dayScale * (0.75 + rng() * 0.7),
          rtSpec.cacheRatio,
          modelSpec.reasoningRatio
        )
      );

      // ZeroFlow 自身记录（工作流 / 普通对话 / 助手 / 编排助手）
      if (rtSpec.hasZeroFlow && rng() < 0.68) {
        const zfKind = pickWeighted(zfKinds, zfKindWeights);
        records.push(
          makeEntry(
            atMs + 15_000,
            "zeroflow",
            rtSpec.id,
            zfKind,
            modelSpec.id,
            projectPath,
            dayScale * (0.45 + rng() * 0.55),
            rtSpec.cacheRatio * 0.94,
            modelSpec.reasoningRatio
          )
        );
      }
    }
  }

  cachedMockUsageRecords = records;
  return records;
}

function getEffectiveMockRecords(
  scope: "all" | "zeroflow"
): { rows: MockUsageRecord[]; sourcesUsed: Record<string, UsageSource> } {
  const all = getMockUsageRecords();
  const sourcesUsed: Record<string, UsageSource> = {};

  if (scope === "zeroflow") {
    const rows = all.filter((r) => r.source === "zeroflow");
    for (const r of rows) {
      sourcesUsed[r.runtime_id] = "zeroflow";
    }
    return { rows, sourcesUsed };
  }

  const disabledSet = new Set(mockUsageSettings.disabled_runtimes);
  const logEnabledRuntimes = new Set<string>();
  if (mockUsageSettings.scan_local_logs) {
    for (const src of ALL_MOCK_LOG_SOURCES) {
      if (src.discovered && !disabledSet.has(src.runtime_id)) {
        logEnabledRuntimes.add(src.runtime_id);
      }
    }
  }

  // 防双计：已启用日志扫描且有本地日志的运行时采用 log，否则回落 zeroflow
  const rows: MockUsageRecord[] = [];
  for (const r of all) {
    const useLog = logEnabledRuntimes.has(r.runtime_id);
    if (useLog && r.source === "log") {
      rows.push(r);
      sourcesUsed[r.runtime_id] = "log";
    } else if (!useLog && r.source === "zeroflow") {
      rows.push(r);
      sourcesUsed[r.runtime_id] = "zeroflow";
    }
  }
  return { rows, sourcesUsed };
}

function resolveMockRangeBounds(
  preset: UsageRangePreset,
  fromMs: number | null | undefined,
  toMs: number | null | undefined,
  tzOffsetMinutes: number,
  firstAtMs: number | null
): { from: number; to: number } {
  const nowMs = Date.now();
  const todayStart = getShiftedDayStartUtcMs(nowMs, tzOffsetMinutes);
  const dayMs = 86_400_000;
  const todayEnd = todayStart + dayMs - 1;

  if (preset === "custom" && fromMs != null && toMs != null) {
    return { from: Math.min(fromMs, toMs), to: Math.max(fromMs, toMs) };
  }
  switch (preset) {
    case "today":
      return { from: todayStart, to: todayEnd };
    case "7d":
      return { from: todayStart - 6 * dayMs, to: todayEnd };
    case "30d":
      return { from: todayStart - 29 * dayMs, to: todayEnd };
    case "90d":
      return { from: todayStart - 89 * dayMs, to: todayEnd };
    case "1y":
      return { from: todayStart - 364 * dayMs, to: todayEnd };
    case "all":
    default:
      return { from: firstAtMs ?? todayStart - 364 * dayMs, to: todayEnd };
  }
}

function buildBreakdownList(
  rows: MockUsageRecord[],
  keyFn: (r: MockUsageRecord) => string,
  labelFn: (id: string) => string
): UsageBreakdownItem[] {
  const map = new Map<string, UsageBreakdownItem>();
  let grandTotal = 0;

  for (const r of rows) {
    const id = keyFn(r);
    const total = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
    grandTotal += total;
    let item = map.get(id);
    if (!item) {
      item = {
        id,
        label: labelFn(id),
        total_tokens: 0,
        input: 0,
        output: 0,
        reasoning: 0,
        cache_read: 0,
        cache_write: 0,
        requests: 0,
        cost_usd: 0,
        unpriced_tokens: 0,
        share: 0,
      };
      map.set(id, item);
    }
    item.total_tokens += total;
    item.input += r.input;
    item.output += r.output;
    item.reasoning += r.reasoning;
    item.cache_read += r.cache_read;
    item.cache_write += r.cache_write;
    item.requests += r.requests;
    item.cost_usd += r.cost_usd;
    item.unpriced_tokens += r.unpriced_tokens;
  }

  const list = Array.from(map.values()).sort((a, b) => b.total_tokens - a.total_tokens);
  for (const item of list) {
    item.share = grandTotal > 0 ? item.total_tokens / grandTotal : 0;
  }
  return list;
}

function buildMockUsageSummary(query: UsageSummaryQuery): UsageSummaryPayload {
  const tzMin = Number.isFinite(query.tz_offset_minutes)
    ? query.tz_offset_minutes
    : -new Date().getTimezoneOffset();
  const { rows: scopedRows, sourcesUsed } = getEffectiveMockRecords(query.scope);

  // 顶部双摘要卡（hero）与热力图按全局 scope（未下钻前）计算，确保全局脉络稳定
  const nowMs = Date.now();
  const dayMs = 86_400_000;
  const todayStart = getShiftedDayStartUtcMs(nowMs, tzMin);
  const todayKey = formatShiftedDateKey(toShiftedDate(todayStart + 43_200_000, tzMin));

  let firstAtMs: number | null = null;
  for (const r of scopedRows) {
    if (firstAtMs === null || r.at_ms < firstAtMs) firstAtMs = r.at_ms;
  }

  // Hero: 近 30 天每日柱图 + 今日汇总
  const heroDayMap = new Map<string, { tokens: number; cost: number }>();
  const thirtyDaysStart = todayStart - 29 * dayMs;
  for (const r of scopedRows) {
    if (r.at_ms < thirtyDaysStart) continue;
    const key = formatShiftedDateKey(toShiftedDate(r.at_ms, tzMin));
    const cur = heroDayMap.get(key) ?? { tokens: 0, cost: 0 };
    cur.tokens += r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
    cur.cost += r.cost_usd;
    heroDayMap.set(key, cur);
  }
  const daily30d: UsageHeroDayPoint[] = [];
  let last30dTokens = 0;
  let last30dCost = 0;
  let todayTokens = 0;
  let todayCost = 0;
  for (let i = 29; i >= 0; i--) {
    const dMs = todayStart - i * dayMs + 43_200_000;
    const dateKey = formatShiftedDateKey(toShiftedDate(dMs, tzMin));
    const stat = heroDayMap.get(dateKey) ?? { tokens: 0, cost: 0 };
    const isToday = dateKey === todayKey;
    daily30d.push({
      date: dateKey,
      tokens: stat.tokens,
      cost_usd: stat.cost,
      is_today: isToday,
    });
    last30dTokens += stat.tokens;
    last30dCost += stat.cost;
    if (isToday) {
      todayTokens = stat.tokens;
      todayCost = stat.cost;
    }
  }

  // 范围裁剪与下钻过滤
  const { from, to } = resolveMockRangeBounds(
    query.range_preset,
    query.from_ms,
    query.to_ms,
    tzMin,
    firstAtMs
  );

  // 未应用下钻但已应用时间范围的全运行时总量，用于保持运行时下拉始终可选
  const rangeScopedRows = scopedRows.filter((r) => r.at_ms >= from && r.at_ms <= to);

  const filteredRows = rangeScopedRows.filter((r) => {
    if (query.runtime_id && r.runtime_id !== query.runtime_id) return false;
    if (query.model && r.model !== query.model) return false;
    if (query.project_path != null && query.project_path !== "" && r.project_path !== query.project_path) {
      return false;
    }
    if (query.kind && r.kind !== query.kind) return false;
    return true;
  });

  // Totals
  let input = 0;
  let output = 0;
  let reasoning = 0;
  let cacheRead = 0;
  let cacheWrite = 0;
  let cacheWrite1h = 0;
  let requests = 0;
  let unknownRequests = 0;
  let turns = 0;
  let costUsd = 0;
  let unpricedTokens = 0;
  let cacheSavedUsd = 0;
  const activeDaySet = new Set<string>();

  for (const r of filteredRows) {
    input += r.input;
    output += r.output;
    reasoning += r.reasoning;
    cacheRead += r.cache_read;
    cacheWrite += r.cache_write;
    cacheWrite1h += r.cache_write_1h;
    requests += r.requests;
    unknownRequests += r.unknown_requests;
    turns += r.turns;
    costUsd += r.cost_usd;
    unpricedTokens += r.unpriced_tokens;
    cacheSavedUsd += r.cache_saved_usd;
    activeDaySet.add(formatShiftedDateKey(toShiftedDate(r.at_ms, tzMin)));
  }

  const totalTokens = input + output + reasoning + cacheRead + cacheWrite;
  const effectiveSpanDays = Math.max(1, Math.ceil((to - from + 1) / dayMs));

  // 自适应分桶粒度：today -> hour，<= 92 天 -> day，> 92 天 -> week
  const granularity =
    query.range_preset === "today" || effectiveSpanDays <= 2
      ? "hour"
      : effectiveSpanDays <= 92
        ? "day"
        : "week";

  const seriesPoints: UsageSeriesPoint[] = [];
  const bucketIndexByKey = new Map<string, number>();

  if (granularity === "hour") {
    const startBase = getShiftedDayStartUtcMs(from, tzMin);
    for (let h = 0; h < 24; h++) {
      const key = `${pad2(h)}:00`;
      bucketIndexByKey.set(key, seriesPoints.length);
      seriesPoints.push({
        key,
        label: `${pad2(h)}:00`,
        start_ms: startBase + h * 3_600_000,
        end_ms: startBase + (h + 1) * 3_600_000 - 1,
        total_tokens: 0,
        requests: 0,
        cost_usd: 0,
        by_runtime: {},
      });
    }
    for (const r of filteredRows) {
      const h = toShiftedDate(r.at_ms, tzMin).getUTCHours();
      const pt = seriesPoints[h];
      if (!pt) continue;
      const tok = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
      pt.total_tokens += tok;
      pt.requests += r.requests;
      pt.cost_usd += r.cost_usd;
      pt.by_runtime[r.runtime_id] = (pt.by_runtime[r.runtime_id] ?? 0) + tok;
    }
  } else if (granularity === "day") {
    const startDay = getShiftedDayStartUtcMs(from, tzMin);
    const endDay = getShiftedDayStartUtcMs(to, tzMin);
    for (let cursor = startDay; cursor <= endDay; cursor += dayMs) {
      const d = toShiftedDate(cursor + 43_200_000, tzMin);
      const key = formatShiftedDateKey(d);
      bucketIndexByKey.set(key, seriesPoints.length);
      seriesPoints.push({
        key,
        label: `${d.getUTCMonth() + 1}/${d.getUTCDate()}`,
        start_ms: cursor,
        end_ms: cursor + dayMs - 1,
        total_tokens: 0,
        requests: 0,
        cost_usd: 0,
        by_runtime: {},
      });
    }
    for (const r of filteredRows) {
      const key = formatShiftedDateKey(toShiftedDate(r.at_ms, tzMin));
      const idx = bucketIndexByKey.get(key);
      if (idx === undefined) continue;
      const pt = seriesPoints[idx];
      const tok = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
      pt.total_tokens += tok;
      pt.requests += r.requests;
      pt.cost_usd += r.cost_usd;
      pt.by_runtime[r.runtime_id] = (pt.by_runtime[r.runtime_id] ?? 0) + tok;
    }
  } else {
    // 按周（周一为起始）分桶
    const getWeekStartUtc = (ms: number): number => {
      const dayStart = getShiftedDayStartUtcMs(ms, tzMin);
      const dow = toShiftedDate(dayStart + 43_200_000, tzMin).getUTCDay();
      const offsetFromMon = (dow + 6) % 7;
      return dayStart - offsetFromMon * dayMs;
    };
    const firstWeek = getWeekStartUtc(from);
    const lastWeek = getWeekStartUtc(to);
    for (let w = firstWeek; w <= lastWeek; w += 7 * dayMs) {
      const d = toShiftedDate(w + 43_200_000, tzMin);
      const key = formatShiftedDateKey(d);
      bucketIndexByKey.set(key, seriesPoints.length);
      seriesPoints.push({
        key,
        label: `${d.getUTCMonth() + 1}/${d.getUTCDate()}`,
        start_ms: w,
        end_ms: w + 7 * dayMs - 1,
        total_tokens: 0,
        requests: 0,
        cost_usd: 0,
        by_runtime: {},
      });
    }
    for (const r of filteredRows) {
      const wStart = getWeekStartUtc(r.at_ms);
      const key = formatShiftedDateKey(toShiftedDate(wStart + 43_200_000, tzMin));
      const idx = bucketIndexByKey.get(key);
      if (idx === undefined) continue;
      const pt = seriesPoints[idx];
      const tok = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
      pt.total_tokens += tok;
      pt.requests += r.requests;
      pt.cost_usd += r.cost_usd;
      pt.by_runtime[r.runtime_id] = (pt.by_runtime[r.runtime_id] ?? 0) + tok;
    }
  }

  let peakTokens = 0;
  let peakLabel: string | null = null;
  let activePeriods = 0;
  let seriesSum = 0;
  for (const pt of seriesPoints) {
    seriesSum += pt.total_tokens;
    if (pt.total_tokens > 0) activePeriods += 1;
    if (pt.total_tokens > peakTokens) {
      peakTokens = pt.total_tokens;
      peakLabel = pt.label;
    }
  }
  const avgTokens = seriesPoints.length > 0 ? seriesSum / seriesPoints.length : 0;

  // Spark 微柱（最多压缩成 24 点）
  const sparkMax = 24;
  const sparkStep = Math.max(1, Math.ceil(seriesPoints.length / sparkMax));
  const spark: UsageSummaryPayload["spark"] = [];
  for (let i = 0; i < seriesPoints.length; i += sparkStep) {
    const slice = seriesPoints.slice(i, i + sparkStep);
    spark.push({
      label: slice[0]?.label ?? "",
      tokens: slice.reduce((a, b) => a + b.total_tokens, 0),
      requests: slice.reduce((a, b) => a + b.requests, 0),
      cost_usd: slice.reduce((a, b) => a + b.cost_usd, 0),
    });
  }

  // by_runtime_totals（降序）
  const runtimeTotalMap = new Map<
    string,
    { runtime_id: string; total_tokens: number; requests: number; cost_usd: number }
  >();
  for (const r of filteredRows) {
    const tok = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
    const prev = runtimeTotalMap.get(r.runtime_id) ?? {
      runtime_id: r.runtime_id,
      total_tokens: 0,
      requests: 0,
      cost_usd: 0,
    };
    prev.total_tokens += tok;
    prev.requests += r.requests;
    prev.cost_usd += r.cost_usd;
    runtimeTotalMap.set(r.runtime_id, prev);
  }
  const byRuntimeTotals = Array.from(runtimeTotalMap.values()).sort(
    (a, b) => b.total_tokens - a.total_tokens
  );

  // Breakdowns
  const breakdowns = {
    models: buildBreakdownList(filteredRows, (r) => r.model || "unknown", (id) => id),
    projects: buildBreakdownList(
      filteredRows,
      (r) => r.project_path || "",
      (id) => id || "未归属项目"
    ),
    runtimes: buildBreakdownList(filteredRows, (r) => r.runtime_id, (id) => id),
    kinds: buildBreakdownList(filteredRows, (r) => r.kind, (id) => id),
  };

  // 近 12 个月活动热力图（应用除时间范围外的筛选条件，保持 52 周完整上下文）
  const heatmapFiltered = scopedRows.filter((r) => {
    if (query.runtime_id && r.runtime_id !== query.runtime_id) return false;
    if (query.model && r.model !== query.model) return false;
    if (query.project_path != null && query.project_path !== "" && r.project_path !== query.project_path) {
      return false;
    }
    if (query.kind && r.kind !== query.kind) return false;
    return true;
  });

  const heatStart = todayStart - 364 * dayMs;
  const heatMap = new Map<string, { tokens: number; requests: number; cost: number }>();
  for (const r of heatmapFiltered) {
    if (r.at_ms < heatStart) continue;
    const key = formatShiftedDateKey(toShiftedDate(r.at_ms, tzMin));
    const cur = heatMap.get(key) ?? { tokens: 0, requests: 0, cost: 0 };
    cur.tokens += r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
    cur.requests += r.requests;
    cur.cost += r.cost_usd;
    heatMap.set(key, cur);
  }
  const nonZeroDayTokens = Array.from(heatMap.values())
    .map((v) => v.tokens)
    .filter((v) => v > 0)
    .sort((a, b) => a - b);
  const quantile = (q: number): number => {
    if (nonZeroDayTokens.length === 0) return 0;
    const idx = Math.min(
      nonZeroDayTokens.length - 1,
      Math.floor(nonZeroDayTokens.length * q)
    );
    return nonZeroDayTokens[idx];
  };
  const q1 = quantile(0.25);
  const q2 = quantile(0.5);
  const q3 = quantile(0.8);

  const activity12m: UsageActivityDay[] = [];
  for (let i = 364; i >= 0; i--) {
    const dMs = todayStart - i * dayMs + 43_200_000;
    const d = toShiftedDate(dMs, tzMin);
    const dateKey = formatShiftedDateKey(d);
    const stat = heatMap.get(dateKey) ?? { tokens: 0, requests: 0, cost: 0 };
    let level = 0;
    if (stat.tokens > 0) {
      if (stat.tokens <= q1) level = 1;
      else if (stat.tokens <= q2) level = 2;
      else if (stat.tokens <= q3) level = 3;
      else level = 4;
    }
    activity12m.push({
      date: dateKey,
      weekday: (d.getUTCDay() + 6) % 7,
      total_tokens: stat.tokens,
      requests: stat.requests,
      cost_usd: stat.cost,
      level,
      is_today: dateKey === todayKey,
    });
  }

  // 24 小时分布 + 自动计算连续 4 小时高峰窗口
  const hours: UsageHourBucket[] = Array.from({ length: 24 }, (_, hour) => ({
    hour,
    total_tokens: 0,
    requests: 0,
    cost_usd: 0,
    share: 0,
  }));
  let hourlyGrandTotal = 0;
  for (const r of filteredRows) {
    const h = toShiftedDate(r.at_ms, tzMin).getUTCHours();
    const tok = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
    hours[h].total_tokens += tok;
    hours[h].requests += r.requests;
    hours[h].cost_usd += r.cost_usd;
    hourlyGrandTotal += tok;
  }
  for (const b of hours) {
    b.share = hourlyGrandTotal > 0 ? b.total_tokens / hourlyGrandTotal : 0;
  }

  const windowSize = 4;
  let peakStart = 14;
  let peakEnd = 17;
  let peakWindowTokens = 0;
  for (let start = 0; start <= 24 - windowSize; start++) {
    let sum = 0;
    for (let k = 0; k < windowSize; k++) {
      sum += hours[start + k].total_tokens;
    }
    if (sum > peakWindowTokens) {
      peakWindowTokens = sum;
      peakStart = start;
      peakEnd = start + windowSize - 1;
    }
  }

  return {
    hero: {
      today_tokens: todayTokens,
      today_cost_usd: todayCost,
      last_30d_tokens: last30dTokens,
      last_30d_cost_usd: last30dCost,
      daily_30d: daily30d,
    },
    range: {
      preset: query.range_preset,
      from_ms: from,
      to_ms: to,
      first_at_ms: firstAtMs,
      prices_as_of: MOCK_PRICES_AS_OF,
    },
    totals: {
      input,
      output,
      reasoning,
      cache_read: cacheRead,
      cache_write: cacheWrite,
      cache_write_1h: cacheWrite1h,
      total_tokens: totalTokens,
      requests,
      unknown_requests: unknownRequests,
      turns,
      cost_usd: costUsd,
      unpriced_tokens: unpricedTokens,
      cache_saved_usd: cacheSavedUsd,
      cache_share: totalTokens > 0 ? cacheRead / totalTokens : 0,
      active_days: activeDaySet.size,
      span_days: effectiveSpanDays,
    },
    spark,
    series: {
      granularity,
      points: seriesPoints,
      avg_tokens: avgTokens,
      active_periods: activePeriods,
      total_periods: seriesPoints.length,
      peak_label: peakLabel,
      peak_tokens: peakTokens,
    },
    by_runtime_totals: byRuntimeTotals,
    breakdowns,
    activity_12m: activity12m,
    hourly: {
      hours,
      peak_start: peakStart,
      peak_end: peakEnd,
      peak_tokens: peakWindowTokens,
      peak_share: hourlyGrandTotal > 0 ? peakWindowTokens / hourlyGrandTotal : 0,
    },
    sources_used: sourcesUsed,
  };
}

function buildMockUsageStatus(): UsageStatusPayload {
  const all = getMockUsageRecords();
  const disabledSet = new Set(mockUsageSettings.disabled_runtimes);
  let globalFirst: number | null = null;

  const sources: UsageLogSourceStatus[] = ALL_MOCK_LOG_SOURCES.map((spec) => {
    const rtRows = all.filter((r) => r.source === "log" && r.runtime_id === spec.runtime_id);
    const customPaths = mockUsageSettings.custom_paths[spec.runtime_id] ?? [];
    const enabled = mockUsageSettings.scan_local_logs && !disabledSet.has(spec.runtime_id);

    let firstAt: number | null = null;
    let lastAt: number | null = null;
    let reqs = 0;
    for (const r of rtRows) {
      reqs += r.requests;
      if (firstAt === null || r.at_ms < firstAt) firstAt = r.at_ms;
      if (lastAt === null || r.at_ms > lastAt) lastAt = r.at_ms;
    }
    if (firstAt !== null && (globalFirst === null || firstAt < globalFirst)) {
      globalFirst = firstAt;
    }

    const status = !enabled
      ? "disabled"
      : spec.discovered || customPaths.length > 0
        ? "discovered"
        : "not_found";

    return {
      runtime_id: spec.runtime_id,
      enabled,
      status,
      default_paths: spec.default_paths,
      custom_paths: customPaths,
      matched_files: enabled ? spec.files + customPaths.length * 3 : 0,
      imported_requests: enabled ? reqs : 0,
      first_at_ms: enabled ? firstAt : null,
      last_at_ms: enabled ? lastAt : null,
      last_scan_at_ms: enabled ? mockUsageLastScanAtMs : null,
      error: null,
    };
  });

  return {
    enabled: mockUsageSettings.scan_local_logs,
    scanning: false,
    scan_progress: null,
    last_scan_at_ms: mockUsageLastScanAtMs,
    first_at_ms: globalFirst,
    settings: {
      scan_local_logs: mockUsageSettings.scan_local_logs,
      disabled_runtimes: [...mockUsageSettings.disabled_runtimes],
      custom_paths: Object.fromEntries(
        Object.entries(mockUsageSettings.custom_paths).map(([k, v]) => [k, [...v]])
      ),
    },
    sources,
  };
}

function buildMockUsageExport(format: ExportFormat, query: UsageSummaryQuery): string {
  const summary = buildMockUsageSummary(query);
  if (format === "json") {
    return JSON.stringify(
      {
        exported_at: new Date().toISOString(),
        query,
        range: summary.range,
        totals: summary.totals,
        breakdowns: summary.breakdowns,
        series: summary.series,
      },
      null,
      2
    );
  }
  const escapeCsv = (val: string | number): string => {
    const s = String(val);
    return /[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  const header = [
    "周期",
    "开始时间戳(ms)",
    "结束时间戳(ms)",
    "总Token",
    "请求数",
    "估算费用(USD)",
  ];
  const lines = [
    header.map(escapeCsv).join(","),
    ...summary.series.points.map((pt) =>
      [
        pt.label,
        pt.start_ms,
        pt.end_ms,
        pt.total_tokens,
        pt.requests,
        pt.cost_usd.toFixed(4),
      ]
        .map(escapeCsv)
        .join(",")
    ),
  ];
  return `\uFEFF${lines.join("\n")}\n`;
}

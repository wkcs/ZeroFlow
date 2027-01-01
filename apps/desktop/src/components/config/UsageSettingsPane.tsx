import { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertCircle,
  ChevronDown,
  ChevronRight,
  FolderPlus,
  HardDrive,
  Plus,
  RefreshCw,
  RotateCcw,
  Trash2,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../../api";
import { isImeKeyEvent } from "../../utils/ime";
import type {
  LogDiscoveryStatus,
  RuntimeView,
  UsageLogSourceStatus,
  UsageSettings,
  UsageStatusPayload,
} from "../../types";
import { resolveRuntimeDisplayName } from "../../utils/runtimeDisplay";
import {
  formatCompactTokens,
  formatDateRangeText,
  formatExactNumber,
  formatSingleDayCn,
} from "../ops/usageFormat";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  RuntimeBrandIcon,
  Switch,
  SwitchRow,
  toast,
} from "../ui";

export interface UsageSettingsPaneProps {
  runtimeConfigs: RuntimeView[];
}

const STATUS_BADGE_MAP: Record<
  LogDiscoveryStatus,
  { label: string; variant: "ok" | "neutral" | "err" }
> = {
  discovered: { label: "已发现", variant: "ok" },
  not_found: { label: "未检测到", variant: "neutral" },
  disabled: { label: "已停用", variant: "neutral" },
  error: { label: "读取异常", variant: "err" },
};

function formatSyncTime(ms: number | null): string {
  if (!ms || !Number.isFinite(ms)) return "尚未同步";
  const d = new Date(ms);
  const pad = (n: number) => (n < 10 ? `0${n}` : String(n));
  return `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()} ${pad(d.getHours())}:${pad(
    d.getMinutes()
  )}:${pad(d.getSeconds())}`;
}

/**
 * 设置页「用量统计」配置面板：
 * - 总开关控制是否扫描本机外部 CLI 会话日志；
 * - 支持立即增量扫描与强制清空游标重建日志索引；
 * - 逐运行时展示日志发现状态、已导入请求数、覆盖日期跨度、单运行时开关与自定义日志路径管理。
 */
export function UsageSettingsPane({ runtimeConfigs }: UsageSettingsPaneProps) {
  const [status, setStatus] = useState<UsageStatusPayload | null>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [scanningTarget, setScanningTarget] = useState<string | null>(null);
  const [rebuilding, setRebuilding] = useState(false);
  const [expandedPaths, setExpandedPaths] = useState<Record<string, boolean>>({});
  const [pathDrafts, setPathDrafts] = useState<Record<string, string>>({});

  const loadStatus = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const next = await api.getUsageStatus();
      setStatus(next);
    } catch (e) {
      if (!silent) toast.err(`加载用量日志源状态失败：${String(e)}`);
    } finally {
      if (!silent) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadStatus(false);
    let unlisten: (() => void) | null = null;
    void subscribeTauriEvent("zeroflow://usage-updated", () => {
      void loadStatus(true);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, [loadStatus]);

  // 后台正在扫描时轻量轮询进度，直到扫描结束
  useEffect(() => {
    if (!status?.scanning) return;
    const timer = window.setInterval(() => {
      void loadStatus(true);
    }, 1500);
    return () => window.clearInterval(timer);
  }, [status?.scanning, loadStatus]);

  const persistSettings = useCallback(async (nextSettings: UsageSettings, okMessage?: string) => {
    setSaving(true);
    try {
      const updated = await api.saveUsageSettings(nextSettings);
      setStatus(updated);
      if (okMessage) toast.ok(okMessage);
    } catch (e) {
      toast.err(`保存用量配置失败：${String(e)}`);
    } finally {
      setSaving(false);
    }
  }, []);

  const handleToggleScanAll = (checked: boolean) => {
    if (!status) return;
    void persistSettings(
      {
        ...status.settings,
        scan_local_logs: checked,
      },
      checked ? "已开启本机 CLI 日志增量扫描" : "已关闭本机 CLI 日志扫描，仅统计 ZeroFlow 自身记录"
    );
  };

  const handleToggleRuntime = (runtimeId: string, enabled: boolean) => {
    if (!status) return;
    const disabledSet = new Set(status.settings.disabled_runtimes);
    if (enabled) disabledSet.delete(runtimeId);
    else disabledSet.add(runtimeId);
    const label = resolveRuntimeDisplayName(runtimeConfigs, runtimeId);
    void persistSettings(
      {
        ...status.settings,
        disabled_runtimes: Array.from(disabledSet),
      },
      enabled ? `已启用 ${label} 日志扫描` : `已停用 ${label} 日志扫描`
    );
  };

  const handleAddCustomPath = (runtimeId: string) => {
    if (!status) return;
    const raw = (pathDrafts[runtimeId] ?? "").trim();
    if (!raw) {
      toast.warn("请输入有效的日志目录或文件路径");
      return;
    }
    const currentList = status.settings.custom_paths[runtimeId] ?? [];
    if (currentList.includes(raw)) {
      toast.info("该路径已在自定义扫描列表中");
      return;
    }
    const nextCustomPaths: Record<string, string[]> = {
      ...status.settings.custom_paths,
      [runtimeId]: [...currentList, raw],
    };
    setPathDrafts((prev) => ({ ...prev, [runtimeId]: "" }));
    void persistSettings(
      {
        ...status.settings,
        custom_paths: nextCustomPaths,
      },
      "已添加自定义日志路径并触发扫描"
    );
  };

  const handleRemoveCustomPath = (runtimeId: string, targetPath: string) => {
    if (!status) return;
    const currentList = status.settings.custom_paths[runtimeId] ?? [];
    const nextList = currentList.filter((p) => p !== targetPath);
    const nextCustomPaths: Record<string, string[]> = { ...status.settings.custom_paths };
    if (nextList.length > 0) nextCustomPaths[runtimeId] = nextList;
    else delete nextCustomPaths[runtimeId];
    void persistSettings(
      {
        ...status.settings,
        custom_paths: nextCustomPaths,
      },
      "已移除自定义日志路径"
    );
  };

  const handleTriggerScan = async (runtimeId: string | null, fullRebuild = false) => {
    if (fullRebuild) setRebuilding(true);
    else setScanningTarget(runtimeId ?? "__all__");
    try {
      const updated = await api.triggerUsageScan(runtimeId, fullRebuild);
      setStatus(updated);
      if (fullRebuild) {
        toast.ok("已触发全量日志索引重建");
      } else if (runtimeId) {
        toast.ok(`已完成 ${resolveRuntimeDisplayName(runtimeConfigs, runtimeId)} 增量扫描`);
      } else {
        toast.ok("已完成本机 CLI 日志增量扫描");
      }
    } catch (e) {
      toast.err(`触发日志扫描失败：${String(e)}`);
    } finally {
      setRebuilding(false);
      setScanningTarget(null);
    }
  };

  const summaryStats = useMemo(() => {
    const list = status?.sources ?? [];
    const discovered = list.filter((s) => s.status === "discovered").length;
    const totalRequests = list.reduce((acc, s) => acc + s.imported_requests, 0);
    return { total: list.length, discovered, totalRequests };
  }, [status]);

  if (loading && !status) {
    return (
      <Card variant="well" padding="lg">
        <div className="zf-usage-settings-loading">正在加载用量统计配置…</div>
      </Card>
    );
  }

  if (!status) {
    return (
      <Card variant="well" padding="lg">
        <EmptyState
          icon={<HardDrive size={18} strokeWidth={1.5} />}
          title="未能读取用量状态"
          action={
            <Button variant="secondary" size="sm" onClick={() => void loadStatus(false)}>
              重新加载
            </Button>
          }
        />
      </Card>
    );
  }

  const scanProgressText = status.scanning
    ? status.scan_progress
      ? `正在扫描 ${
          status.scan_progress.current_runtime
            ? resolveRuntimeDisplayName(runtimeConfigs, status.scan_progress.current_runtime)
            : "本机日志"
        } · ${status.scan_progress.files_done}/${status.scan_progress.files_total} 文件`
      : "正在同步本机日志…"
    : `上次同步 ${formatSyncTime(status.last_scan_at_ms)}${
        status.first_at_ms ? ` · 最早记录 ${formatSingleDayCn(status.first_at_ms)}` : ""
      }`;

  return (
    <div className="zf-usage-settings-root">
      {/* 顶部总控与索引操作卡片 */}
      <Card padding="md" className="zf-usage-settings-hero">
        <SwitchRow
          label="扫描本机 CLI 日志"
          description="关闭后仅统计 ZeroFlow 自身记录"
          checked={status.settings.scan_local_logs}
          disabled={saving}
          onChange={handleToggleScanAll}
        />

        <div className="zf-usage-settings-actionbar">
          <span className="zf-usage-settings-sync-meta zf-tabular">{scanProgressText}</span>
          <div className="zf-usage-settings-actions">
            <Button
              variant="secondary"
              size="sm"
              disabled={!status.settings.scan_local_logs || status.scanning || scanningTarget !== null || rebuilding}
              onClick={() => void handleTriggerScan(null, false)}
            >
              <RefreshCw
                size={13}
                strokeWidth={1.5}
                className={status.scanning || scanningTarget === "__all__" ? "zf-spin" : ""}
              />
              <span>立即扫描</span>
            </Button>
            <Button
              variant="ghost"
              size="sm"
              disabled={!status.settings.scan_local_logs || status.scanning || rebuilding}
              title="清空日志游标并重算索引"
              onClick={() => void handleTriggerScan(null, true)}
            >
              <RotateCcw size={13} strokeWidth={1.5} className={rebuilding ? "zf-spin" : ""} />
              <span>重建索引</span>
            </Button>
          </div>
        </div>
      </Card>

      {/* 运行时日志源列表 */}
      <div className="zf-usage-settings-section-head">
        <h4 className="zf-usage-settings-section-title">本机 CLI 日志源</h4>
        <span className="zf-usage-settings-section-meta zf-tabular">
          已发现 {summaryStats.discovered}/{summaryStats.total} 个运行时 · 累计导入{" "}
          {formatCompactTokens(summaryStats.totalRequests)} 条请求
        </span>
      </div>

      <div className="zf-usage-settings-list">
        {status.sources.map((src: UsageLogSourceStatus) => {
          const displayName = resolveRuntimeDisplayName(runtimeConfigs, src.runtime_id);
          const isFallbackId = displayName === src.runtime_id;
          const badgeInfo = STATUS_BADGE_MAP[src.status] ?? STATUS_BADGE_MAP.not_found;
          const isExpanded = Boolean(expandedPaths[src.runtime_id]);
          const isScanningThis = scanningTarget === src.runtime_id;
          const globalDisabled = !status.settings.scan_local_logs;
          const customList = status.settings.custom_paths[src.runtime_id] ?? src.custom_paths;
          const hasRange = src.first_at_ms !== null && src.last_at_ms !== null;

          return (
            <Card
              key={src.runtime_id}
              padding="md"
              className={`zf-usage-source-card ${globalDisabled || !src.enabled ? "is-muted" : ""}`}
            >
              <div className="zf-usage-source-head">
                <div className="zf-usage-source-ident">
                  <RuntimeBrandIcon runtimeId={src.runtime_id} size={15} />
                  <span
                    className={`zf-usage-source-name ${isFallbackId ? "zf-mono" : ""}`}
                    title={isFallbackId ? src.runtime_id : `${displayName} (${src.runtime_id})`}
                  >
                    {displayName}
                  </span>
                  <Badge variant={badgeInfo.variant}>{badgeInfo.label}</Badge>
                  {customList.length > 0 && (
                    <Badge variant="neutral" mono>
                      +{customList.length} 自定义路径
                    </Badge>
                  )}
                </div>

                <div className="zf-usage-source-controls">
                  <Button
                    variant="ghost"
                    size="icon"
                    disabled={globalDisabled || !src.enabled || status.scanning || isScanningThis}
                    title={`立即扫描 ${displayName} 日志`}
                    aria-label={`立即扫描 ${displayName} 日志`}
                    onClick={() => void handleTriggerScan(src.runtime_id, false)}
                  >
                    <RefreshCw
                      size={13}
                      strokeWidth={1.5}
                      className={isScanningThis ? "zf-spin" : ""}
                    />
                  </Button>
                  <Switch
                    checked={src.enabled && !globalDisabled}
                    disabled={globalDisabled || saving}
                    ariaLabel={`启用 ${displayName} 日志扫描`}
                    title={globalDisabled ? "请先开启顶部总开关" : `切换 ${displayName} 日志扫描`}
                    onChange={(checked) => handleToggleRuntime(src.runtime_id, checked)}
                  />
                </div>
              </div>

              <div className="zf-usage-source-stats zf-tabular">
                <span>匹配文件 {formatExactNumber(src.matched_files)}</span>
                <span className="zf-usage-dot-sep">·</span>
                <span title={`精确请求数：${formatExactNumber(src.imported_requests)}`}>
                  已导入 {formatCompactTokens(src.imported_requests)} 请求
                </span>
                {hasRange && (
                  <>
                    <span className="zf-usage-dot-sep">·</span>
                    <span>覆盖 {formatDateRangeText(src.first_at_ms!, src.last_at_ms!)}</span>
                  </>
                )}
              </div>

              {src.error && (
                <div className="zf-usage-source-error" role="alert">
                  <AlertCircle size={13} strokeWidth={1.5} />
                  <span>{src.error}</span>
                </div>
              )}

              <div className="zf-usage-source-paths-bar">
                <span className="zf-usage-source-default-path zf-mono" title={src.default_paths.join("\n")}>
                  {src.default_paths[0] ?? "自动发现默认目录"}
                  {src.default_paths.length > 1 ? ` 等 ${src.default_paths.length} 处` : ""}
                </span>
                <button
                  type="button"
                  className="zf-usage-source-expand-btn"
                  onClick={() =>
                    setExpandedPaths((prev) => ({
                      ...prev,
                      [src.runtime_id]: !prev[src.runtime_id],
                    }))
                  }
                >
                  {isExpanded ? (
                    <ChevronDown size={13} strokeWidth={1.5} />
                  ) : (
                    <ChevronRight size={13} strokeWidth={1.5} />
                  )}
                  <span>自定义路径</span>
                </button>
              </div>

              {isExpanded && (
                <div className="zf-usage-source-paths-panel">
                  {src.default_paths.length > 0 && (
                    <div className="zf-usage-path-group">
                      <span className="zf-usage-path-group-label">默认扫描位置（只读）</span>
                      {src.default_paths.map((p) => (
                        <div key={p} className="zf-usage-path-row is-readonly">
                          <span className="zf-mono zf-usage-path-text" title={p}>
                            {p}
                          </span>
                        </div>
                      ))}
                    </div>
                  )}

                  <div className="zf-usage-path-group">
                    <span className="zf-usage-path-group-label">额外自定义目录或文件</span>
                    {customList.length === 0 ? (
                      <div className="zf-usage-path-empty">暂未添加自定义日志路径</div>
                    ) : (
                      customList.map((p) => (
                        <div key={p} className="zf-usage-path-row">
                          <span className="zf-mono zf-usage-path-text" title={p}>
                            {p}
                          </span>
                          <Button
                            variant="ghost"
                            size="icon"
                            disabled={saving}
                            title={`移除路径 ${p}`}
                            aria-label={`移除路径 ${p}`}
                            onClick={() => handleRemoveCustomPath(src.runtime_id, p)}
                          >
                            <Trash2 size={12} strokeWidth={1.5} />
                          </Button>
                        </div>
                      ))
                    )}

                    <div className="zf-usage-path-add-row">
                      <Input
                        leftIcon={<FolderPlus size={13} strokeWidth={1.5} />}
                        placeholder="日志目录或文件路径"
                        aria-label={`为 ${displayName} 添加自定义日志路径`}
                        value={pathDrafts[src.runtime_id] ?? ""}
                        disabled={saving}
                        onChange={(e) =>
                          setPathDrafts((prev) => ({
                            ...prev,
                            [src.runtime_id]: e.target.value,
                          }))
                        }
                        onKeyDown={(e) => {
                          if (isImeKeyEvent(e)) return;
                          if (e.key === "Enter") {
                            e.preventDefault();
                            handleAddCustomPath(src.runtime_id);
                          }
                        }}
                      />
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={saving || !(pathDrafts[src.runtime_id] ?? "").trim()}
                        onClick={() => handleAddCustomPath(src.runtime_id)}
                      >
                        <Plus size={13} strokeWidth={1.5} />
                        <span>添加</span>
                      </Button>
                    </div>
                  </div>
                </div>
              )}
            </Card>
          );
        })}
      </div>
    </div>
  );
}

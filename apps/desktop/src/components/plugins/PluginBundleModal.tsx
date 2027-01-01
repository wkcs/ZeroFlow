import { AlertTriangle, Check, Copy, Layers, ShieldAlert, ShieldCheck } from "lucide-react";
import type {
  BundleApplyOutcome,
  BundlePluginApplyStatus,
  ExportPluginBundleResult,
  SavedBundleRecord,
} from "../../types";
import {
  Badge,
  Button,
  EmptyState,
  Field,
  Input,
  Modal,
  NoticeBanner,
  SegmentedControl,
  Select,
  SwitchRow,
  Textarea,
} from "../ui";

export type BundleModalTab = "saved" | "apply" | "export";

export const BUNDLE_DEFAULT_PROFILE_VALUE = "__default__";

interface PendingPermissionApproval {
  spec: string;
  plugin_name: string;
  origin: string;
  permissions: Record<string, unknown>;
}

interface PendingCargoConfirmation {
  spec: string;
  crate_name: string;
  reasons: string[];
}

export interface PluginBundleModalProps {
  open: boolean;
  onClose: () => void;
  bundleTab: BundleModalTab;
  onChangeTab: (tab: BundleModalTab) => void;
  bundlesLoading: boolean;
  savedBundles: SavedBundleRecord[];
  profileSelections: Record<string, string>;
  onChangeProfileSelection: (bundleId: string, value: string) => void;
  switchingBundleId: string | null;
  switchWarningsByBundle: Record<string, string[]>;
  onSwitchBundleProfile: (rec: SavedBundleRecord) => void;
  applyingBundle: boolean;
  applyContent: string;
  onChangeApplyContent: (next: string) => void;
  applyProfile: string;
  onChangeApplyProfile: (next: string) => void;
  applyOutcome: BundleApplyOutcome | null;
  bundleApplyFlags: { approvePermissions: boolean; confirmCargoBuild: boolean };
  pendingBundlePermissions: PendingPermissionApproval[];
  pendingBundleCargo: PendingCargoConfirmation[];
  pendingBundleFailed: Extract<BundlePluginApplyStatus, { status: "failed" }>[];
  onSubmitApplyBundle: (flags: { approvePermissions: boolean; confirmCargoBuild: boolean }) => void;
  formatPermissionValue: (value: unknown) => string;
  exportingBundle: boolean;
  exportId: string;
  onChangeExportId: (next: string) => void;
  exportName: string;
  onChangeExportName: (next: string) => void;
  exportVersion: string;
  onChangeExportVersion: (next: string) => void;
  exportDescription: string;
  onChangeExportDescription: (next: string) => void;
  exportIncludeAssets: boolean;
  onChangeExportIncludeAssets: (next: boolean) => void;
  exportedBundle: ExportPluginBundleResult | null;
  copiedBundleToml: boolean;
  onExportBundle: () => void;
  onCopyExportedToml: () => void;
}

/** 「环境组合包（zf.bundle）」管理弹窗：支持查看/切换 Profile、导入应用配方与导出 TOML 配方。 */
export function PluginBundleModal(props: PluginBundleModalProps) {
  const {
    open,
    onClose,
    bundleTab,
    onChangeTab,
    bundlesLoading,
    savedBundles,
    profileSelections,
    onChangeProfileSelection,
    switchingBundleId,
    switchWarningsByBundle,
    onSwitchBundleProfile,
    applyingBundle,
    applyContent,
    onChangeApplyContent,
    applyProfile,
    onChangeApplyProfile,
    applyOutcome,
    bundleApplyFlags,
    pendingBundlePermissions,
    pendingBundleCargo,
    pendingBundleFailed,
    onSubmitApplyBundle,
    formatPermissionValue,
    exportingBundle,
    exportId,
    onChangeExportId,
    exportName,
    onChangeExportName,
    exportVersion,
    onChangeExportVersion,
    exportDescription,
    onChangeExportDescription,
    exportIncludeAssets,
    onChangeExportIncludeAssets,
    exportedBundle,
    copiedBundleToml,
    onExportBundle,
    onCopyExportedToml,
  } = props;

  return (
    <Modal
      open={open}
      onClose={onClose}
      title="环境组合包（zf.bundle）"
      subtitle="将多语言代码插件、非敏感默认配置叠加层与关联 .zfw 资产包打包导出、应用或热切换 Profile"
      size="lg"
      footer={
        <Button
          variant="secondary"
          size="sm"
          disabled={applyingBundle || exportingBundle || switchingBundleId !== null}
          onClick={onClose}
        >
          关闭
        </Button>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
        <SegmentedControl<BundleModalTab>
          value={bundleTab}
          onChange={onChangeTab}
          options={[
            {
              value: "saved",
              label: "已保存组合包",
              count: savedBundles.length,
            },
            {
              value: "apply",
              label: "导入 / 应用配方",
            },
            {
              value: "export",
              label: "导出当前环境",
            },
          ]}
        />

        {bundleTab === "saved" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            {bundlesLoading ? (
              <div
                style={{
                  padding: 16,
                  fontSize: "var(--zf-text-xs)",
                  color: "var(--zf-text-muted)",
                  textAlign: "center",
                }}
              >
                正在加载已保存组合包…
              </div>
            ) : savedBundles.length === 0 ? (
              <EmptyState
                icon={<Layers size={18} strokeWidth={1.5} />}
                title="暂无已保存的环境组合包"
                description="可切换到「导入 / 应用配方」粘贴团队配方，或先在「导出当前环境」生成一份可分享的 TOML 配方。"
              />
            ) : (
              savedBundles.map((rec) => {
                const profileEntries = Object.entries(rec.manifest.profiles ?? {});
                const selectedProfile =
                  profileSelections[rec.manifest.id] ??
                  rec.active_profile ??
                  BUNDLE_DEFAULT_PROFILE_VALUE;
                const isSwitching = switchingBundleId === rec.manifest.id;
                const profileOptions = [
                  {
                    value: BUNDLE_DEFAULT_PROFILE_VALUE,
                    label: "默认基础配置",
                  },
                  ...profileEntries.map(([key, prof]) => ({
                    value: key,
                    label: prof.description ? `${key} — ${prof.description}` : key,
                  })),
                ];

                return (
                  <div
                    key={rec.manifest.id}
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      padding: 12,
                      borderRadius: "var(--zf-radius-md)",
                      background: "var(--zf-bg-surface)",
                      border: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        flexWrap: "wrap",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                        <span
                          style={{
                            fontSize: "var(--zf-text-sm)",
                            fontWeight: 600,
                            color: "var(--zf-text-primary)",
                          }}
                        >
                          {rec.manifest.name}
                        </span>
                        <code
                          className="zf-mono"
                          style={{
                            fontSize: "var(--zf-text-xs)",
                            color: "var(--zf-text-muted)",
                          }}
                        >
                          {rec.manifest.id}
                        </code>
                        <Badge variant="neutral" mono>
                          v{rec.manifest.version}
                        </Badge>
                      </div>

                      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                        <Badge variant={rec.active_profile ? "info" : "neutral"}>
                          Profile：{rec.active_profile ?? "默认基础配置"}
                        </Badge>
                        <Badge variant="neutral">
                          插件 <span className="zf-tabular">{rec.manifest.plugins.length}</span>
                        </Badge>
                        <Badge variant="neutral">
                          资产包{" "}
                          <span className="zf-tabular">
                            {rec.manifest.asset_packages.length}
                          </span>
                        </Badge>
                      </div>
                    </div>

                    {rec.manifest.description && (
                      <div
                        style={{
                          fontSize: "var(--zf-text-xs)",
                          color: "var(--zf-text-secondary)",
                          lineHeight: 1.5,
                        }}
                      >
                        {rec.manifest.description}
                      </div>
                    )}

                    {profileEntries.length > 0 && (
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          gap: 8,
                          paddingTop: 4,
                          borderTop: "1px solid var(--zf-border-subtle)",
                        }}
                      >
                        <div style={{ flex: 1, minWidth: 0 }}>
                          <Select
                            value={selectedProfile}
                            options={profileOptions}
                            disabled={isSwitching}
                            aria-label={`选择组合包 ${rec.manifest.name} 的目标 Profile`}
                            onValueChange={(nextVal) =>
                              onChangeProfileSelection(rec.manifest.id, nextVal)
                            }
                          />
                        </div>
                        <Button
                          variant="primary"
                          size="sm"
                          disabled={isSwitching}
                          onClick={() => onSwitchBundleProfile(rec)}
                        >
                          {isSwitching ? "切换中…" : "切换 Profile"}
                        </Button>
                      </div>
                    )}

                    {(switchWarningsByBundle[rec.manifest.id]?.length ?? 0) > 0 && (
                      <NoticeBanner
                        tone="warn"
                        icon={<AlertTriangle size={14} strokeWidth={1.5} />}
                      >
                        <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                          {switchWarningsByBundle[rec.manifest.id].map((warning, wi) => (
                            <div key={wi}>{warning}</div>
                          ))}
                        </div>
                      </NoticeBanner>
                    )}
                  </div>
                );
              })
            )}
          </div>
        )}

        {bundleTab === "apply" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <NoticeBanner
              tone="info"
              icon={<ShieldCheck size={14} strokeWidth={1.5} />}
            >
              逐插件遵循当前安全策略门禁：严格模式拒载未签名插件，任何明文敏感密钥字段将被自动拦截并保留原有密钥。
            </NoticeBanner>

            <Field label="组合包配方（TOML 或 JSON）" hint="最大 1 MiB">
              <Textarea
                className="zf-mono"
                rows={9}
                disabled={applyingBundle}
                value={applyContent}
                placeholder={`schema = 1\nid = "team-suite"\nname = "团队研发组合包"\nversion = "1.0.0"\n\n[[plugins]]\nspec = "dir:./my-plugin"\nenabled = true`}
                onChange={(e) => onChangeApplyContent(e.target.value)}
              />
            </Field>

            <div style={{ display: "flex", alignItems: "flex-end", gap: 8 }}>
              <div style={{ flex: 1, minWidth: 0 }}>
                <Field label="目标 Profile（可选）" hint="留空则应用默认基础配置">
                  <Input
                    type="text"
                    disabled={applyingBundle}
                    value={applyProfile}
                    placeholder="例如：strict-review"
                    onChange={(e) => onChangeApplyProfile(e.target.value)}
                  />
                </Field>
              </div>
              <Button
                variant="primary"
                size="sm"
                disabled={applyingBundle || !applyContent.trim()}
                onClick={() =>
                  onSubmitApplyBundle({
                    approvePermissions: false,
                    confirmCargoBuild: false,
                  })
                }
              >
                {applyingBundle ? "应用中…" : "应用组合包"}
              </Button>
            </div>

            {applyOutcome && applyOutcome.requires_confirmation && (
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                  padding: 12,
                  borderRadius: "var(--zf-radius-md)",
                  background: "var(--zf-bg-surface)",
                  border: "1px solid var(--zf-border-default)",
                }}
              >
                <NoticeBanner
                  tone="warn"
                  icon={<ShieldAlert size={14} strokeWidth={1.5} />}
                >
                  存在待二次确认的安全项：请仔细核查以下权限或编译期风险后再继续应用。
                </NoticeBanner>

                {pendingBundlePermissions.map((item) => (
                  <div
                    key={`perm:${item.spec}:${item.plugin_name}`}
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 4,
                      padding: 8,
                      borderRadius: "var(--zf-radius-sm)",
                      background: "var(--zf-bg-elevated)",
                      border: "1px solid var(--zf-border-subtle)",
                      fontSize: "var(--zf-text-xs)",
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      <Badge variant="warn">待审批权限</Badge>
                      <strong style={{ fontWeight: 600 }}>{item.plugin_name}</strong>
                      <code className="zf-mono" style={{ color: "var(--zf-text-muted)" }}>
                        {item.origin}
                      </code>
                    </div>
                    {Object.entries(item.permissions ?? {}).map(([k, v]) => (
                      <div key={k} style={{ color: "var(--zf-text-secondary)" }}>
                        <code className="zf-mono">{k}</code>：{formatPermissionValue(v)}
                      </div>
                    ))}
                  </div>
                ))}

                {pendingBundleCargo.map((item) => (
                  <div
                    key={`cargo:${item.spec}:${item.crate_name}`}
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 4,
                      padding: 8,
                      borderRadius: "var(--zf-radius-sm)",
                      background: "var(--zf-bg-elevated)",
                      border: "1px solid var(--zf-border-subtle)",
                      fontSize: "var(--zf-text-xs)",
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      <Badge variant="warn">Cargo 编译风险</Badge>
                      <strong style={{ fontWeight: 600 }}>{item.crate_name}</strong>
                    </div>
                    {item.reasons.map((reason, idx) => (
                      <div key={idx} style={{ color: "var(--zf-text-secondary)" }}>
                        • {reason}
                      </div>
                    ))}
                  </div>
                ))}

                {pendingBundleFailed.map((item, idx) => (
                  <div
                    key={`confirm-failed:${item.spec}:${idx}`}
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 4,
                      padding: 8,
                      borderRadius: "var(--zf-radius-sm)",
                      background: "var(--zf-bg-elevated)",
                      border: "1px solid var(--zf-border-subtle)",
                      fontSize: "var(--zf-text-xs)",
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      <Badge variant="err">失败</Badge>
                      <code className="zf-mono">{item.plugin_name || item.spec}</code>
                    </div>
                    <div style={{ color: "var(--zf-err)" }}>{item.error}</div>
                  </div>
                ))}

                {applyOutcome.asset_warnings.length > 0 && (
                  <NoticeBanner
                    tone="warn"
                    icon={<AlertTriangle size={14} strokeWidth={1.5} />}
                  >
                    {applyOutcome.asset_warnings.join("；")}
                  </NoticeBanner>
                )}

                <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                  <Button
                    variant="primary"
                    size="sm"
                    disabled={applyingBundle}
                    onClick={() =>
                      onSubmitApplyBundle({
                        approvePermissions:
                          bundleApplyFlags.approvePermissions ||
                          pendingBundlePermissions.length > 0,
                        confirmCargoBuild:
                          bundleApplyFlags.confirmCargoBuild ||
                          pendingBundleCargo.length > 0,
                      })
                    }
                  >
                    {applyingBundle
                      ? "确认并应用中…"
                      : pendingBundlePermissions.length > 0 &&
                        pendingBundleCargo.length > 0
                      ? "批准权限并确认编译后继续"
                      : pendingBundlePermissions.length > 0
                      ? "批准权限并继续应用"
                      : "确认编译风险并继续应用"}
                  </Button>
                </div>
              </div>
            )}

            {applyOutcome && !applyOutcome.requires_confirmation && (
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                  padding: 12,
                  borderRadius: "var(--zf-radius-md)",
                  background: "var(--zf-bg-surface)",
                  border: "1px solid var(--zf-border-subtle)",
                  fontSize: "var(--zf-text-xs)",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <Badge variant={applyOutcome.all_succeeded ? "ok" : "warn"}>
                    {applyOutcome.all_succeeded ? "全部应用成功" : "存在失败项"}
                  </Badge>
                  <span style={{ color: "var(--zf-text-secondary)" }}>
                    组合包 <code className="zf-mono">{applyOutcome.bundle_id}</code> · 共处理{" "}
                    <span className="zf-tabular">
                      {applyOutcome.plugin_results.length}
                    </span>{" "}
                    个插件
                  </span>
                </div>

                {applyOutcome.plugin_results.map((item, idx) => {
                  if (item.status === "applied") {
                    return (
                      <div
                        key={`applied:${item.plugin_name}:${idx}`}
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 4,
                          padding: 8,
                          borderRadius: "var(--zf-radius-sm)",
                          background: "var(--zf-bg-elevated)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                          <Badge variant="ok">已应用</Badge>
                          <code className="zf-mono">{item.plugin_name}</code>
                          <Badge variant="neutral">
                            {item.enabled ? "已启用" : "已禁用"}
                          </Badge>
                          {item.config_applied && <Badge variant="info">配置已叠加</Badge>}
                        </div>
                        {item.warnings.map((w, wi) => (
                          <div key={wi} style={{ color: "var(--zf-warn)" }}>
                            告警：{w}
                          </div>
                        ))}
                      </div>
                    );
                  }
                  if (item.status === "failed") {
                    return (
                      <div
                        key={`failed:${item.spec}:${idx}`}
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 4,
                          padding: 8,
                          borderRadius: "var(--zf-radius-sm)",
                          background: "var(--zf-bg-elevated)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                          <Badge variant="err">失败</Badge>
                          <code className="zf-mono">
                            {item.plugin_name || item.spec}
                          </code>
                        </div>
                        <div style={{ color: "var(--zf-err)" }}>{item.error}</div>
                      </div>
                    );
                  }
                  return null;
                })}

                {applyOutcome.asset_warnings.length > 0 && (
                  <NoticeBanner
                    tone="warn"
                    icon={<AlertTriangle size={14} strokeWidth={1.5} />}
                  >
                    {applyOutcome.asset_warnings.join("；")}
                  </NoticeBanner>
                )}
              </div>
            )}
          </div>
        )}

        {bundleTab === "export" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <NoticeBanner
              tone="ok"
              icon={<ShieldCheck size={14} strokeWidth={1.5} />}
            >
              已自动剥离所有敏感密钥字段（x-secret、掩码与 vault 引用），导出的 TOML 配方可安全分享。
            </NoticeBanner>

            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
                gap: 12,
              }}
            >
              <Field label="组合包 ID" hint="小写字母/数字/-/_">
                <Input
                  type="text"
                  disabled={exportingBundle}
                  value={exportId}
                  placeholder="team-dev-env"
                  onChange={(e) => onChangeExportId(e.target.value)}
                />
              </Field>
              <Field label="组合包名称">
                <Input
                  type="text"
                  disabled={exportingBundle}
                  value={exportName}
                  placeholder="研发团队环境配方"
                  onChange={(e) => onChangeExportName(e.target.value)}
                />
              </Field>
              <Field label="版本号">
                <Input
                  type="text"
                  disabled={exportingBundle}
                  value={exportVersion}
                  placeholder="0.1.0"
                  onChange={(e) => onChangeExportVersion(e.target.value)}
                />
              </Field>
              <Field label="说明（可选）">
                <Input
                  type="text"
                  disabled={exportingBundle}
                  value={exportDescription}
                  placeholder="简要描述适用团队或场景"
                  onChange={(e) => onChangeExportDescription(e.target.value)}
                />
              </Field>
            </div>

            <div
              style={{
                padding: "8px 12px",
                borderRadius: "var(--zf-radius-md)",
                background: "var(--zf-bg-surface)",
                border: "1px solid var(--zf-border-subtle)",
              }}
            >
              <SwitchRow
                label="包含已安装的 .zfw 业务资产包引用"
                description="导出本机资产集市中已安装的资产包 ID 与版本列表，便于团队对齐工作流资产"
                checked={exportIncludeAssets}
                disabled={exportingBundle}
                onChange={onChangeExportIncludeAssets}
              />
            </div>

            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <Button
                variant="primary"
                size="sm"
                disabled={exportingBundle || !exportId.trim() || !exportName.trim()}
                onClick={onExportBundle}
              >
                {exportingBundle ? "生成中…" : "生成配方"}
              </Button>
              {exportedBundle && (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={onCopyExportedToml}
                >
                  {copiedBundleToml ? (
                    <Check size={13} strokeWidth={1.5} />
                  ) : (
                    <Copy size={13} strokeWidth={1.5} />
                  )}
                  {copiedBundleToml ? "已复制" : "一键复制 TOML"}
                </Button>
              )}
            </div>

            {exportedBundle && (
              <Field
                label="只读 TOML 配方预览"
                hint={`含 ${exportedBundle.manifest.plugins.length} 个普通插件、${exportedBundle.manifest.asset_packages.length} 个资产包引用`}
              >
                <Textarea
                  readOnly
                  className="zf-mono"
                  rows={10}
                  value={exportedBundle.toml_content}
                />
              </Field>
            )}
          </div>
        )}
      </div>
    </Modal>
  );
}

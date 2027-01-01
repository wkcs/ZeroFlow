import { useEffect, useMemo, useRef, useState } from "react";
import { Check, GitBranch, Lock, Plus, Save, Trash2 } from "lucide-react";
import { api } from "../api";
import {
  Badge,
  Button,
  Card,
  Field,
  Input,
  Modal,
  SegmentedControl,
  Select,
  Textarea,
  toast,
  type SelectOptionOrGroup,
} from "../components/ui";
import {
  LOCAL_HOST_ID,
  type HostId,
  type SharedMcpServer,
  type SharedSkill,
  type WorkspaceBranchSnapshot,
  type WorkspaceRecord,
  type WorkspaceWorktreeConfig,
} from "../types";

export type WorkspaceConfigTab = "general" | "worktree";

interface Props {
  open: boolean;
  /** 目标主机 ID（默认 `"local"`，远端严格走 `api.forHost(hostId)`） */
  hostId?: HostId;
  workspace: WorkspaceRecord | null;
  initialTab?: WorkspaceConfigTab;
  sharedSkills?: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  onClose: () => void;
  onSaved: (ws: WorkspaceRecord) => void;
}

const DEFAULT_WORKTREE_CONFIG: WorkspaceWorktreeConfig = {
  default_base_branch: null,
  branch_template: "zf/{slug}",
  shared_directories: [],
  copy_paths: [],
  setup_command: null,
  setup_timeout_secs: 300,
};

const TEMPLATE_TOKENS = [
  { token: "{slug}", label: "{slug}", desc: "任务短标识" },
  { token: "{type}", label: "{type}", desc: "类型（feat / fix）" },
  { token: "{issue}", label: "{issue}", desc: "单号" },
] as const;

const SETUP_TIMEOUT_MINUTES = [1, 3, 5, 10, 15, 30] as const;

/** 按行拆分相对路径清单，自动去除空白行与首尾空格 */
function parseMultilinePaths(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const line of raw.split(/\r?\n/)) {
    const clean = line.trim();
    if (!clean || seen.has(clean)) continue;
    seen.add(clean);
    out.push(clean);
  }
  return out;
}

/** 渲染分支命名模板实时示例 */
function renderBranchTemplateSample(template: string): string {
  const tpl = template.trim() || "zf/{slug}";
  return tpl
    .replace(/\{slug\}/g, "checkout-total")
    .replace(/\{type\}/g, "feat")
    .replace(/\{issue\}/g, "42");
}

export function WorkspaceConfigModal({
  open,
  hostId = LOCAL_HOST_ID,
  workspace,
  initialTab = "general",
  sharedMcps,
  onClose,
  onSaved,
}: Props) {
  const [activeTab, setActiveTab] = useState<WorkspaceConfigTab>(initialTab);
  const [name, setName] = useState("");
  const [maxConcurrency, setMaxConcurrency] = useState(3);
  const [mcps, setMcps] = useState<string[]>(["zeroflow-ui"]);
  const [envPairs, setEnvPairs] = useState<Array<{ key: string; value: string }>>([]);
  const [checkPairs, setCheckPairs] = useState<Array<{ slot: string; command: string }>>([]);
  const [saving, setSaving] = useState(false);

  // Worktree 配置表单状态
  const [wtDefaultBase, setWtDefaultBase] = useState<string>("");
  const [wtBranchTemplate, setWtBranchTemplate] = useState<string>("zf/{slug}");
  const [wtSharedDirsText, setWtSharedDirsText] = useState<string>("");
  const [wtCopyPathsText, setWtCopyPathsText] = useState<string>("");
  const [wtSetupCommand, setWtSetupCommand] = useState<string>("");
  const [wtSetupTimeoutSecs, setWtSetupTimeoutSecs] = useState<number>(300);
  const [wtBranches, setWtBranches] = useState<WorkspaceBranchSnapshot | null>(null);
  const [loadingWtConfig, setLoadingWtConfig] = useState(false);

  const templateWrapRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open || !workspace) return;
    setActiveTab(initialTab);
    setName(workspace.name);
    setMaxConcurrency(Math.max(1, workspace.max_concurrency || 3));
    setMcps(
      Array.from(
        new Set(["zeroflow-ui", ...workspace.mcps.filter((m) => m !== "zeroflow-core")])
      )
    );
    setEnvPairs(Object.entries(workspace.env).map(([key, value]) => ({ key, value })));
    setCheckPairs([]);

    // 先以当前 workspace 缓存的 worktree_config 回填，随后从后端拉取最新值与分支列表
    const fallbackWt = workspace.worktree_config ?? DEFAULT_WORKTREE_CONFIG;
    setWtDefaultBase(fallbackWt.default_base_branch ?? "");
    setWtBranchTemplate(fallbackWt.branch_template || "zf/{slug}");
    setWtSharedDirsText((fallbackWt.shared_directories ?? []).join("\n"));
    setWtCopyPathsText((fallbackWt.copy_paths ?? []).join("\n"));
    setWtSetupCommand(fallbackWt.setup_command ?? "");
    setWtSetupTimeoutSecs(fallbackWt.setup_timeout_secs || 300);
    setWtBranches(null);
    setLoadingWtConfig(true);

    let cancelled = false;
    void api
      .forHost(hostId)
      .getProjectHarnessConfig(workspace.id)
      .then((checks) => {
        if (cancelled) return;
        setCheckPairs(
          Object.entries(checks).map(([slot, command]) => ({ slot, command }))
        );
      })
      .catch(() => {
        if (!cancelled) setCheckPairs([]);
      });

    void Promise.all([
      api.forHost(hostId).getWorkspaceWorktreeConfig(workspace.id).catch(() => null),
      api.forHost(hostId).listWorkspaceBranches(workspace.id).catch(() => null),
    ]).then(([cfg, snap]) => {
      if (cancelled) return;
      if (cfg) {
        setWtDefaultBase(cfg.default_base_branch ?? "");
        setWtBranchTemplate(cfg.branch_template || "zf/{slug}");
        setWtSharedDirsText((cfg.shared_directories ?? []).join("\n"));
        setWtCopyPathsText((cfg.copy_paths ?? []).join("\n"));
        setWtSetupCommand(cfg.setup_command ?? "");
        setWtSetupTimeoutSecs(cfg.setup_timeout_secs || 300);
      }
      setWtBranches(snap);
      setLoadingWtConfig(false);
    });

    return () => {
      cancelled = true;
    };
  }, [open, hostId, workspace, initialTab]);

  const baseBranchOptions = useMemo<SelectOptionOrGroup[]>(() => {
    const autoOption = {
      value: "",
      label: "自动使用当前分支",
      textLabel: "自动使用当前分支",
      meta: wtBranches?.current_branch ? `当前：${wtBranches.current_branch}` : undefined,
    };
    const items: SelectOptionOrGroup[] = [autoOption];
    const knownNames = new Set<string>();

    if (wtBranches?.local_branches.length) {
      for (const b of wtBranches.local_branches) knownNames.add(b.name);
      items.push({
        label: "本地分支",
        options: wtBranches.local_branches.map((b) => ({
          value: b.name,
          label: b.name,
          textLabel: b.name,
          meta: b.is_current ? "当前" : b.oid.slice(0, 7),
        })),
      });
    }
    if (wtBranches?.remote_branches.length) {
      for (const b of wtBranches.remote_branches) knownNames.add(b.name);
      items.push({
        label: "远端分支",
        options: wtBranches.remote_branches.map((b) => ({
          value: b.name,
          label: b.name,
          textLabel: b.name,
          meta: b.oid.slice(0, 7),
        })),
      });
    }

    // 若已保存自定义基准分支不在当前列表中，保留回显避免下拉框空值
    if (wtDefaultBase && !knownNames.has(wtDefaultBase)) {
      items.push({
        value: wtDefaultBase,
        label: wtDefaultBase,
        textLabel: wtDefaultBase,
        meta: "已配置",
      });
    }
    return items;
  }, [wtBranches, wtDefaultBase]);

  const timeoutOptions = useMemo(() => {
    const presetSecs = SETUP_TIMEOUT_MINUTES.map((m) => m * 60);
    const opts = SETUP_TIMEOUT_MINUTES.map((min) => ({
      value: String(min * 60),
      label: `${min} 分钟`,
      textLabel: `${min} 分钟`,
    }));
    if (wtSetupTimeoutSecs > 0 && !presetSecs.includes(wtSetupTimeoutSecs)) {
      opts.push({
        value: String(wtSetupTimeoutSecs),
        label: `${wtSetupTimeoutSecs} 秒`,
        textLabel: `${wtSetupTimeoutSecs} 秒`,
      });
    }
    return opts;
  }, [wtSetupTimeoutSecs]);

  const branchSamplePreview = useMemo(
    () => renderBranchTemplateSample(wtBranchTemplate),
    [wtBranchTemplate]
  );

  if (!workspace) return null;

  const handleInsertTemplateToken = (token: string) => {
    const el = templateWrapRef.current?.querySelector("input") ?? null;
    if (!el) {
      setWtBranchTemplate((prev) => `${prev}${token}`);
      return;
    }
    const start = el.selectionStart ?? wtBranchTemplate.length;
    const end = el.selectionEnd ?? wtBranchTemplate.length;
    const next = `${wtBranchTemplate.slice(0, start)}${token}${wtBranchTemplate.slice(end)}`;
    setWtBranchTemplate(next);
    window.requestAnimationFrame(() => {
      el.focus();
      const cursor = start + token.length;
      el.setSelectionRange(cursor, cursor);
    });
  };

  const handleSave = async () => {
    setSaving(true);
    try {
      const env: Record<string, string> = {};
      for (const row of envPairs) {
        const k = row.key.trim();
        if (k) env[k] = row.value;
      }
      const checks: Record<string, string> = {};
      for (const row of checkPairs) {
        const s = row.slot.trim();
        const c = row.command.trim();
        if (s && c) checks[s] = c;
      }
      const nextWorktreeConfig: WorkspaceWorktreeConfig = {
        default_base_branch: wtDefaultBase.trim() || null,
        branch_template: wtBranchTemplate.trim() || "zf/{slug}",
        shared_directories: parseMultilinePaths(wtSharedDirsText),
        copy_paths: parseMultilinePaths(wtCopyPathsText),
        setup_command: wtSetupCommand.trim() || null,
        setup_timeout_secs: Math.max(30, Number(wtSetupTimeoutSecs) || 300),
      };

      const hostApi = api.forHost(hostId);
      const [updated, , savedWorktreeConfig] = await Promise.all([
        hostApi.updateWorkspaceConfig({
          workspace_id: workspace.id,
          name: name.trim() || workspace.name,
          max_concurrency: Math.max(1, Number(maxConcurrency) || 3),
          // v4.0 三层配置分离：Skills 与 Hooks 归属 Agent 预设与工作流节点，运行时与模型统一在发起会话时选择
          skills: workspace.skills,
          mcps: Array.from(
            new Set(["zeroflow-ui", ...mcps.filter((m) => m !== "zeroflow-core")])
          ),
          hooks: workspace.hooks,
          cli_tools: ["zf"],
          env,
        }),
        hostApi.saveProjectHarnessConfig(workspace.id, checks),
        hostApi.saveWorkspaceWorktreeConfig(workspace.id, nextWorktreeConfig),
      ]);
      onSaved({ ...updated, worktree_config: savedWorktreeConfig });
      onClose();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={`项目配置 · ${workspace.name}`}
      subtitle={workspace.root_path}
      size="md"
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            取消
          </Button>
          <Button variant="primary" disabled={saving} onClick={() => void handleSave()}>
            <Save size={14} strokeWidth={1.5} /> {saving ? "保存中…" : "保存配置"}
          </Button>
        </>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
        <div className="zf-wt-config-tabs">
          <SegmentedControl<WorkspaceConfigTab>
            size="sm"
            value={activeTab}
            onChange={setActiveTab}
            options={[
              { value: "general", label: "常规与环境" },
              {
                value: "worktree",
                label: "Worktree",
                icon: <GitBranch size={12} strokeWidth={1.5} />,
              },
            ]}
          />
        </div>

        {activeTab === "general" ? (
          <>
            <div className="zf-form-grid-2">
              <Field label="项目名称">
                <Input value={name} onChange={(e) => setName(e.target.value)} />
              </Field>
              <Field label="并发上限" hint="1~16">
                <Input
                  type="number"
                  min={1}
                  max={16}
                  value={maxConcurrency}
                  onChange={(e) => setMaxConcurrency(Math.max(1, Number(e.target.value) || 1))}
                />
              </Field>
            </div>

            <Field
              label="项目专属挂载 MCP"
              hint="zeroflow-ui 强 UI 交互 MCP 内核必启；编排/交付走 zf CLI；此处可追加数据库/仓库等第三方 MCP"
            >
              <div className="zf-picker-grid">
                {sharedMcps.map((mcp) => {
                  const locked = mcp.id === "zeroflow-ui" || mcp.id === "zeroflow-core";
                  const checked = locked || mcps.includes(mcp.id);
                  return (
                    <Card
                      key={mcp.id}
                      as="button"
                      variant="subtle"
                      tone={checked ? "accent" : "neutral"}
                      padding="sm"
                      radius="md"
                      interactive
                      disabled={locked}
                      className="zf-picker-card"
                      onClick={() => {
                        if (locked) return;
                        setMcps((prev) =>
                          prev.includes(mcp.id)
                            ? prev.filter((x) => x !== mcp.id)
                            : [...prev, mcp.id]
                        );
                      }}
                    >
                      <span
                        style={{
                          width: 15,
                          height: 15,
                          marginTop: 2,
                          borderRadius: 4,
                          border: "1px solid var(--zf-border-strong)",
                          display: "inline-flex",
                          alignItems: "center",
                          justifyContent: "center",
                          background: checked ? "var(--zf-accent)" : "transparent",
                          color: "var(--zf-accent-fg)",
                          flexShrink: 0,
                        }}
                      >
                        {locked ? <Lock size={10} /> : checked ? <Check size={10} /> : null}
                      </span>
                      <span
                        style={{ display: "flex", flexDirection: "column", gap: 2, minWidth: 0 }}
                      >
                        <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
                          <strong style={{ fontSize: "var(--zf-text-xs)" }}>{mcp.name}</strong>
                          <Badge variant="neutral" mono>
                            {mcp.transport}
                          </Badge>
                        </span>
                        <code
                          className="zf-mono"
                          style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                        >
                          {mcp.id}
                        </code>
                      </span>
                    </Card>
                  );
                })}
              </div>
            </Field>

            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              <div
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                }}
              >
                <strong
                  style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}
                >
                  项目环境变量 ({envPairs.length})
                </strong>
                <Button
                  variant="outline"
                  size="xs"
                  onClick={() => setEnvPairs((prev) => [...prev, { key: "", value: "" }])}
                >
                  <Plus size={12} /> 添加变量
                </Button>
              </div>
              {envPairs.map((row, idx) => (
                <div key={idx} className="zf-kv-row">
                  <Input
                    className="zf-mono"
                    placeholder="KEY"
                    value={row.key}
                    onChange={(e) =>
                      setEnvPairs((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, key: e.target.value } : r))
                      )
                    }
                  />
                  <Input
                    className="zf-mono"
                    placeholder="VALUE"
                    value={row.value}
                    onChange={(e) =>
                      setEnvPairs((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, value: e.target.value } : r))
                      )
                    }
                  />
                  <Button
                    variant="ghost"
                    size="icon"
                    title="删除环境变量"
                    aria-label="删除环境变量"
                    onClick={() => setEnvPairs((prev) => prev.filter((_, i) => i !== idx))}
                  >
                    <Trash2 size={13} />
                  </Button>
                </div>
              ))}
            </div>

            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              <div
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                }}
              >
                <strong
                  style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}
                >
                  项目验证槽位（.zeroflow/project.yaml）({checkPairs.length})
                </strong>
                <Button
                  variant="outline"
                  size="xs"
                  onClick={() => setCheckPairs((prev) => [...prev, { slot: "", command: "" }])}
                >
                  <Plus size={12} /> 添加槽位
                </Button>
              </div>
              {checkPairs.map((row, idx) => (
                <div key={idx} className="zf-kv-row">
                  <Input
                    className="zf-mono"
                    placeholder="槽位名（如 test / lint）"
                    value={row.slot}
                    onChange={(e) =>
                      setCheckPairs((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, slot: e.target.value } : r))
                      )
                    }
                  />
                  <Input
                    className="zf-mono"
                    placeholder="验证命令（如 cargo test）"
                    value={row.command}
                    onChange={(e) =>
                      setCheckPairs((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, command: e.target.value } : r))
                      )
                    }
                  />
                  <Button
                    variant="ghost"
                    size="icon"
                    title="删除验证槽位"
                    aria-label="删除验证槽位"
                    onClick={() => setCheckPairs((prev) => prev.filter((_, i) => i !== idx))}
                  >
                    <Trash2 size={13} />
                  </Button>
                </div>
              ))}
              {checkPairs.length === 0 && (
                <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                  留空则工作流中的 `slot` 门禁默认自动跳过（可随时在此按需绑定）。
                </span>
              )}
            </div>
          </>
        ) : (
          <div className="zf-wt-project-form">
            <div className="zf-form-grid-2">
              <Field label="默认基准分支" hint="新建 Worktree 时的默认切出基线">
                <Select
                  searchable
                  searchPlaceholder="搜索本地或远端分支…"
                  disabled={loadingWtConfig}
                  value={wtDefaultBase}
                  options={baseBranchOptions}
                  aria-label="默认基准分支"
                  onValueChange={setWtDefaultBase}
                />
              </Field>

              <Field label="Setup 超时时长" hint="后台初始化脚本最长执行时间">
                <Select
                  value={String(wtSetupTimeoutSecs)}
                  options={timeoutOptions}
                  aria-label="Setup 初始化超时时长"
                  onValueChange={(v) => setWtSetupTimeoutSecs(Number(v) || 300)}
                />
              </Field>
            </div>

            <Field label="分支命名模板">
              <div ref={templateWrapRef}>
                <Input
                  className="zf-mono"
                  value={wtBranchTemplate}
                  placeholder="zf/{slug}"
                  onChange={(e) => setWtBranchTemplate(e.target.value)}
                />
              </div>
              <div className="zf-wt-template-bar">
                <div className="zf-wt-template-tokens">
                  <span className="zf-text-2xs zf-text-muted">插入占位符</span>
                  {TEMPLATE_TOKENS.map((item) => (
                    <button
                      key={item.token}
                      type="button"
                      className="zf-wt-template-token-btn zf-mono"
                      title={`插入 ${item.token}（${item.desc}）`}
                      onClick={() => handleInsertTemplateToken(item.token)}
                    >
                      {item.label}
                    </button>
                  ))}
                </div>
                <span className="zf-wt-template-preview zf-mono" title={branchSamplePreview}>
                  示例：{branchSamplePreview}
                </span>
              </div>
            </Field>

            <Field
              label="共享大目录（shared_directories）"
              hint="每行一个相对路径（需位于 .gitignore 中）；macOS 优先 APFS 写时复制克隆，失败自动回落符号链接。"
            >
              <Textarea
                rows={3}
                className="zf-mono"
                value={wtSharedDirsText}
                placeholder={"node_modules\n.cache"}
                onChange={(e) => setWtSharedDirsText(e.target.value)}
              />
            </Field>

            <Field
              label="额外拷贝文件（copy_paths）"
              hint="每行一个相对路径；自动合并仓库根目录 .worktreeinclude，且不会覆盖已跟踪文件。"
            >
              <Textarea
                rows={3}
                className="zf-mono"
                value={wtCopyPathsText}
                placeholder={".env\n.env.local"}
                onChange={(e) => setWtCopyPathsText(e.target.value)}
              />
            </Field>

            <Field
              label="Setup 初始化命令"
              hint="新建 Worktree 后在后台异步执行（如依赖安装或代码生成），执行日志实时展示于会话顶部。"
            >
              <Textarea
                rows={3}
                className="zf-mono"
                value={wtSetupCommand}
                placeholder="pnpm install"
                onChange={(e) => setWtSetupCommand(e.target.value)}
              />
            </Field>
          </div>
        )}
      </div>
    </Modal>
  );
}


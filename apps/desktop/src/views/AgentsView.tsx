import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Bot,
  Copy,
  Eye,
  Lock,
  Package,
  Plus,
  Save,
  Send,
  ShieldCheck,
  Terminal,
  Trash2,
} from "lucide-react";
import { api } from "../api";
import { PushAssetModal } from "../components/remote/PushAssetModal";
import { LOCAL_HOST_ID, useHostStore } from "../stores/hostStore";
import { sanitizeAgentForRemotePush } from "../utils/remoteSecretSanitize";
import { AssetListPane } from "../components/config/AssetListPane";
import { AssetPickerList, type AssetPickerItem } from "../components/config/AssetPickerList";
import { ResizableConfigSplit } from "../components/config/ResizableConfigSplit";
import {
  getAgentOrigin,
  getOriginBadgeVariant,
  isReadonlyOrigin,
  renderNamespacedId,
  resolveAssetPluginId,
  type AssetOriginFilter,
  type AssetOriginLabels,
} from "../components/config/assetOrigin";
import { splitNamespacedId } from "../components/studio/studioModel";
import {
  Badge,
  Button,
  Card,
  Chip,
  ChipGroup,
  EmptyState,
  Field,
  FollowRuntimeLabel,
  Input,
  Kbd,
  ListItem,
  ModelBrandIcon,
  ModelBrandLabel,
  NoticeBanner,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  RuntimeBrandIcon,
  RuntimeBrandLabel,
  Select,
  SwitchRow,
  Tabs,
  Textarea,
  toast,
} from "../components/ui";
import {
  formatReasoningEffortLabel,
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../utils/runtimeDisplay";
import { useI18n } from "../i18n";
import { formatShortcut, matchesShortcut } from "../platform";
import type {
  AgentHookConfig,
  AgentProfile,
  AgentProfileInput,
  RuntimeStatus,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
} from "../types";

interface Props {
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
  sharedSkills: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  onUpdated: (next: AgentProfile[]) => void;
  initialQuery?: string;
  initialOriginFilter?: AssetOriginFilter;
  onInspectPlugin?: (pluginId: string) => void;
}

const RUNTIME_STATUS_LABEL: Record<RuntimeStatus, string> = {
  ready: "就绪",
  need_login: "需登录",
  offline: "离线",
  disabled: "已禁用",
};

const MANDATORY_HOOK_DEFS: Array<{
  id: string;
  event: string;
  matcher: string;
  command: string;
}> = [
  { id: "zf-hook-pre-tool", event: "PreToolUse", matcher: "*", command: "zf hook pre-tool" },
  {
    id: "zf-hook-session-start",
    event: "SessionStart",
    matcher: "startup|resume|compact",
    command: "zf hook session-start",
  },
  { id: "zf-hook-post-tool", event: "PostToolUse", matcher: "*", command: "zf hook post-tool" },
];

const MANDATORY_HOOK_IDS = new Set(MANDATORY_HOOK_DEFS.map((h) => h.id));

type AgentTab = "prompt" | "capabilities" | "advanced";

type AgentTemplateKey = "blank" | "architect" | "reviewer" | "qa" | "debugger";

interface AgentTemplate {
  key: AgentTemplateKey;
  labelZh: string;
  labelEn: string;
  idHint: string;
  name: string;
  description: string;
  roleKind: "executor" | "orchestrator";
  allowShell: boolean;
  allowFileWrite: boolean;
  worktreeIsolation: string;
  prompt: string;
}

const AGENT_TEMPLATES: AgentTemplate[] = [
  {
    key: "blank",
    labelZh: "空白",
    labelEn: "Blank",
    idHint: "",
    name: "",
    description: "",
    roleKind: "executor",
    allowShell: true,
    allowFileWrite: true,
    worktreeIsolation: "",
    prompt: "",
  },
  {
    key: "architect",
    labelZh: "架构师",
    labelEn: "Architect",
    idHint: "system-architect",
    name: "系统架构师",
    description: "负责方案拆解、接口契约与风险评估",
    roleKind: "orchestrator",
    allowShell: false,
    allowFileWrite: false,
    worktreeIsolation: "",
    prompt: `# 系统架构师

## 职责
- 拆解需求并给出最小可行架构设计
- 明确模块边界、数据流与兼容性风险
- 输出可执行的任务清单与验收标准

## 约束
- 未确认前不直接修改核心代码
- 优先复用现有抽象，避免过度设计
`,
  },
  {
    key: "reviewer",
    labelZh: "代码审查",
    labelEn: "Reviewer",
    idHint: "code-reviewer",
    name: "代码审查员",
    description: "审查 correctness、安全性与可维护性",
    roleKind: "executor",
    allowShell: true,
    allowFileWrite: false,
    worktreeIsolation: "",
    prompt: `# 代码审查员

## 审查维度
- 正确性、边界条件与错误处理
- 并发安全、权限与输入校验
- 类型约束、性能退化与测试覆盖

## 输出格式
- 按严重程度分级列出问题（附文件路径与行号）
- 每个问题提供具体修复建议
`,
  },
  {
    key: "qa",
    labelZh: "测试验收",
    labelEn: "QA",
    idHint: "qa-verifier",
    name: "测试验收工程师",
    description: "编写并运行单元、集成与端到端回归测试",
    roleKind: "executor",
    allowShell: true,
    allowFileWrite: true,
    worktreeIsolation: "isolated",
    prompt: `# 测试验收工程师

## 职责
- 根据验收标准补齐测试用例
- 在隔离 Worktree 中执行验证命令并收集证据
- 对失败项定位根因并反馈精确复现步骤

## 交付
- 测试命令、通过率及未覆盖风险说明
`,
  },
  {
    key: "debugger",
    labelZh: "排障专家",
    labelEn: "Debugger",
    idHint: "incident-debugger",
    name: "排障专家",
    description: "基于日志、栈轨迹与状态机定位根因并修复",
    roleKind: "executor",
    allowShell: true,
    allowFileWrite: true,
    worktreeIsolation: "isolated",
    prompt: `# 排障专家

## 排查原则
- 先复现并收集日志、堆栈与关键状态
- 做最小假设验证，避免猜测式大规模改动
- 修复后补充回归验证，防止问题复发
`,
  },
];

type PermissionPresetId = "readonly" | "standard" | "isolated";

function parseCommaList(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of raw.split(",")) {
    const trimmed = part.trim();
    if (trimmed && !seen.has(trimmed)) {
      seen.add(trimmed);
      out.push(trimmed);
    }
  }
  return out;
}

function buildBuiltinHookConfig(id: string, enabled = true): AgentHookConfig {
  const found = MANDATORY_HOOK_DEFS.find((h) => h.id === id);
  if (found) {
    return {
      id: found.id,
      kind: "builtin",
      event: found.event,
      matcher: found.matcher,
      command: found.command,
      timeout_ms: null,
      enabled: true,
    };
  }
  return {
    id,
    kind: "builtin",
    event: "PostToolUse",
    matcher: "*",
    command: `builtin://${id}`,
    timeout_ms: null,
    enabled,
  };
}

export function AgentsView({
  agents,
  runtimeConfigs,
  sharedSkills,
  sharedMcps,
  onUpdated,
  initialQuery = "",
  initialOriginFilter = "all",
  onInspectPlugin,
}: Props) {
  const { t, resolvedLocale } = useI18n();
  const { hosts } = useHostStore();
  const [pushModalOpen, setPushModalOpen] = useState(false);
  const [selectedId, setSelectedId] = useState<string>(agents[0]?.id ?? "");
  const [isNew, setIsNew] = useState(false);
  const [selectedTemplate, setSelectedTemplate] = useState<AgentTemplateKey>("blank");
  const [query, setQuery] = useState(initialQuery);
  const [originFilter, setOriginFilter] = useState<AssetOriginFilter>(initialOriginFilter);
  const [activeTab, setActiveTab] = useState<AgentTab>("prompt");
  const [saving, setSaving] = useState(false);
  const [baselineSnapshot, setBaselineSnapshot] = useState("");
  const saveRef = useRef<() => Promise<void>>(async () => {});

  useEffect(() => {
    if (initialQuery) setQuery(initialQuery);
  }, [initialQuery]);

  useEffect(() => {
    if (initialOriginFilter !== "all") setOriginFilter(initialOriginFilter);
  }, [initialOriginFilter]);

  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [roleKind, setRoleKind] = useState("executor");
  const [runtimeId, setRuntimeId] = useState("");
  const [modelId, setModelId] = useState("");
  const [reasoningEffort, setReasoningEffort] = useState("");
  const [allowShell, setAllowShell] = useState(true);
  const [allowFileWrite, setAllowFileWrite] = useState(true);
  const [worktreeIsolation, setWorktreeIsolation] = useState("");
  const [shellMode, setShellMode] = useState("");
  const [writeScope, setWriteScope] = useState("");
  const [isolationMode, setIsolationMode] = useState("");
  const [roleMission, setRoleMission] = useState("");
  const [roleForbiddenText, setRoleForbiddenText] = useState("");
  const [disallowedText, setDisallowedText] = useState("");
  const [skills, setSkills] = useState<string[]>([]);
  const [mcps, setMcps] = useState<string[]>(["zeroflow-ui"]);
  const [auditEnabled, setAuditEnabled] = useState(true);
  const [customHooks, setCustomHooks] = useState<AgentHookConfig[]>([]);
  const [envPairs, setEnvPairs] = useState<Array<{ key: string; value: string }>>([]);
  const [systemPrompt, setSystemPrompt] = useState("");

  const selected = agents.find((a) => a.id === selectedId) ?? agents[0] ?? null;

  const makeSnapshot = (data: {
    id: string;
    name: string;
    description: string;
    roleKind: string;
    runtimeId: string;
    modelId: string;
    reasoningEffort: string;
    allowShell: boolean;
    allowFileWrite: boolean;
    worktreeIsolation: string;
    shellMode: string;
    writeScope: string;
    isolationMode: string;
    roleMission: string;
    roleForbiddenText: string;
    disallowedText: string;
    skills: string[];
    mcps: string[];
    auditEnabled: boolean;
    customHooks: AgentHookConfig[];
    envPairs: Array<{ key: string; value: string }>;
    systemPrompt: string;
  }) => JSON.stringify(data);

  useEffect(() => {
    if (isNew || !selected) return;
    const nextAllowShell = selected.tools_policy.allow_shell;
    const nextAllowWrite = selected.tools_policy.allow_file_write;
    const nextWorktree = selected.tools_policy.worktree_isolation ?? "";
    const nextShellMode = selected.tools_policy.shell_mode ?? "";
    const nextWriteScope = selected.tools_policy.write_scope ?? "";
    const nextIsolation = selected.tools_policy.isolation ?? "";
    const nextMission = selected.tools_policy.role_mission ?? "";
    const nextForbidden = (selected.tools_policy.role_forbidden ?? []).join("\n");
    const nextDisallowed = selected.tools_policy.disallowed_tools.join(", ");
    const nextSkills = [...selected.skills];
    const nextMcps = Array.from(new Set(["zeroflow-ui", ...selected.mcps.filter((m) => m !== "zeroflow-core")]));
    const auditHook = selected.hooks.find((h) => h.id === "audit-and-telemetry");
    const nextAudit = auditHook ? auditHook.enabled : true;
    // 过滤掉空命令的无效 Hook（如历史遗留的内置占位 Hook），保留有效的 Hook 配置
    const nextHooks = selected.hooks
      .filter(
        (h) =>
          h.id.trim() &&
          h.command.trim() &&
          (h.kind === "command" ||
            (!MANDATORY_HOOK_IDS.has(h.id) && h.id !== "audit-and-telemetry"))
      )
      .map((h) => ({ ...h }));
    const nextEnv = Object.entries(selected.env).map(([key, value]) => ({ key, value }));

    setId(selected.id);
    setName(selected.name);
    setDescription(selected.description);
    setRoleKind(selected.role_kind);
    setRuntimeId(selected.runtime_id ?? "");
    setModelId(selected.model_id ?? "");
    setReasoningEffort(selected.reasoning_effort ?? "");
    setAllowShell(nextAllowShell);
    setAllowFileWrite(nextAllowWrite);
    setWorktreeIsolation(nextWorktree);
    setShellMode(nextShellMode);
    setWriteScope(nextWriteScope);
    setIsolationMode(nextIsolation);
    setRoleMission(nextMission);
    setRoleForbiddenText(nextForbidden);
    setDisallowedText(nextDisallowed);
    setSkills(nextSkills);
    setMcps(nextMcps);
    setAuditEnabled(nextAudit);
    setCustomHooks(nextHooks);
    setEnvPairs(nextEnv);
    setSystemPrompt(selected.system_prompt);
    setBaselineSnapshot(
      makeSnapshot({
        id: selected.id,
        name: selected.name,
        description: selected.description,
        roleKind: selected.role_kind,
        runtimeId: selected.runtime_id ?? "",
        modelId: selected.model_id ?? "",
        reasoningEffort: selected.reasoning_effort ?? "",
        allowShell: nextAllowShell,
        allowFileWrite: nextAllowWrite,
        worktreeIsolation: nextWorktree,
        shellMode: nextShellMode,
        writeScope: nextWriteScope,
        isolationMode: nextIsolation,
        roleMission: nextMission,
        roleForbiddenText: nextForbidden,
        disallowedText: nextDisallowed,
        skills: nextSkills,
        mcps: nextMcps,
        auditEnabled: nextAudit,
        customHooks: nextHooks,
        envPairs: nextEnv,
        systemPrompt: selected.system_prompt,
      })
    );
  }, [selected?.id, selected?.updated_at, isNew]);

  const currentSnapshot = makeSnapshot({
    id,
    name,
    description,
    roleKind,
    runtimeId,
    modelId,
    reasoningEffort,
    allowShell,
    allowFileWrite,
    worktreeIsolation,
    shellMode,
    writeScope,
    isolationMode,
    roleMission,
    roleForbiddenText,
    disallowedText,
    skills,
    mcps,
    auditEnabled,
    customHooks,
    envPairs,
    systemPrompt,
  });
  const isDirty = isNew || (Boolean(baselineSnapshot) && currentSnapshot !== baselineSnapshot);

  const applyTemplate = (tpl: AgentTemplate) => {
    setSelectedTemplate(tpl.key);
    setId(tpl.idHint);
    setName(tpl.name);
    setDescription(tpl.description);
    setRoleKind(tpl.roleKind);
    setAllowShell(tpl.allowShell);
    setAllowFileWrite(tpl.allowFileWrite);
    setWorktreeIsolation(tpl.worktreeIsolation);
    setSystemPrompt(tpl.prompt);
  };

  const handleStartCreate = () => {
    setIsNew(true);
    setActiveTab("prompt");
    setRuntimeId("");
    setModelId("");
    setReasoningEffort("");
    setDisallowedText("");
    setSkills(["zf-core"]);
    setMcps(["zeroflow-ui"]);
    setAuditEnabled(true);
    setCustomHooks([]);
    setEnvPairs([]);
    applyTemplate(AGENT_TEMPLATES[0]);
  };

  const activePermissionPreset: PermissionPresetId | null =
    !allowShell && !allowFileWrite
      ? "readonly"
      : allowShell && allowFileWrite && worktreeIsolation === "isolated"
        ? "isolated"
        : allowShell && allowFileWrite && worktreeIsolation !== "isolated"
          ? "standard"
          : null;

  const applyPermissionPreset = (preset: PermissionPresetId) => {
    if (isReadonly) return;
    if (preset === "readonly") {
      setAllowShell(false);
      setAllowFileWrite(false);
    } else if (preset === "standard") {
      setAllowShell(true);
      setAllowFileWrite(true);
      if (worktreeIsolation === "isolated") setWorktreeIsolation("");
    } else {
      setAllowShell(true);
      setAllowFileWrite(true);
      setWorktreeIsolation("isolated");
    }
  };

  const skillPickerItems = useMemo<AssetPickerItem[]>(() => {
    return sharedSkills.map((sk) => ({
      id: sk.id,
      name: sk.name,
      meta: sk.id,
      badge:
        sk.id === "zf-core" || sk.id === "zf-orchestrator"
          ? "内核"
          : sk.plugin_id ?? undefined,
    }));
  }, [sharedSkills]);

  const mcpPickerItems = useMemo<AssetPickerItem[]>(() => {
    return sharedMcps.map((m) => ({
      id: m.id,
      name: m.name,
      meta: m.id,
      locked: m.id === "zeroflow-ui" || m.id === "zeroflow-core",
      badge: m.id === "zeroflow-ui" || m.id === "zeroflow-core" ? "UI 必启" : m.plugin_id ?? undefined,
    }));
  }, [sharedMcps]);

  const boundRt = runtimeConfigs.find((r) => r.runtime_id === runtimeId) ?? null;
  const scannedModels = boundRt?.scan?.models ?? [];
  const hasMissingModelFallback = Boolean(modelId && !scannedModels.some((m) => m.id === modelId));
  const selectedModelObj = scannedModels.find((m) => m.id === modelId) ?? null;
  const defaultModelObj =
    scannedModels.find((m) => m.id === boundRt?.default_model) ??
    scannedModels.find((m) => m.is_default) ??
    scannedModels[0] ??
    null;
  const effectiveModelObj = selectedModelObj ?? defaultModelObj;
  const supportedEfforts = effectiveModelObj?.supported_reasoning_efforts ?? [];

  const selectedOrigin = !isNew && selected ? getAgentOrigin(selected) : "custom";
  const isReadonly = !isNew && selected !== null && isReadonlyOrigin(selectedOrigin);
  const selectedPluginId = selected ? resolveAssetPluginId(selected.id, selected.plugin_id) : null;

  const originLabels = useMemo<AssetOriginLabels>(
    () => ({
      all: t("assets.originAll"),
      custom: t("assets.originCustom"),
      local: t("assets.originLocal"),
      plugin: t("assets.originPlugin"),
      builtin: t("assets.originBuiltin"),
    }),
    [t]
  );

  const matchesAgentQuery = useCallback(
    (a: AgentProfile, q: string) =>
      a.id.toLowerCase().includes(q) ||
      a.name.toLowerCase().includes(q) ||
      a.description.toLowerCase().includes(q) ||
      (a.plugin_id ?? "").toLowerCase().includes(q),
    []
  );

  const capabilitiesCount = skills.length + mcps.length;
  const advancedCount = customHooks.length + envPairs.length;

  const handleForkAgent = () => {
    if (!selected) return;
    const { localId } = splitNamespacedId(selected.id);
    const baseSlug = (localId || selected.id).replace(/[^a-z0-9_-]/gi, "-").toLowerCase();
    setIsNew(true);
    setActiveTab("prompt");
    setId(`${baseSlug}-custom`);
    setName(`${selected.name} (自定义)`);
    setDescription(selected.description);
    setRoleKind(selected.role_kind);
    setRuntimeId(selected.runtime_id ?? "");
    setModelId(selected.model_id ?? "");
    setReasoningEffort(selected.reasoning_effort ?? "");
    setAllowShell(selected.tools_policy.allow_shell);
    setAllowFileWrite(selected.tools_policy.allow_file_write);
    setWorktreeIsolation(selected.tools_policy.worktree_isolation ?? "");
    setShellMode(selected.tools_policy.shell_mode ?? "");
    setWriteScope(selected.tools_policy.write_scope ?? "");
    setIsolationMode(selected.tools_policy.isolation ?? "");
    setRoleMission(selected.tools_policy.role_mission ?? "");
    setRoleForbiddenText((selected.tools_policy.role_forbidden ?? []).join("\n"));
    setDisallowedText(selected.tools_policy.disallowed_tools.join(", "));
    setSkills(selected.skills.filter((s) => !s.includes(":")));
    setMcps(
      Array.from(
        new Set([
          "zeroflow-ui",
          ...selected.mcps.filter((m) => m !== "zeroflow-core" && !m.includes(":")),
        ])
      )
    );
    setAuditEnabled(
      selected.hooks.find((h) => h.id === "audit-and-telemetry")?.enabled ?? true
    );
    setCustomHooks(
      selected.hooks
        .filter((h) => h.kind === "command" && h.id.trim() && h.command.trim())
        .map((h) => ({ ...h }))
    );
    setEnvPairs(Object.entries(selected.env).map(([key, value]) => ({ key, value })));
    setSystemPrompt(selected.system_prompt);
    toast.info(`已基于「${selected.id}」创建自定义草稿，请确认 ID 后保存`);
  };

  const handleSave = async () => {
    if (isReadonly) {
      toast.err("核心内置或资产包提供的智能体为只读，请先派生副本为自定义角色");
      return;
    }
    const cleanId = id.trim();
    if (!cleanId) {
      toast.err("请填写 Agent ID");
      return;
    }
    if (isNew && cleanId.includes(":")) {
      toast.err("自定义智能体 ID 不能包含 `:`（保留给资产插件命名空间）");
      return;
    }
    setSaving(true);
    try {
      const env: Record<string, string> = {};
      for (const row of envPairs) {
        const k = row.key.trim();
        if (k) env[k] = row.value;
      }
      const hooks: AgentHookConfig[] = [
        ...MANDATORY_HOOK_DEFS.map((d) => buildBuiltinHookConfig(d.id, true)),
        ...(auditEnabled ? [buildBuiltinHookConfig("audit-and-telemetry", true)] : []),
        ...customHooks
          .filter((h) => h.id.trim() && h.command.trim())
          .map((h) => ({
            ...h,
            kind: "command" as const,
            id: h.id.trim(),
            command: h.command.trim(),
          })),
      ];
      const input: AgentProfileInput = {
        id: cleanId,
        name: name.trim() || cleanId,
        description: description.trim(),
        role_kind: roleKind,
        runtime_id: runtimeId || null,
        model_id: modelId || null,
        reasoning_effort: reasoningEffort || null,
        skills,
        mcps: Array.from(new Set(["zeroflow-ui", ...mcps.filter((m) => m !== "zeroflow-core")])),
        hooks,
        cli_tools: ["zf"],
        tools_policy: {
          allow_shell: allowShell,
          allow_file_write: allowFileWrite,
          worktree_isolation: worktreeIsolation || null,
          disallowed_tools: parseCommaList(disallowedText),
          shell_mode: (shellMode || null) as AgentProfile["tools_policy"]["shell_mode"],
          write_scope: (writeScope || null) as AgentProfile["tools_policy"]["write_scope"],
          isolation: (isolationMode || null) as AgentProfile["tools_policy"]["isolation"],
          role_mission: roleMission.trim() || null,
          role_forbidden: roleForbiddenText
            .split(/\r?\n/)
            .map((s) => s.trim())
            .filter(Boolean),
        },
        env,
        system_prompt: systemPrompt,
      };
      const saved = await api.saveAgent(input);
      const next = await api.listAgents();
      onUpdated(next);
      setIsNew(false);
      setSelectedId(saved.id);
      setBaselineSnapshot(currentSnapshot);
      toast.ok(`已保存 Agent「${saved.name}」`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  saveRef.current = handleSave;

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (matchesShortcut(e, "agentSave")) {
        e.preventDefault();
        if (!isReadonly && !saving && id.trim()) {
          void saveRef.current();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isReadonly, saving, id]);

  const handleDelete = async () => {
    if (!selected || isReadonly) return;
    setSaving(true);
    try {
      await api.deleteAgent(selected.id);
      const next = await api.listAgents();
      onUpdated(next);
      setSelectedId(next[0]?.id ?? "");
      toast.ok(`已删除 ${selected.id}`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  const saveShortcutLabel = formatShortcut("agentSave");

  const handlePushAgentToHost = useCallback(
    async (targetHostId: string) => {
      if (!selected) throw new Error("未选择智能体");
      const rawPayload: AgentProfileInput = {
        id: selected.id,
        name: selected.name,
        description: selected.description,
        role_kind: selected.role_kind,
        runtime_id: selected.runtime_id,
        model_id: selected.model_id,
        reasoning_effort: selected.reasoning_effort,
        skills: selected.skills,
        mcps: selected.mcps,
        hooks: selected.hooks,
        cli_tools: selected.cli_tools,
        tools_policy: selected.tools_policy,
        env: selected.env,
        system_prompt: selected.system_prompt,
      };
      if (targetHostId !== LOCAL_HOST_ID) {
        const { sanitized, skippedSecretFields } = sanitizeAgentForRemotePush(rawPayload);
        await api.forHost(targetHostId).saveAgent(sanitized);
        if (skippedSecretFields.length > 0) {
          return {
            warning: true,
            notice: `已推送（已剥离 ${skippedSecretFields.length} 项敏感字段：${skippedSecretFields.join("、")}）`,
          };
        }
        return { notice: "已推送" };
      }
      await api.forHost(targetHostId).saveAgent(rawPayload);
    },
    [selected]
  );

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <ResizableConfigSplit
        storageKey="zf.assets.agents.leftPaneWidth"
        ariaLabel="调整智能体列表与编辑区宽度"
      >
        {/* 左侧统一四层来源分组列表 */}
        <AssetListPane
          title={t("agents.listTitle")}
          icon={<Bot size={14} strokeWidth={1.5} />}
          headerActions={
            <Button variant="primary" size="sm" onClick={handleStartCreate}>
              <Plus size={13} strokeWidth={1.5} /> {t("agents.new")}
            </Button>
          }
          items={agents}
          query={query}
          onQueryChange={setQuery}
          searchPlaceholder={t("agents.searchPlaceholder")}
          matchesQuery={matchesAgentQuery}
          originFilter={originFilter}
          onOriginFilterChange={setOriginFilter}
          getOrigin={getAgentOrigin}
          getPluginId={(a) => resolveAssetPluginId(a.id, a.plugin_id)}
          originLabels={originLabels}
          emptyIcon={<Bot size={16} strokeWidth={1.5} />}
          emptyTitle={t("agents.empty")}
          renderItem={(a, origin) => {
            const isSelected = !isNew && selected?.id === a.id;
            const roleLabel =
              a.role_kind === "orchestrator"
                ? t("agents.roleOrchestrator")
                : t("agents.roleExecutor");
            const rtLabel = a.runtime_id
              ? resolveRuntimeDisplayName(runtimeConfigs, a.runtime_id)
              : "";
            const modelInfo = a.model_id
              ? resolveModelDisplayInfo(runtimeConfigs, a.runtime_id, a.model_id)
              : null;
            return (
              <ListItem
                key={a.id}
                bordered
                selected={isSelected}
                onClick={() => {
                  setIsNew(false);
                  setSelectedId(a.id);
                }}
                title={a.name}
                subtitle={
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 4, minWidth: 0 }}>
                    {renderNamespacedId(a.id)}
                    <span>· {roleLabel}</span>
                    {modelInfo ? (
                      <>
                        <span>·</span>
                        <ModelBrandIcon modelId={a.model_id} modelName={modelInfo.label} size={11} />
                        <span
                          className={modelInfo.isFriendly ? "zf-truncate" : "zf-mono zf-truncate"}
                          title={modelInfo.tooltip}
                        >
                          {modelInfo.label}
                        </span>
                      </>
                    ) : a.runtime_id ? (
                      <>
                        <span>·</span>
                        <RuntimeBrandIcon runtimeId={a.runtime_id} size={11} />
                        <span className="zf-truncate" title={rtLabel}>
                          {rtLabel}
                        </span>
                      </>
                    ) : null}
                  </span>
                }
                trailing={
                  isReadonlyOrigin(origin) ? (
                    <Lock size={12} strokeWidth={1.5} style={{ color: "var(--zf-text-faint)" }} />
                  ) : undefined
                }
              />
            );
          }}
        />

        {/* 右侧三页签编辑区 */}
        <Panel>
          {!isNew && !selected ? (
            <PanelBody>
              <EmptyState icon={<Bot size={16} strokeWidth={1.5} />} title={t("agents.selectHint")} />
            </PanelBody>
          ) : (
            <>
              <PanelHeader
                title={
                  isNew ? (
                    t("agents.newTitle")
                  ) : (
                    <span style={{ display: "inline-flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                      <span>{selected?.name ?? id}</span>
                      <code className="zf-mono zf-studio-id-chip">{selected?.id ?? id}</code>
                      {isDirty && !isReadonly && (
                        <Badge variant="warn">{t("common.unsaved")}</Badge>
                      )}
                    </span>
                  )
                }
                actions={
                  !isNew && selected ? (
                    <Badge variant={getOriginBadgeVariant(selectedOrigin)}>
                      {isReadonly && <Lock size={11} strokeWidth={1.5} />}
                      {selectedOrigin === "plugin" && selectedPluginId
                        ? `${originLabels.plugin} · ${selectedPluginId}`
                        : originLabels[selectedOrigin]}
                    </Badge>
                  ) : undefined
                }
              />

              <PanelBody style={{ gap: 12 }}>
                {isReadonly && selected && (
                  <NoticeBanner
                    tone="neutral"
                    icon={<Lock size={14} strokeWidth={1.5} />}
                    action={
                      selectedOrigin === "plugin" && selectedPluginId && onInspectPlugin ? (
                        <Button
                          variant="ghost"
                          size="xs"
                          onClick={() => onInspectPlugin(selectedPluginId)}
                        >
                          <Package size={12} strokeWidth={1.5} /> {t("assets.viewPackage")}
                        </Button>
                      ) : undefined
                    }
                  >
                    {selectedOrigin === "plugin"
                      ? t("assets.readonlyPluginHint", { plugin: selectedPluginId ?? "plugin" })
                      : t("assets.readonlyBuiltinHint")}
                  </NoticeBanner>
                )}

                {isNew && (
                  <ChipGroup label={t("agents.templates")} ariaLabel={t("agents.templates")}>
                    {AGENT_TEMPLATES.map((tpl) => (
                      <Chip
                        key={tpl.key}
                        active={selectedTemplate === tpl.key}
                        onClick={() => applyTemplate(tpl)}
                      >
                        {resolvedLocale === "en" ? tpl.labelEn : tpl.labelZh}
                      </Chip>
                    ))}
                  </ChipGroup>
                )}

                {/* 统一平铺下划线三页签（始终可自由切换） */}
                <Tabs<"prompt" | "capabilities" | "advanced">
                  value={activeTab}
                  onChange={setActiveTab}
                  ariaLabel="Agent 配置分类"
                  items={[
                    { value: "prompt", label: t("agents.tabPrompt") },
                    {
                      value: "capabilities",
                      label: t("agents.tabCapabilities"),
                      count: capabilitiesCount,
                    },
                    {
                      value: "advanced",
                      label: t("agents.tabAdvanced"),
                      count: advancedCount > 0 ? advancedCount : undefined,
                    },
                  ]}
                />

                {activeTab === "prompt" && (
                  <div className="zf-agent-tab-pane is-fill">
                    <div className="zf-agent-editor-meta">
                      <div
                        style={{
                          display: "grid",
                          gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1.45fr) 132px",
                          gap: 10,
                        }}
                      >
                        <Field label={t("agents.id")}>
                          <Input
                            className="zf-mono"
                            value={id}
                            disabled={!isNew || isReadonly}
                            placeholder="rust-architect"
                            onChange={(e) => setId(e.target.value)}
                          />
                        </Field>
                        <Field label={t("agents.name")}>
                          <Input
                            value={name}
                            disabled={isReadonly}
                            placeholder="Rust 架构师"
                            onChange={(e) => setName(e.target.value)}
                          />
                        </Field>
                        <Field label={t("agents.role")}>
                          <Select
                            value={roleKind}
                            disabled={isReadonly}
                            onChange={(e) => setRoleKind(e.target.value)}
                          >
                            <option value="executor">{t("agents.roleExecutor")}</option>
                            <option value="orchestrator">{t("agents.roleOrchestrator")}</option>
                          </Select>
                        </Field>
                      </div>

                      <Field label={t("agents.desc")}>
                        <Input
                          value={description}
                          disabled={isReadonly}
                          placeholder={t("agents.descPlaceholder")}
                          onChange={(e) => setDescription(e.target.value)}
                        />
                      </Field>

                      <div className={supportedEfforts.length > 0 ? "zf-form-grid-3" : "zf-form-grid-2"}>
                        <Field label={t("agents.runtime")}>
                          <Select
                            value={runtimeId}
                            disabled={isReadonly}
                            onValueChange={(nextRt) => {
                              setRuntimeId(nextRt);
                              setModelId("");
                              setReasoningEffort("");
                            }}
                            options={[
                              {
                                value: "",
                                label: <FollowRuntimeLabel label={t("agents.followDefault")} size={13} />,
                                textLabel: t("agents.followDefault"),
                              },
                              ...runtimeConfigs
                                .filter((rt) => rt.enabled || rt.runtime_id === runtimeId)
                                .map((rt) => {
                                  const text = `${rt.display_name} · ${RUNTIME_STATUS_LABEL[rt.status]}`;
                                  return {
                                    value: rt.runtime_id,
                                    disabled: !rt.enabled,
                                    label: (
                                      <RuntimeBrandLabel
                                        runtimeId={rt.runtime_id}
                                        label={text}
                                        size={14}
                                      />
                                    ),
                                    textLabel: text,
                                  };
                                }),
                            ]}
                          />
                        </Field>

                        <Field label={t("agents.model")}>
                          <Select
                            value={modelId}
                            disabled={isReadonly || !runtimeId}
                            onValueChange={(nextModel) => {
                              setModelId(nextModel);
                              setReasoningEffort("");
                            }}
                            options={[
                              (() => {
                                const defaultText = `${t("agents.followDefault")}${
                                  boundRt?.default_model
                                    ? ` · ${
                                        scannedModels.find((m) => m.id === boundRt.default_model)
                                          ?.display_name || boundRt.default_model
                                      }`
                                    : ""
                                }`;
                                return {
                                  value: "",
                                  label: <FollowRuntimeLabel label={defaultText} size={13} />,
                                  textLabel: defaultText,
                                };
                              })(),
                              ...(hasMissingModelFallback
                                ? [
                                    {
                                      value: modelId,
                                      label: (
                                        <ModelBrandLabel
                                          modelId={modelId}
                                          label={modelId}
                                          size={14}
                                          mono
                                        />
                                      ),
                                      textLabel: modelId,
                                    },
                                  ]
                                : []),
                              ...scannedModels.map((m) => ({
                                value: m.id,
                                label: (
                                  <ModelBrandLabel
                                    modelId={m.id}
                                    modelName={m.display_name}
                                    label={m.display_name}
                                    size={14}
                                  />
                                ),
                                textLabel: m.display_name,
                              })),
                            ]}
                          />
                        </Field>

                        {supportedEfforts.length > 0 && (
                          <Field label={t("agents.effort")}>
                            <Select
                              value={reasoningEffort}
                              disabled={isReadonly}
                              onChange={(e) => setReasoningEffort(e.target.value)}
                            >
                              <option value="">{t("agents.followDefault")}</option>
                              {supportedEfforts.map((eff) => (
                                <option key={eff} value={eff}>
                                  {formatReasoningEffortLabel(eff)}
                                </option>
                              ))}
                            </Select>
                          </Field>
                        )}
                      </div>
                    </div>

                    <div className="zf-agent-prompt-section">
                      <div className="zf-agent-prompt-head">
                        <span className="zf-agent-prompt-label">{t("agents.systemPrompt")}</span>
                        <span className="zf-agent-prompt-count zf-mono zf-tabular">
                          {t("agents.charCount", { count: systemPrompt.length })}
                        </span>
                      </div>
                      <Textarea
                        className="zf-mono zf-agent-prompt-textarea"
                        readOnly={isReadonly}
                        value={systemPrompt}
                        placeholder={t("agents.systemPromptPlaceholder")}
                        onChange={(e) => setSystemPrompt(e.target.value)}
                      />
                    </div>
                  </div>
                )}

                {activeTab === "capabilities" && (
                  <div className="zf-agent-tab-pane">
                    <div className="zf-agent-flat-section">
                      <div className="zf-agent-flat-section-head">
                        <span className="zf-agent-flat-section-title">{t("agents.permissionPreset")}</span>
                      </div>
                      <div className="zf-permission-presets">
                        {(
                          [
                            {
                              id: "readonly" as const,
                              icon: <Eye size={14} strokeWidth={1.5} />,
                              title: t("agents.presetReadonly"),
                              desc: t("agents.presetReadonlyDesc"),
                            },
                            {
                              id: "standard" as const,
                              icon: <Terminal size={14} strokeWidth={1.5} />,
                              title: t("agents.presetStandard"),
                              desc: t("agents.presetStandardDesc"),
                            },
                            {
                              id: "isolated" as const,
                              icon: <ShieldCheck size={14} strokeWidth={1.5} />,
                              title: t("agents.presetIsolated"),
                              desc: t("agents.presetIsolatedDesc"),
                            },
                          ] as const
                        ).map((preset) => (
                          <Card
                            key={preset.id}
                            as="button"
                            variant="subtle"
                            tone={activePermissionPreset === preset.id ? "accent" : "neutral"}
                            padding="sm"
                            radius="md"
                            interactive
                            disabled={isReadonly}
                            className="zf-permission-preset-card"
                            onClick={() => applyPermissionPreset(preset.id)}
                          >
                            <span className="zf-permission-preset-top">
                              {preset.icon}
                              <span>{preset.title}</span>
                            </span>
                            <span className="zf-permission-preset-desc">{preset.desc}</span>
                          </Card>
                        ))}
                      </div>
                    </div>

                    <div className="zf-agent-flat-section">
                      <AssetPickerList
                        label="Skills"
                        items={skillPickerItems}
                        selectedIds={skills}
                        disabled={isReadonly}
                        searchPlaceholder={t("skills.searchPlaceholder")}
                        emptyText="暂未添加 Skill"
                        onChange={setSkills}
                      />
                    </div>

                    <div className="zf-agent-flat-section">
                      <AssetPickerList
                        label="MCP"
                        items={mcpPickerItems}
                        selectedIds={mcps}
                        disabled={isReadonly}
                        searchPlaceholder={t("mcp.searchPlaceholder")}
                        emptyText="仅挂载内核 MCP"
                        onChange={(next) =>
                          setMcps(Array.from(new Set(["zeroflow-ui", ...next.filter((m) => m !== "zeroflow-core")])))
                        }
                      />
                    </div>

                    <div className="zf-agent-flat-section">
                      <SwitchRow
                        label={t("agents.allowShell")}
                        checked={allowShell}
                        disabled={isReadonly}
                        onChange={setAllowShell}
                      />
                      <SwitchRow
                        label={t("agents.allowWrite")}
                        checked={allowFileWrite}
                        disabled={isReadonly}
                        onChange={setAllowFileWrite}
                      />
                      <SwitchRow
                        label={t("agents.auditTelemetry")}
                        checked={auditEnabled}
                        disabled={isReadonly}
                        onChange={setAuditEnabled}
                      />

                      <div className="zf-form-grid-2" style={{ marginTop: 4 }}>
                        <Field label={t("agents.worktreePolicy")}>
                          <Select
                            value={worktreeIsolation}
                            disabled={isReadonly}
                            onChange={(e) => setWorktreeIsolation(e.target.value)}
                          >
                            <option value="">{t("agents.worktreeInherit")}</option>
                            <option value="isolated">{t("agents.worktreeIsolated")}</option>
                            <option value="shared">{t("agents.worktreeShared")}</option>
                          </Select>
                        </Field>
                        <Field label={t("agents.disallowedTools")} hint="逗号分隔">
                          <Input
                            className="zf-mono"
                            value={disallowedText}
                            disabled={isReadonly}
                            placeholder="AskUserQuestion"
                            onChange={(e) => setDisallowedText(e.target.value)}
                          />
                        </Field>
                      </div>

                      <div className="zf-form-grid-2" style={{ marginTop: 8 }}>
                        <Field label="Shell 正交模式">
                          <Select
                            aria-label="Agent Shell 正交模式"
                            value={shellMode}
                            disabled={isReadonly}
                            onChange={(e) => setShellMode(e.target.value)}
                          >
                            <option value="">自动推导</option>
                            <option value="none">禁用</option>
                            <option value="zf_only">仅 zf CLI</option>
                            <option value="readonly">只读命令</option>
                            <option value="isolated">隔离目录</option>
                            <option value="full">完整 Shell</option>
                          </Select>
                        </Field>
                        <Field label="写入作用域">
                          <Select
                            aria-label="Agent 写入作用域"
                            value={writeScope}
                            disabled={isReadonly}
                            onChange={(e) => setWriteScope(e.target.value)}
                          >
                            <option value="">自动推导</option>
                            <option value="none">禁止写入</option>
                            <option value="stage_only">仅暂存区</option>
                            <option value="scoped_paths">限定路径</option>
                            <option value="isolated">隔离工作区</option>
                            <option value="workspace">全工作区</option>
                          </Select>
                        </Field>
                      </div>

                      <div className="zf-form-grid-2" style={{ marginTop: 8 }}>
                        <Field label="环境隔离">
                          <Select
                            aria-label="Agent 环境隔离策略"
                            value={isolationMode}
                            disabled={isReadonly}
                            onChange={(e) => setIsolationMode(e.target.value)}
                          >
                            <option value="">自动推导</option>
                            <option value="none">无隔离</option>
                            <option value="stage_dir">暂存目录</option>
                            <option value="git_worktree">Git 工作树</option>
                            <option value="sandbox">沙箱</option>
                          </Select>
                        </Field>
                        <Field label="唯一职责">
                          <Input
                            value={roleMission}
                            disabled={isReadonly}
                            placeholder="职责边界"
                            onChange={(e) => setRoleMission(e.target.value)}
                          />
                        </Field>
                      </div>

                      <div style={{ marginTop: 8 }}>
                        <Field label="明确禁区（每行一条）">
                          <Textarea
                            rows={2}
                            value={roleForbiddenText}
                            disabled={isReadonly}
                            placeholder={"禁止直接修改下游业务代码\n禁止绕过人工审核"}
                            onChange={(e) => setRoleForbiddenText(e.target.value)}
                          />
                        </Field>
                      </div>
                    </div>
                  </div>
                )}

                {activeTab === "advanced" && (
                  <div className="zf-agent-tab-pane">
                    <div className="zf-agent-flat-section">
                      <div className="zf-agent-flat-section-head">
                        <span className="zf-agent-flat-section-title">
                          自定义 Hooks
                        </span>
                        {!isReadonly && (
                          <Button
                            variant="ghost"
                            size="xs"
                            onClick={() =>
                              setCustomHooks((prev) => [
                                ...prev,
                                {
                                  id: `custom-hook-${prev.length + 1}`,
                                  kind: "command",
                                  event: "PostToolUse",
                                  matcher: "*",
                                  command: "",
                                  timeout_ms: 10000,
                                  enabled: true,
                                },
                              ])
                            }
                          >
                            <Plus size={14} strokeWidth={1.5} /> 添加
                          </Button>
                        )}
                      </div>

                      {customHooks.length === 0 ? (
                        <div className="zf-studio-empty-hint">暂无自定义 Hook</div>
                      ) : (
                        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                          {customHooks.map((h, idx) => (
                            <div
                              key={idx}
                              className="zf-kv-row"
                              style={{ gridTemplateColumns: "120px 1fr 1.4fr auto" }}
                            >
                              <Select
                                value={h.event}
                                disabled={isReadonly}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((item, i) =>
                                      i === idx ? { ...item, event: e.target.value } : item
                                    )
                                  )
                                }
                              >
                                <option value="PreToolUse">PreToolUse</option>
                                <option value="PostToolUse">PostToolUse</option>
                                <option value="PreCompact">PreCompact</option>
                              </Select>
                              <Input
                                className="zf-mono"
                                disabled={isReadonly}
                                placeholder="匹配器 (*)"
                                value={h.matcher}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((item, i) =>
                                      i === idx ? { ...item, matcher: e.target.value } : item
                                    )
                                  )
                                }
                              />
                              <Input
                                className="zf-mono"
                                disabled={isReadonly}
                                placeholder="命令"
                                value={h.command}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((item, i) =>
                                      i === idx ? { ...item, command: e.target.value } : item
                                    )
                                  )
                                }
                              />
                              {!isReadonly ? (
                                <Button
                                  variant="ghost"
                                  size="icon"
                                  aria-label="删除 Hook"
                                  onClick={() =>
                                    setCustomHooks((prev) => prev.filter((_, i) => i !== idx))
                                  }
                                >
                                  <Trash2 size={14} strokeWidth={1.5} />
                                </Button>
                              ) : (
                                <span />
                              )}
                            </div>
                          ))}
                        </div>
                      )}
                    </div>

                    <div className="zf-agent-flat-section">
                      <div className="zf-agent-flat-section-head">
                        <span className="zf-agent-flat-section-title">环境变量</span>
                        {!isReadonly && (
                          <Button
                            variant="ghost"
                            size="xs"
                            onClick={() =>
                              setEnvPairs((prev) => [...prev, { key: "", value: "" }])
                            }
                          >
                            <Plus size={14} strokeWidth={1.5} /> 添加
                          </Button>
                        )}
                      </div>

                      {envPairs.length === 0 ? (
                        <div className="zf-studio-empty-hint">暂无环境变量</div>
                      ) : (
                        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                          {envPairs.map((row, idx) => (
                            <div key={idx} className="zf-kv-row">
                              <Input
                                className="zf-mono"
                                disabled={isReadonly}
                                placeholder="KEY"
                                value={row.key}
                                onChange={(e) =>
                                  setEnvPairs((prev) =>
                                    prev.map((item, i) =>
                                      i === idx ? { ...item, key: e.target.value } : item
                                    )
                                  )
                                }
                              />
                              <Input
                                className="zf-mono"
                                disabled={isReadonly}
                                placeholder="VALUE"
                                value={row.value}
                                onChange={(e) =>
                                  setEnvPairs((prev) =>
                                    prev.map((item, i) =>
                                      i === idx ? { ...item, value: e.target.value } : item
                                    )
                                  )
                                }
                              />
                              {!isReadonly ? (
                                <Button
                                  variant="ghost"
                                  size="icon"
                                  aria-label="删除变量"
                                  onClick={() =>
                                    setEnvPairs((prev) => prev.filter((_, i) => i !== idx))
                                  }
                                >
                                  <Trash2 size={14} strokeWidth={1.5} />
                                </Button>
                              ) : (
                                <span />
                              )}
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  </div>
                )}
              </PanelBody>

              <PanelFooter>
                <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                  {!isNew && selected && !isReadonly && (
                    <Button
                      variant="danger"
                      size="md"
                      disabled={saving}
                      onClick={() => void handleDelete()}
                    >
                      <Trash2 size={14} strokeWidth={1.5} /> {t("common.delete")}
                    </Button>
                  )}
                  {isReadonly ? (
                    <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      {selectedOrigin === "plugin"
                        ? t("assets.viewPackage")
                        : t("common.readonly")}
                    </span>
                  ) : null}
                </div>
                <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                  {!isNew && selected && hosts.length > 0 && (
                    <Button
                      variant="secondary"
                      size="md"
                      onClick={() => setPushModalOpen(true)}
                    >
                      <Send size={14} strokeWidth={1.5} /> 推送到主机
                    </Button>
                  )}
                  {isReadonly ? (
                    <Button variant="primary" size="md" onClick={handleForkAgent}>
                      <Copy size={14} strokeWidth={1.5} /> {t("assets.forkCopy")}
                    </Button>
                  ) : (
                    <>
                      {isNew && (
                        <Button
                          variant="ghost"
                          size="md"
                          disabled={saving}
                          onClick={() => {
                            setIsNew(false);
                            setActiveTab("prompt");
                          }}
                        >
                          {t("common.cancel")}
                        </Button>
                      )}
                      <Button
                        variant="primary"
                        size="md"
                        disabled={saving || !id.trim()}
                        title={`${t("common.save")} (${saveShortcutLabel})`}
                        onClick={() => void handleSave()}
                      >
                        <Save size={14} strokeWidth={1.5} />
                        <span>{saving ? t("common.saving") : t("common.save")}</span>
                        <Kbd shortcut="agentSave" />
                      </Button>
                    </>
                  )}
                </div>
              </PanelFooter>
            </>
          )}
        </Panel>
      </ResizableConfigSplit>

      {selected && (
        <PushAssetModal
          open={pushModalOpen}
          onClose={() => setPushModalOpen(false)}
          title="推送智能体到主机"
          assetLabel={`${selected.name} (${selected.id})`}
          description="推送智能体定义到所选主机（同 ID 覆盖，自动剥离敏感环境变量与凭据）。"
          onPushToHost={handlePushAgentToHost}
          onAnySucceeded={(succeededIds) => {
            if (succeededIds.includes(LOCAL_HOST_ID)) {
              void api.forHost(LOCAL_HOST_ID).listAgents().then(onUpdated).catch(() => {});
            }
          }}
        />
      )}
    </div>
  );
}

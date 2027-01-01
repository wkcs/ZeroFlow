import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type KeyboardEvent,
} from "react";
import {
  ArrowLeftRight,
  ArrowRight,
  Check,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Image as ImageIcon,
  Laptop,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  Server,
  Settings2,
  ShieldCheck,
  Square,
  SquareCode,
  SquareTerminal,
  Star,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { formatModCombo, formatShortcut, matchesModKey, matchesShortcut } from "../../platform";
import { useImeCompositionGuard } from "../../utils/ime";
import {
  LOCAL_HOST_ID,
  type HandoffStrategy,
  type HostId,
  type HostKind,
  type IndexedCommand,
  type InteractionMode,
  type ModelDescriptor,
  type RuntimeStatus,
  type RuntimeView,
  type SharedSkill,
  type SlashCommandDescriptor,
} from "../../types";
import { Card, ModelBrandIcon, Popover, RuntimeBrandIcon } from "../ui";
import {
  formatReasoningEffortLabel,
  isSameBrandAsRuntime,
  resolveModelBrand,
} from "../../utils/runtimeDisplay";
import { AttachmentFileIcon, classifyAttachment } from "./ChatAttachmentChips";
import { ChatAttachmentPreviewModal } from "./ChatAttachmentPreviewModal";
import { PermissionModePicker } from "./PermissionModePicker";
import {
  buildSlashMenuItems,
  detectSlashTrigger,
  isSlashCommandText,
  replaceTextRange,
  searchSlashMenuItems,
  type SlashMenuCategory,
  type SlashMenuItem,
} from "./composerSlashSearch";
import {
  formatAttachmentSize,
  getAttachmentExtLabel,
  isImageAttachment,
  type ChatAttachment,
  type QueuedFollowupItem,
  type SlashCommandDef,
} from "./chatTypes";
import {
  clearDraft,
  getDraft,
  makeFlowSessionKey,
  setDraft,
  setFlowRuntimeOptionsState,
  useFlowSession,
} from "./flowSessionStore";

interface RestoredDraftPayload {
  id: number;
  text: string;
  attachments: ChatAttachment[];
}

export interface QuotedInsertionPayload {
  id: number;
  text: string;
}

export interface ActiveRunningNodeItem {
  nodeKey: string;
  label?: string;
  kind?: string;
}

export interface HostMentionOption {
  id: string;
  name: string;
  kind: HostKind;
  online: boolean;
}

interface Props {
  runtimeConfigs: RuntimeView[];
  selectedRuntimeId: string;
  selectedModelId: string;
  selectedEffort: string;
  providerCommands?: SlashCommandDescriptor[];
  providerCommandsLoading?: boolean;
  onRefreshProviderCommands?: () => void;
  pluginCommands?: IndexedCommand[];
  sharedSkills?: SharedSkill[];
  onSelectModel?: (runtimeId: string, modelId: string, defaultEffort?: string) => void;
  onSelectEffort?: (effort: string) => void;
  /** 是否隐藏底部模型选择器与 `/model` 命令（例如 Bot 对话统一在设置窗口配置模型） */
  hideModelPicker?: boolean;
  onSend: (payload: {
    text: string;
    attachments: ChatAttachment[];
    slashCommand?: string;
  }) => Promise<void> | void;
  onExecuteSlash?: (cmd: SlashCommandDef, args: string) => Promise<boolean> | boolean;
  onClearSession?: () => Promise<void> | void;
  onAttachmentError?: (message: string) => void;
  onOpenRuntimeSettings?: () => void;
  restoredDraft?: RestoredDraftPayload | null;
  quotedInsertion?: QuotedInsertionPayload | null;
  isBusy?: boolean;
  activeNodes?: Array<string | ActiveRunningNodeItem>;
  onClickActiveNode?: (nodeKey: string) => void;
  queuedMessages?: QueuedFollowupItem[];
  onInterrupt?: (force?: boolean) => Promise<void> | void;
  onQueueMessage?: (payload: { text: string; attachments: ChatAttachment[] }) => void;
  onSteerMessage?: (payload: { text: string; attachments: ChatAttachment[] }) => Promise<void> | void;
  onRemoveQueued?: (id: string) => void;
  onPromoteQueuedToSteer?: (item: QueuedFollowupItem) => void;
  /** 按会话隔离持久化输入草稿的键名（例如 `plain:${flowId}` 或 `flow:${flowId}`） */
  draftKey?: string;
  /** 仅在检测到跨运行时切换时显示紧凑的交接模式选择器 */
  showHandoffPicker?: boolean;
  /** 当前选择的跨运行时交接模式（默认 `auto`） */
  handoffMode?: HandoffStrategy;
  /** 切换交接模式回调 */
  onSelectHandoffMode?: (mode: HandoffStrategy) => void;
  /** 可选目标执行主机列表（传入时在 1v1 助手对话中开启 `@主机名` 补全与底部主机选择器） */
  hostMentions?: HostMentionOption[];
  /** 当前选定的本轮执行目标主机 ID（默认 `"local"`） */
  selectedTargetHostId?: string;
  /** 切换本轮执行目标主机回调 */
  onSelectTargetHost?: (hostId: string) => void;
  /** 会话所属主机 ID（提供 `flowId` 时用于权限模式与 Plan 热更新） */
  hostId?: HostId;
  /** 会话所属工作区 ID（提供 `flowId` 时用于权限模式热更新路由校验） */
  workspaceId?: string;
  /** 当前会话 Flow ID（传入时启用原生权限选择器与 `Shift+Tab` 轮切持久化） */
  flowId?: string;
  /** 可选初始权限模式兜底值（优先读取 `flowSessionStore` 最新同步值） */
  permissionMode?: string | null;
  /** 可选初始交互模式兜底值（优先读取 `flowSessionStore` 最新同步值） */
  interactionMode?: InteractionMode;
  disabled?: boolean;
}

/** 优雅中断后切换为「强制终止」按钮的等待宽限（毫秒）。 */
const FORCE_STOP_GRACE_MS = 10_000;

const HANDOFF_MODE_OPTIONS: ReadonlyArray<{
  value: HandoffStrategy;
  shortLabel: string;
  label: string;
  description: string;
}> = [
  {
    value: "auto",
    shortLabel: "自动交接",
    label: "自动交接",
    description: "保留高信号历史，切回原运行时自动增量补课",
  },
  {
    value: "briefing",
    shortLabel: "简报交接",
    label: "提炼简报",
    description: "切换前由模型提炼中文简报，失败自动回退",
  },
  {
    value: "fresh",
    shortLabel: "全新开始",
    label: "全新开始",
    description: "不携带前序历史，以干净上下文启动",
  },
];

const MAX_ATTACHMENT_BYTES = 15 * 1024 * 1024;
const MAX_LOCAL_TEXT_PREVIEW_BYTES = 256 * 1024;
const MAX_ATTACHMENTS_COUNT = 16;

const STATUS_DOT_COLOR: Record<RuntimeStatus, string> = {
  ready: "var(--zf-ok)",
  need_login: "var(--zf-warn)",
  offline: "var(--zf-err)",
  disabled: "var(--zf-text-faint)",
};

const STATUS_TEXT: Record<RuntimeStatus, string> = {
  ready: "就绪",
  need_login: "需登录",
  offline: "离线",
  disabled: "禁用",
};

function readFileAsBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const res = typeof reader.result === "string" ? reader.result : "";
      const idx = res.indexOf(";base64,");
      resolve(idx >= 0 ? res.slice(idx + 8) : res);
    };
    reader.onerror = () => reject(reader.error ?? new Error("读取文件失败"));
    reader.readAsDataURL(file);
  });
}

function createImageThumbnail(
  objectUrl: string,
  mime: string
): Promise<{ width?: number; height?: number; thumbnailDataUrl?: string }> {
  return new Promise((resolve) => {
    const img = new Image();
    img.onload = () => {
      const width = img.naturalWidth || undefined;
      const height = img.naturalHeight || undefined;
      try {
        const maxEdge = 360;
        let targetW = img.naturalWidth || maxEdge;
        let targetH = img.naturalHeight || maxEdge;
        if (targetW > maxEdge || targetH > maxEdge) {
          const ratio = Math.min(maxEdge / targetW, maxEdge / targetH);
          targetW = Math.max(1, Math.round(targetW * ratio));
          targetH = Math.max(1, Math.round(targetH * ratio));
        }
        const canvas = document.createElement("canvas");
        canvas.width = targetW;
        canvas.height = targetH;
        const ctx = canvas.getContext("2d");
        if (!ctx) {
          resolve({ width, height });
          return;
        }
        ctx.drawImage(img, 0, 0, targetW, targetH);
        const outMime = mime === "image/png" || mime === "image/webp" ? "image/webp" : "image/jpeg";
        let dataUrl = canvas.toDataURL(outMime, 0.82);
        if (!dataUrl.startsWith("data:image/")) {
          dataUrl = canvas.toDataURL("image/jpeg", 0.8);
        }
        if (dataUrl.length > 140_000) {
          dataUrl = canvas.toDataURL("image/jpeg", 0.65);
        }
        resolve({ width, height, thumbnailDataUrl: dataUrl });
      } catch {
        resolve({ width, height });
      }
    };
    img.onerror = () => resolve({});
    img.src = objectUrl;
  });
}

function normalizeAttachmentName(file: File, fromClipboard: boolean): string {
  const raw = (file.name || "").trim();
  const isGenericPasteName =
    fromClipboard && (!raw || /^image\.(png|jpe?g|webp|gif|bmp)$/i.test(raw));
  if (!isGenericPasteName && raw) return raw;
  const now = new Date();
  const pad = (n: number) => String(n).padStart(2, "0");
  const stamp = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(
    now.getHours()
  )}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
  const ext =
    file.type === "image/jpeg"
      ? "jpg"
      : file.type === "image/webp"
      ? "webp"
      : file.type === "image/gif"
      ? "gif"
      : file.type.startsWith("image/")
      ? "png"
      : "bin";
  return file.type.startsWith("image/") ? `screenshot-${stamp}.${ext}` : `attachment-${stamp}.${ext}`;
}

async function fileToAttachment(file: File, fromClipboard = false): Promise<ChatAttachment> {
  if (file.size > MAX_ATTACHMENT_BYTES) {
    throw new Error(
      `「${file.name || "附件"}」超过 15 MB 上限（当前 ${formatAttachmentSize(file.size)}）`
    );
  }
  const id = `att-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
  const name = normalizeAttachmentName(file, fromClipboard);
  const mime = file.type || "application/octet-stream";
  const isImage = isImageAttachment({ name, mime });

  const dataBase64 = await readFileAsBase64(file);
  let previewUrl: string | undefined;
  let thumbnailDataUrl: string | undefined;
  let width: number | undefined;
  let height: number | undefined;
  let textPreview: string | undefined;

  if (isImage) {
    previewUrl = URL.createObjectURL(file);
    const meta = await createImageThumbnail(previewUrl, mime);
    width = meta.width;
    height = meta.height;
    thumbnailDataUrl = meta.thumbnailDataUrl;
  } else if (file.size <= MAX_LOCAL_TEXT_PREVIEW_BYTES) {
    try {
      const txt = await file.text();
      if (!txt.includes("\u0000")) {
        textPreview = txt;
      }
    } catch {
      textPreview = undefined;
    }
  }

  return {
    id,
    name,
    size: file.size,
    mime,
    kind: isImage ? "image" : textPreview !== undefined ? "text" : "file",
    width,
    height,
    thumbnail_data_url: thumbnailDataUrl,
    previewUrl,
    dataBase64,
    textPreview,
  };
}

interface FlatModelEntry {
  key: string;
  runtime: RuntimeView;
  model: ModelDescriptor;
}

export function ChatComposer({
  runtimeConfigs,
  selectedRuntimeId,
  selectedModelId,
  selectedEffort,
  providerCommands = [],
  providerCommandsLoading = false,
  onRefreshProviderCommands,
  pluginCommands = [],
  sharedSkills = [],
  onSelectModel,
  onSelectEffort,
  hideModelPicker = false,
  onSend,
  onExecuteSlash,
  onClearSession,
  onAttachmentError,
  onOpenRuntimeSettings,
  restoredDraft = null,
  quotedInsertion = null,
  isBusy = false,
  activeNodes = [],
  onClickActiveNode,
  queuedMessages = [],
  onInterrupt,
  onQueueMessage,
  onSteerMessage,
  onRemoveQueued,
  onPromoteQueuedToSteer,
  draftKey,
  showHandoffPicker = false,
  handoffMode = "auto",
  onSelectHandoffMode,
  hostMentions = [],
  selectedTargetHostId,
  onSelectTargetHost,
  hostId = LOCAL_HOST_ID,
  workspaceId,
  flowId,
  permissionMode: permissionModeProp = null,
  interactionMode: interactionModeProp = "default",
  disabled = false,
}: Props) {
  const { t } = useI18n();
  const sessionKey = useMemo(
    () => (flowId ? makeFlowSessionKey(hostId, flowId) : ""),
    [hostId, flowId]
  );
  const sessionSnap = useFlowSession(sessionKey);
  const [text, setText] = useState(() => (draftKey ? getDraft(draftKey).text : ""));
  const [cursorPos, setCursorPos] = useState(0);
  const [attachments, setAttachments] = useState<ChatAttachment[]>(() =>
    draftKey ? getDraft(draftKey).attachments : []
  );
  const activeDraftKeyRef = useRef<string | undefined>(draftKey);
  const [dragging, setDragging] = useState(false);
  const [modelOpen, setModelOpen] = useState(false);
  const [handoffOpen, setHandoffOpen] = useState(false);
  const [railRuntimeId, setRailRuntimeId] = useState<string>("all");
  const [modelSearch, setModelSearch] = useState("");
  const [hoveredModelKey, setHoveredModelKey] = useState<string | null>(null);
  const [slashIndex, setSlashIndex] = useState(0);
  const [hostMentionIndex, setHostMentionIndex] = useState(0);
  const [dismissedHostMentionKey, setDismissedHostMentionKey] = useState<string | null>(null);
  const [hostPickerOpen, setHostPickerOpen] = useState(false);
  const [selectedCommand, setSelectedCommand] = useState<SlashMenuItem | null>(null);
  const [dismissedSlashKey, setDismissedSlashKey] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const [queueExpanded, setQueueExpanded] = useState(true);
  const [previewAtt, setPreviewAtt] = useState<ChatAttachment | null>(null);
  const [stoppingSince, setStoppingSince] = useState<number | null>(null);
  const [forceStopReady, setForceStopReady] = useState(false);
  const [forceStopPending, setForceStopPending] = useState(false);
  const [updatingRuntimeOpt, setUpdatingRuntimeOpt] = useState(false);
  const ime = useImeCompositionGuard();

  const mountedRef = useRef(true);
  const forceStopTimerRef = useRef<number | null>(null);
  const runtimeOptSeqRef = useRef(0);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const composerRef = useRef<HTMLDivElement | null>(null);
  const modelTriggerRef = useRef<HTMLButtonElement | null>(null);
  const handoffTriggerRef = useRef<HTMLButtonElement | null>(null);
  const hostPickerTriggerRef = useRef<HTMLButtonElement | null>(null);
  const modelSearchRef = useRef<HTMLInputElement | null>(null);
  const slashMenuRef = useRef<HTMLDivElement | null>(null);
  const dragDepthRef = useRef(0);
  const lastRestoredIdRef = useRef<number>(0);
  const lastQuotedIdRef = useRef<number>(0);

  const enabledRuntimes = useMemo(
    () => runtimeConfigs.filter((r) => r.enabled),
    [runtimeConfigs]
  );

  const activeRuntime = enabledRuntimes.find((r) => r.runtime_id === selectedRuntimeId);
  const activeModels = activeRuntime?.scan?.models ?? [];
  const activeModelObj = activeModels.find((m) => m.id === selectedModelId);
  const activeSupportedEfforts = activeModelObj?.supported_reasoning_efforts ?? [];
  const activePermissionModes = activeRuntime?.scan?.permission_modes ?? [];
  const activeDefaultPermissionMode = activeRuntime?.scan?.default_permission_mode ?? null;
  const activeSupportsOrthogonalPlan = Boolean(
    activeRuntime?.scan?.capabilities?.supports_orthogonal_plan
  );
  const effectivePermissionMode =
    sessionSnap.permissionMode ?? permissionModeProp ?? activeDefaultPermissionMode ?? null;
  const effectiveInteractionMode: InteractionMode = flowId
    ? sessionSnap.interactionMode
    : interactionModeProp;
  const showPendingRestartHint =
    Boolean(isBusy) && sessionSnap.pendingRestartNotice === "requires_restart";

  const clearForceStopTimer = () => {
    if (forceStopTimerRef.current !== null) {
      window.clearTimeout(forceStopTimerRef.current);
      forceStopTimerRef.current = null;
    }
  };

  // 回合退出忙碌态或组件卸载时立即清理双段式停止计时器与状态
  useEffect(() => {
    if (!isBusy) {
      clearForceStopTimer();
      setStoppingSince(null);
      setForceStopReady(false);
      setForceStopPending(false);
    }
  }, [isBusy]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      clearForceStopTimer();
    };
  }, []);

  const handleStopClick = () => {
    if (!onInterrupt) return;
    if (forceStopReady) {
      if (forceStopPending) return;
      clearForceStopTimer();
      setForceStopPending(true);
      const res = onInterrupt(true);
      if (res && typeof (res as Promise<unknown>).finally === "function") {
        void (res as Promise<unknown>).finally(() => {
          if (mountedRef.current) {
            setForceStopPending(false);
          }
        });
      }
      return;
    }
    if (stoppingSince === null) {
      setStoppingSince(Date.now());
      clearForceStopTimer();
      forceStopTimerRef.current = window.setTimeout(() => {
        forceStopTimerRef.current = null;
        setForceStopReady(true);
      }, FORCE_STOP_GRACE_MS);
    }
    onInterrupt(false);
  };

  const applyRuntimeOptions = async (patch: {
    permission_mode?: string;
    interaction_mode?: InteractionMode;
  }) => {
    if (!flowId || disabled) return;
    const seq = ++runtimeOptSeqRef.current;
    setUpdatingRuntimeOpt(true);
    try {
      const res = await api.forHost(hostId).updateFlowRuntimeOptions({
        flow_id: flowId,
        workspace_id: workspaceId,
        runtime_id: selectedRuntimeId || undefined,
        ...patch,
      });
      if (seq !== runtimeOptSeqRef.current) return;
      setFlowRuntimeOptionsState(sessionKey, {
        permissionMode: res.permission_mode,
        interactionMode: res.interaction_mode === "plan" ? "plan" : "default",
        pendingRestartNotice:
          res.outcome === "requires_restart" && isBusy ? "requires_restart" : null,
      });
    } catch (err) {
      if (seq === runtimeOptSeqRef.current) {
        onAttachmentError?.(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (seq === runtimeOptSeqRef.current) {
        setUpdatingRuntimeOpt(false);
      }
    }
  };

  const cyclePermissionMode = () => {
    if (!flowId || disabled || activePermissionModes.length <= 1) return;
    const currentIdx = activePermissionModes.findIndex(
      (m) => m.id === (effectivePermissionMode ?? activeDefaultPermissionMode)
    );
    const nextIdx = currentIdx >= 0 ? (currentIdx + 1) % activePermissionModes.length : 0;
    const nextMode = activePermissionModes[nextIdx];
    if (nextMode) {
      void applyRuntimeOptions({ permission_mode: nextMode.id });
    }
  };

  const handleComposerKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    // React 合成事件会跨 Portal 冒泡，仅响应真实落在本输入区 DOM 内的 Shift+Tab
    if (!composerRef.current?.contains(e.target as Node | null)) return;
    if (ime.isImeEvent(e) || hostMentionOpen || slashOpen) return;
    if (!matchesShortcut(e, "cyclePermissionMode")) return;
    if (!flowId || disabled || activePermissionModes.length <= 1) return;
    e.preventDefault();
    cyclePermissionMode();
  };

  const allModelEntries = useMemo<FlatModelEntry[]>(() => {
    const out: FlatModelEntry[] = [];
    for (const rt of enabledRuntimes) {
      for (const m of rt.scan?.models ?? []) {
        out.push({
          key: `${rt.runtime_id}/${m.id}`,
          runtime: rt,
          model: m,
        });
      }
    }
    return out;
  }, [enabledRuntimes]);

  const visibleModelEntries = useMemo<FlatModelEntry[]>(() => {
    const q = modelSearch.trim().toLowerCase();
    return allModelEntries.filter((entry) => {
      if (railRuntimeId !== "all" && entry.runtime.runtime_id !== railRuntimeId) {
        return false;
      }
      if (!q) return true;
      return (
        entry.model.display_name.toLowerCase().includes(q) ||
        entry.model.id.toLowerCase().includes(q) ||
        entry.runtime.display_name.toLowerCase().includes(q) ||
        entry.runtime.runtime_id.toLowerCase().includes(q)
      );
    });
  }, [allModelEntries, railRuntimeId, modelSearch]);

  const inspectedEntry = useMemo<FlatModelEntry | null>(() => {
    if (hoveredModelKey) {
      const hit = visibleModelEntries.find((e) => e.key === hoveredModelKey);
      if (hit) return hit;
    }
    const selectedHit = visibleModelEntries.find(
      (e) => e.runtime.runtime_id === selectedRuntimeId && e.model.id === selectedModelId
    );
    if (selectedHit) return selectedHit;
    if (visibleModelEntries.length > 0) return visibleModelEntries[0];
    return (
      allModelEntries.find(
        (e) => e.runtime.runtime_id === selectedRuntimeId && e.model.id === selectedModelId
      ) ?? null
    );
  }, [hoveredModelKey, visibleModelEntries, allModelEntries, selectedRuntimeId, selectedModelId]);

  const slashTrigger = useMemo(
    () => detectSlashTrigger(text, cursorPos),
    [text, cursorPos]
  );

  const currentSlashKey = slashTrigger
    ? `${slashTrigger.rangeStart}:${slashTrigger.query}`
    : null;

  const effectiveProviderCommands = useMemo(() => {
    if (providerCommands.length > 0) return providerCommands;
    return activeRuntime?.scan?.slash_commands ?? [];
  }, [providerCommands, activeRuntime]);

  const supportsCompact = useMemo(() => {
    if (activeRuntime?.scan?.capabilities?.supports_compact !== undefined) {
      return Boolean(activeRuntime.scan.capabilities.supports_compact);
    }
    return selectedRuntimeId === "claude-code" || selectedRuntimeId === "codex";
  }, [activeRuntime, selectedRuntimeId]);

  const filteredCommands = useMemo<SlashMenuItem[]>(() => {
    if (!slashTrigger) return [];
    const available = buildSlashMenuItems({
      runtimeId: selectedRuntimeId,
      runtimeDisplayName: activeRuntime?.display_name ?? (selectedRuntimeId || "Runtime"),
      providerCommands: effectiveProviderCommands,
      pluginCommands,
      sharedSkills,
      supportsCompact,
      isAtPromptStart: !selectedCommand && slashTrigger.rangeStart === 0,
    }).filter((item) => !hideModelPicker || item.command.trim().toLowerCase() !== "/model");
    return searchSlashMenuItems(available, slashTrigger.query);
  }, [
    slashTrigger,
    selectedCommand,
    selectedRuntimeId,
    activeRuntime?.display_name,
    effectiveProviderCommands,
    pluginCommands,
    sharedSkills,
    supportsCompact,
    hideModelPicker,
  ]);

  const slashGroups = useMemo(() => {
    const order: SlashMenuCategory[] = ["builtin", "provider", "mcp_prompt", "skill", "plugin"];
    const labels: Record<SlashMenuCategory, string> = {
      builtin: "ZeroFlow 控制指令",
      provider: `运行时原生指令 · ${activeRuntime?.display_name ?? (selectedRuntimeId || "Runtime")}`,
      mcp_prompt: "MCP 提示",
      plugin: "插件扩展指令",
      skill: "技能",
    };
    const grouped: Array<{
      category: SlashMenuCategory;
      title: string;
      items: Array<{ item: SlashMenuItem; flatIndex: number }>;
    }> = [];
    const buckets = new Map<SlashMenuCategory, Array<{ item: SlashMenuItem; flatIndex: number }>>();
    filteredCommands.forEach((item, flatIndex) => {
      const list = buckets.get(item.category) ?? [];
      list.push({ item, flatIndex });
      buckets.set(item.category, list);
    });
    for (const cat of order) {
      const list = buckets.get(cat);
      if (list && list.length > 0) {
        grouped.push({ category: cat, title: labels[cat], items: list });
      }
    }
    return grouped;
  }, [filteredCommands, activeRuntime?.display_name, selectedRuntimeId]);

  const slashOpen =
    slashTrigger !== null &&
    currentSlashKey !== dismissedSlashKey &&
    (filteredCommands.length > 0 || providerCommandsLoading);

  // 检测 1v1 助手输入框中的 @主机名 触发词（仅在存在在线远端主机且不与邮箱/斜杠冲突时激活）
  const hasOnlineRemoteHost = useMemo(
    () => hostMentions.some((h) => h.id !== "local" && h.online),
    [hostMentions]
  );
  const hostMentionTrigger = useMemo(() => {
    if (!hasOnlineRemoteHost || slashOpen) return null;
    const clamped = Math.max(0, Math.min(cursorPos, text.length));
    const before = text.slice(0, clamped);
    for (let i = before.length - 1; i >= 0; i -= 1) {
      const ch = before[i];
      if (/\s/.test(ch)) return null;
      if (ch === "@") {
        const prev = i > 0 ? before[i - 1] : undefined;
        if (prev && /[a-zA-Z0-9_.]/.test(prev)) return null;
        const query = before.slice(i + 1);
        if (query.includes("@")) return null;
        return { start: i, end: clamped, query };
      }
    }
    return null;
  }, [hasOnlineRemoteHost, slashOpen, cursorPos, text]);

  const filteredHostMentions = useMemo(() => {
    if (!hostMentionTrigger) return [];
    const q = hostMentionTrigger.query.trim().toLowerCase();
    const candidates = hostMentions.filter((h) => h.online || h.id === "local");
    if (!q) return candidates;
    return candidates.filter(
      (h) => h.name.toLowerCase().includes(q) || h.id.toLowerCase().includes(q)
    );
  }, [hostMentionTrigger, hostMentions]);

  const currentHostMentionKey = hostMentionTrigger
    ? `${hostMentionTrigger.start}:${hostMentionTrigger.query}`
    : null;
  const hostMentionOpen =
    hostMentionTrigger !== null &&
    currentHostMentionKey !== dismissedHostMentionKey &&
    filteredHostMentions.length > 0;

  useEffect(() => {
    setHostMentionIndex(0);
  }, [hostMentionTrigger?.start, hostMentionTrigger?.query]);

  const selectHostMention = (host: HostMentionOption) => {
    if (!hostMentionTrigger) return;
    onSelectTargetHost?.(host.id);
    const before = text.slice(0, hostMentionTrigger.start);
    const after = text.slice(hostMentionTrigger.end);
    const insertion = `@${host.name} `;
    const nextText = `${before}${insertion}${after}`;
    const nextCursor = before.length + insertion.length;
    setText(nextText);
    setCursorPos(nextCursor);
    setDismissedHostMentionKey(null);
    window.requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) {
        el.focus();
        el.selectionStart = nextCursor;
        el.selectionEnd = nextCursor;
      }
    });
  };

  const activeTargetHostObj = useMemo(() => {
    const id = selectedTargetHostId?.trim() || "local";
    return hostMentions.find((h) => h.id === id) ?? null;
  }, [hostMentions, selectedTargetHostId]);

  const showTargetHostPicker = Boolean(hostMentions.length > 1 && onSelectTargetHost);

  useEffect(() => {
    setSlashIndex(0);
  }, [slashTrigger?.query, slashTrigger?.rangeStart]);

  useEffect(() => {
    if (!slashOpen) return;
    slashMenuRef.current
      ?.querySelector(".zf-slash-item.is-active")
      ?.scrollIntoView({ block: "nearest" });
  }, [slashIndex, slashOpen]);

  // Restore draft when user clicks Undo (↩) on the latest assistant turn
  useEffect(() => {
    if (!restoredDraft || restoredDraft.id === lastRestoredIdRef.current) return;
    lastRestoredIdRef.current = restoredDraft.id;
    setSelectedCommand(null);
    setDismissedSlashKey(null);
    setText(restoredDraft.text);
    setAttachments(restoredDraft.attachments);
    window.requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) {
        el.focus();
        el.selectionStart = el.value.length;
        el.selectionEnd = el.value.length;
      }
    });
  }, [restoredDraft]);

  // 响应全局右键菜单「引用到当前对话」：以 Markdown 引用块追加到草稿末尾并聚焦
  useEffect(() => {
    if (!quotedInsertion || quotedInsertion.id === lastQuotedIdRef.current) return;
    lastQuotedIdRef.current = quotedInsertion.id;
    const block = quotedInsertion.text
      .split(/\r?\n/)
      .map((line) => `> ${line}`)
      .join("\n");
    setText((prev) => {
      const trimmed = prev.trimEnd();
      return trimmed ? `${trimmed}\n\n${block}\n\n` : `${block}\n\n`;
    });
    window.requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) {
        el.focus();
        el.selectionStart = el.value.length;
        el.selectionEnd = el.value.length;
      }
    });
  }, [quotedInsertion]);

  // 切换 draftKey 时先加载目标会话草稿，防止把上一会话草稿误写入新会话
  useEffect(() => {
    if (activeDraftKeyRef.current === draftKey) return;
    activeDraftKeyRef.current = draftKey;
    const saved = draftKey ? getDraft(draftKey) : { text: "", attachments: [] };
    setSelectedCommand(null);
    setDismissedSlashKey(null);
    setDismissedHostMentionKey(null);
    setText(saved.text);
    setAttachments(saved.attachments);
  }, [draftKey]);

  // 实时同步当前草稿到全局存储，切走后再切回保持输入内容与附件不丢失
  useEffect(() => {
    if (!draftKey || activeDraftKeyRef.current !== draftKey) return;
    if (!text && attachments.length === 0) {
      clearDraft(draftKey);
    } else {
      setDraft(draftKey, { text, attachments });
    }
  }, [draftKey, text, attachments]);

  // Auto-grow textarea height smoothly with content
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    const nextH = Math.min(Math.max(el.scrollHeight, 22), 150);
    el.style.height = `${nextH}px`;
  }, [text, selectedCommand]);

  const closeModelPicker = () => {
    setModelOpen(false);
    setHoveredModelKey(null);
    setModelSearch("");
  };

  const openModelPicker = () => {
    if (hideModelPicker) return;
    const hasSelectedRt = enabledRuntimes.some((r) => r.runtime_id === selectedRuntimeId);
    setRailRuntimeId(hasSelectedRt ? selectedRuntimeId : "all");
    setModelSearch("");
    setHoveredModelKey(
      selectedRuntimeId && selectedModelId ? `${selectedRuntimeId}/${selectedModelId}` : null
    );
    setModelOpen(true);
    if (currentSlashKey) {
      setDismissedSlashKey(currentSlashKey);
    }
    window.requestAnimationFrame(() => {
      modelSearchRef.current?.focus();
    });
  };

  // 处理 slash 菜单外部点击/Esc，以及模型选择器的 Ctrl/Cmd+1..9 快捷切换（模型浮层的点击外部/Esc 由 Popover 统一接管）
  useEffect(() => {
    if (!modelOpen && !slashOpen) return;

    const onPointerDown = (e: PointerEvent | MouseEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (
        slashOpen &&
        currentSlashKey &&
        !slashMenuRef.current?.contains(target) &&
        !textareaRef.current?.contains(target)
      ) {
        setDismissedSlashKey(currentSlashKey);
      }
    };

    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape" && !modelOpen) {
        if (currentSlashKey) {
          setDismissedSlashKey(currentSlashKey);
        }
        return;
      }
      if (modelOpen && matchesModKey(e) && !e.altKey && !e.shiftKey) {
        const digit = Number(e.key);
        if (digit >= 1 && digit <= 9) {
          const entry = visibleModelEntries[digit - 1];
          if (entry) {
            e.preventDefault();
            const isSame =
              entry.runtime.runtime_id === selectedRuntimeId &&
              entry.model.id === selectedModelId;
            const nextEffort = isSame
              ? selectedEffort
              : entry.model.default_reasoning_effort ??
                entry.runtime.default_reasoning_effort ??
                "";
            onSelectModel?.(entry.runtime.runtime_id, entry.model.id, nextEffort);
          }
        }
      }
    };

    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [
    modelOpen,
    slashOpen,
    currentSlashKey,
    visibleModelEntries,
    selectedRuntimeId,
    selectedModelId,
    selectedEffort,
    onSelectModel,
  ]);

  const addFiles = async (files: FileList | File[], fromClipboard = false) => {
    const arr = Array.from(files);
    if (arr.length === 0) return;

    const remainingSlots = Math.max(0, MAX_ATTACHMENTS_COUNT - attachments.length);
    if (remainingSlots === 0) {
      onAttachmentError?.(`单条消息最多支持 ${MAX_ATTACHMENTS_COUNT} 个附件`);
      return;
    }
    const slice = arr.slice(0, remainingSlots);
    if (arr.length > remainingSlots) {
      onAttachmentError?.(`单条消息最多支持 ${MAX_ATTACHMENTS_COUNT} 个附件，已截取前 ${remainingSlots} 个`);
    }

    const mapped: ChatAttachment[] = [];
    for (const f of slice) {
      try {
        mapped.push(await fileToAttachment(f, fromClipboard));
      } catch (err) {
        onAttachmentError?.(err instanceof Error ? err.message : String(err));
      }
    }
    if (mapped.length > 0) {
      setAttachments((prev) => [...prev, ...mapped]);
    }
  };

  const removeAttachment = (id: string) => {
    setAttachments((prev) => {
      const target = prev.find((a) => a.id === id);
      if (target?.previewUrl) URL.revokeObjectURL(target.previewUrl);
      return prev.filter((a) => a.id !== id);
    });
  };

  const editQueuedItem = (item: QueuedFollowupItem) => {
    onRemoveQueued?.(item.id);
    setText((prev) => (prev.trim() ? `${item.text}\n${prev}` : item.text));
    if (item.attachments.length > 0) {
      setAttachments((prev) => [...item.attachments, ...prev]);
    }
    window.requestAnimationFrame(() => {
      textareaRef.current?.focus();
    });
  };

  const selectSlashMenuItem = (item: SlashMenuItem) => {
    setDismissedSlashKey(null);
    const trigger = slashTrigger;

    if (!selectedCommand && (!trigger || trigger.rangeStart === 0)) {
      let cleanedText = text;
      let nextCursor = 0;
      if (trigger) {
        const replaced = replaceTextRange(text, trigger.rangeStart, trigger.rangeEnd, "");
        cleanedText = replaced.text.startsWith(" ") ? replaced.text.slice(1) : replaced.text;
        nextCursor = 0;
      }
      setSelectedCommand(item);
      setText(cleanedText);
      setCursorPos(nextCursor);
      window.requestAnimationFrame(() => {
        const el = textareaRef.current;
        if (el) {
          el.focus();
          el.selectionStart = nextCursor;
          el.selectionEnd = nextCursor;
        }
      });
      return;
    }

    const insertion = `${item.command} `;
    const next = trigger
      ? replaceTextRange(text, trigger.rangeStart, trigger.rangeEnd, insertion)
      : { text: insertion, cursor: insertion.length };
    setText(next.text);
    setCursorPos(next.cursor);
    window.requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) {
        el.focus();
        el.selectionStart = next.cursor;
        el.selectionEnd = next.cursor;
      }
    });
  };

  const buildCombinedDraftText = (): string => {
    const trimmed = text.trim();
    if (!selectedCommand) return trimmed;
    return trimmed ? `${selectedCommand.command} ${trimmed}` : selectedCommand.command;
  };

  const handleQueueCurrent = () => {
    const combinedText = buildCombinedDraftText();
    if ((!combinedText && attachments.length === 0) || !onQueueMessage) return;
    onQueueMessage({ text: combinedText, attachments: [...attachments] });
    setSelectedCommand(null);
    setText("");
    setCursorPos(0);
    setAttachments([]);
    setDismissedSlashKey(null);
  };

  const handleSteerCurrent = async () => {
    const combinedText = buildCombinedDraftText();
    if ((!combinedText && attachments.length === 0) || !onSteerMessage) return;
    // 斜杠命令等待当前轮次完成后发送，而非在轮次中途插入
    if (Boolean(selectedCommand) || isSlashCommandText(combinedText, attachments.length)) {
      if (onQueueMessage) {
        handleQueueCurrent();
        onAttachmentError?.("斜杠命令需等待当前回合完成后执行，已加入待发送队列");
      }
      return;
    }
    const curAtts = [...attachments];
    setSelectedCommand(null);
    setText("");
    setCursorPos(0);
    setAttachments([]);
    setDismissedSlashKey(null);
    await onSteerMessage({ text: combinedText, attachments: curAtts });
  };

  const handleSubmit = async () => {
    const activeCommand = selectedCommand;
    const trimmedText = text.trim();
    const combinedText = buildCombinedDraftText();
    if ((!combinedText && attachments.length === 0) || disabled) return;

    const hasSlash =
      Boolean(activeCommand) || isSlashCommandText(combinedText, attachments.length);
    if (hasSlash) {
      const firstToken = activeCommand
        ? activeCommand.command
        : combinedText.split(/\s+/, 1)[0] ?? "";
      const lowerToken = firstToken.toLowerCase();
      const args = activeCommand ? trimmedText : combinedText.slice(firstToken.length).trim();

      if (!hideModelPicker && lowerToken === "/model" && !args) {
        setSelectedCommand(null);
        setText("");
        setCursorPos(0);
        setDismissedSlashKey(null);
        openModelPicker();
        return;
      }
      if (lowerToken === "/clear" && !args) {
        if (isBusy) {
          onAttachmentError?.("请先等待当前回合完成或点击停止后再开启新会话");
          return;
        }
        setSelectedCommand(null);
        setText("");
        setCursorPos(0);
        setDismissedSlashKey(null);
        setAttachments((prev) => {
          prev.forEach((a) => {
            if (a.previewUrl) URL.revokeObjectURL(a.previewUrl);
          });
          return [];
        });
        await onClearSession?.();
        return;
      }
      if (onExecuteSlash) {
        const handled = await onExecuteSlash(
          {
            command: lowerToken,
            label: firstToken,
            description: activeCommand?.description ?? "",
          },
          args
        );
        if (handled) {
          setSelectedCommand(null);
          setText("");
          setCursorPos(0);
          setDismissedSlashKey(null);
          return;
        }
      }
      if (isBusy && onQueueMessage) {
        onQueueMessage({ text: combinedText, attachments: [...attachments] });
        setSelectedCommand(null);
        setText("");
        setCursorPos(0);
        setAttachments([]);
        setDismissedSlashKey(null);
        return;
      }
      const curAtts = [...attachments];
      setSelectedCommand(null);
      setText("");
      setCursorPos(0);
      setAttachments([]);
      setDismissedSlashKey(null);
      setSending(true);
      try {
        await onSend({
          text: combinedText,
          attachments: curAtts,
          slashCommand: lowerToken,
        });
      } finally {
        setSending(false);
      }
      return;
    }

    if (isBusy || sending) {
      handleQueueCurrent();
      return;
    }

    setSelectedCommand(null);
    setText("");
    setCursorPos(0);
    setDismissedSlashKey(null);
    setDismissedHostMentionKey(null);
    const currentAtts = [...attachments];
    setAttachments([]);
    setSending(true);
    try {
      await onSend({ text: trimmedText, attachments: currentAtts });
    } finally {
      setSending(false);
    }
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (ime.isImeEvent(e)) return;

    if (hostMentionOpen && filteredHostMentions.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setHostMentionIndex((i) => (i + 1) % filteredHostMentions.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setHostMentionIndex(
          (i) => (i - 1 + filteredHostMentions.length) % filteredHostMentions.length
        );
        return;
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        e.preventDefault();
        const chosen = filteredHostMentions[hostMentionIndex] ?? filteredHostMentions[0];
        if (chosen) selectHostMention(chosen);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        if (currentHostMentionKey) {
          setDismissedHostMentionKey(currentHostMentionKey);
        }
        return;
      }
    }

    if (slashOpen && filteredCommands.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setSlashIndex((i) => (i + 1) % filteredCommands.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setSlashIndex((i) => (i - 1 + filteredCommands.length) % filteredCommands.length);
        return;
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        e.preventDefault();
        const chosen = filteredCommands[slashIndex];
        if (chosen) selectSlashMenuItem(chosen);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        if (currentSlashKey) {
          setDismissedSlashKey(currentSlashKey);
        }
        return;
      }
    }

    if (
      e.key === "Backspace" &&
      selectedCommand &&
      e.currentTarget.selectionStart === 0 &&
      e.currentTarget.selectionEnd === 0
    ) {
      e.preventDefault();
      setSelectedCommand(null);
      return;
    }

    if (matchesShortcut(e, "composerSteer") && isBusy && onSteerMessage) {
      e.preventDefault();
      void handleSteerCurrent();
      return;
    }

    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void handleSubmit();
    }
  };

  const handlePaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const picked: File[] = [];
    const items = e.clipboardData?.items;
    if (items && items.length > 0) {
      for (let i = 0; i < items.length; i++) {
        const it = items[i];
        if (it.kind === "file") {
          const f = it.getAsFile();
          if (f) picked.push(f);
        }
      }
    }
    if (picked.length === 0 && e.clipboardData?.files?.length) {
      picked.push(...Array.from(e.clipboardData.files));
    }
    if (picked.length > 0) {
      e.preventDefault();
      void addFiles(picked, true);
    }
  };

  const handleDragEnter = (e: DragEvent<HTMLElement>) => {
    e.preventDefault();
    dragDepthRef.current += 1;
    setDragging(true);
  };

  const handleDragLeave = (e: DragEvent<HTMLElement>) => {
    e.preventDefault();
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) {
      setDragging(false);
    }
  };

  const handleDrop = (e: DragEvent<HTMLElement>) => {
    e.preventDefault();
    dragDepthRef.current = 0;
    setDragging(false);
    if (e.dataTransfer?.files?.length) {
      void addFiles(e.dataTransfer.files, false);
    }
  };

  const readyRuntimeCount = useMemo(
    () => enabledRuntimes.filter((r) => r.status === "ready").length,
    [enabledRuntimes]
  );
  const railRuntime =
    railRuntimeId === "all"
      ? null
      : enabledRuntimes.find((r) => r.runtime_id === railRuntimeId) ?? null;

  const hasDraft = Boolean(selectedCommand || text.trim() || attachments.length > 0);
  const activeEffortDisplay =
    activeSupportedEfforts.length > 0
      ? formatReasoningEffortLabel(selectedEffort, "Default")
      : "";
  const modelButtonLabel =
    activeModelObj?.display_name ||
    selectedModelId ||
    activeRuntime?.display_name ||
    selectedRuntimeId ||
    "选择模型";
  const showTriggerModelIcon = Boolean(
    selectedModelId &&
      resolveModelBrand(selectedModelId, activeModelObj?.display_name) &&
      !isSameBrandAsRuntime(selectedRuntimeId, selectedModelId, activeModelObj?.display_name)
  );
  const runtimeTooltip = `${activeRuntime?.display_name ?? (selectedRuntimeId || "Runtime")}${
    activeModelObj ? ` · ${activeModelObj.display_name}` : selectedModelId ? ` · ${selectedModelId}` : ""
  }${activeEffortDisplay ? ` · ${activeEffortDisplay}` : ""}`;

  const inspectedEfforts = inspectedEntry?.model.supported_reasoning_efforts ?? [];
  const isInspectedSelected = Boolean(
    inspectedEntry &&
      inspectedEntry.runtime.runtime_id === selectedRuntimeId &&
      inspectedEntry.model.id === selectedModelId
  );

  // 选择思考等级后浮层保持打开，由用户通过触发按钮 / Esc / 点击外部主动关闭
  const handlePickReasoning = (effortValue: string) => {
    if (!inspectedEntry) return;
    if (isInspectedSelected) {
      onSelectEffort?.(effortValue);
    } else {
      onSelectModel?.(inspectedEntry.runtime.runtime_id, inspectedEntry.model.id, effortValue);
    }
  };

  const normalizedActiveNodes = useMemo<ActiveRunningNodeItem[]>(
    () =>
      activeNodes.map((item) =>
        typeof item === "string"
          ? { nodeKey: item, label: item }
          : { nodeKey: item.nodeKey, label: item.label || item.nodeKey, kind: item.kind }
      ),
    [activeNodes]
  );

  return (
    <div ref={composerRef} className="zf-tl-composer-shell" onKeyDown={handleComposerKeyDown}>
      {normalizedActiveNodes.length > 0 && (
        <div className="zf-tl-active-nodes-bar" role="region" aria-label="正在运行的节点">
          <span className="zf-tl-active-nodes-label">
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
            <span>正在运行</span>
          </span>
          <div className="zf-tl-active-nodes-list">
            {normalizedActiveNodes.map((node) => {
              const displayLabel = node.label || node.nodeKey;
              const rolePrefix = node.kind === "workflow" ? "工作流编排节点" : "节点";
              const tooltip =
                displayLabel !== node.nodeKey
                  ? `查看${rolePrefix}「${displayLabel}」(${node.nodeKey}) 的对话轨迹`
                  : `查看${rolePrefix}「${node.nodeKey}」的对话轨迹`;
              return (
                <button
                  key={node.nodeKey}
                  type="button"
                  className="zf-tl-active-node-chip"
                  title={tooltip}
                  onClick={() => onClickActiveNode?.(node.nodeKey)}
                >
                  <span className="zf-tl-active-node-dot" aria-hidden="true" />
                  <span className="zf-tl-active-node-name">{displayLabel}</span>
                </button>
              );
            })}
          </div>
        </div>
      )}

      {queuedMessages.length > 0 && (
        <div className="zf-tl-queue-tray">
          <button
            type="button"
            className="zf-tl-queue-head"
            onClick={() => setQueueExpanded((v) => !v)}
            aria-expanded={queueExpanded}
          >
            <span className="zf-tl-queue-head-left">
              <span className="zf-tl-queue-title">待发送队列</span>
              <span className="zf-tl-queue-count zf-tabular">{queuedMessages.length}</span>
              <span className="zf-tl-queue-hint">当前轮次完成后自动发送</span>
            </span>
            <span className="zf-tl-queue-chevron">
              {queueExpanded ? <ChevronDown size={14} /> : <ChevronUp size={14} />}
            </span>
          </button>

          {queueExpanded && (
            <div className="zf-tl-queue-list">
              {queuedMessages.map((q) => {
                const qImages = q.attachments.filter((a) => isImageAttachment(a));
                const qFiles = q.attachments.filter((a) => !isImageAttachment(a));
                return (
                  <div key={q.id} className="zf-tl-queue-item">
                    <div className="zf-tl-queue-main">
                      {qImages.length > 0 && (
                        <div className="zf-tl-queue-thumbs">
                          {qImages.slice(0, 2).map((img) => {
                            const src = img.previewUrl || img.thumbnail_data_url;
                            return (
                              <button
                                key={img.id}
                                type="button"
                                className="zf-tl-queue-thumb-btn"
                                title={img.name}
                                onClick={() => setPreviewAtt(img)}
                              >
                                {src ? (
                                  <img src={src} alt={img.name} className="zf-tl-queue-thumb" />
                                ) : (
                                  <ImageIcon size={12} />
                                )}
                              </button>
                            );
                          })}
                          {qImages.length > 2 && (
                            <span className="zf-tl-queue-more">+{qImages.length - 2}</span>
                          )}
                        </div>
                      )}
                      {qFiles.length > 0 && (
                        <span className="zf-tl-queue-file-pill" title={qFiles.map((f) => f.name).join(", ")}>
                          <AttachmentFileIcon att={qFiles[0]} size={11} />
                          <span>
                            {qFiles.length === 1 ? qFiles[0].name : `${qFiles.length} 个文件`}
                          </span>
                        </span>
                      )}
                      <span className="zf-tl-queue-text" title={q.text}>
                        {q.text || (q.attachments.length > 0 ? `附带 ${q.attachments.length} 个附件` : "")}
                      </span>
                    </div>

                    <div className="zf-tl-queue-actions">
                      {isBusy && onPromoteQueuedToSteer && (
                        <button
                          type="button"
                          className="zf-tl-queue-icon-btn"
                          title="立即插入当前运行中的编排会话"
                          aria-label="立即插入"
                          onClick={() => onPromoteQueuedToSteer(q)}
                        >
                          <ArrowRight size={13} />
                        </button>
                      )}
                      <button
                        type="button"
                        className="zf-tl-queue-icon-btn"
                        title="放回输入框编辑"
                        aria-label="编辑队列消息"
                        onClick={() => editQueuedItem(q)}
                      >
                        <Pencil size={12} />
                      </button>
                      {onRemoveQueued && (
                        <button
                          type="button"
                          className="zf-tl-queue-icon-btn is-danger"
                          title="移出队列"
                          aria-label="移出队列"
                          onClick={() => onRemoveQueued(q.id)}
                        >
                          <Trash2 size={12} />
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}

      {showPendingRestartHint && (
        <div className="zf-composer-restart-hint" role="status" aria-live="polite">
          <span className="zf-composer-restart-dot" aria-hidden="true" />
          <span>{t("runtime.pendingRestartNotice")}</span>
        </div>
      )}

      <Card
        variant="elevated"
        padding="none"
        radius="xl"
        overflow="visible"
        className={`zf-tl-composer-card ${dragging ? "is-dragging" : ""} ${
          isBusy ? "is-busy" : ""
        }`.trim()}
        onDragEnter={handleDragEnter}
        onDragOver={(e) => e.preventDefault()}
        onDragLeave={handleDragLeave}
        onDrop={handleDrop}
      >
        {dragging && (
          <div className="zf-composer-drop-overlay" aria-hidden="true">
            <Upload size={18} />
            <span>松开以添加图片或文件附件</span>
          </div>
        )}

        {hostMentionOpen && (
          <div
            className="zf-composer-popover zf-host-mention-popover"
            role="listbox"
            aria-label="选择目标执行主机"
          >
            <div className="zf-room-mention-popover-head">
              <span>执行目标主机</span>
              <span className="zf-tabular">{filteredHostMentions.length}</span>
            </div>
            {filteredHostMentions.map((host, idx) => {
              const active = idx === hostMentionIndex;
              const isSelected = (selectedTargetHostId || "local") === host.id;
              return (
                <button
                  key={host.id}
                  type="button"
                  role="option"
                  aria-selected={active}
                  className={`zf-room-mention-option ${active ? "is-active" : ""}`.trim()}
                  title={`${host.name} (${host.id})`}
                  onMouseDown={(e) => e.preventDefault()}
                  onMouseEnter={() => setHostMentionIndex(idx)}
                  onClick={() => selectHostMention(host)}
                >
                  {host.kind === "local" ? (
                    <Laptop size={14} strokeWidth={1.5} aria-hidden="true" />
                  ) : host.kind === "paired" ? (
                    <ShieldCheck size={14} strokeWidth={1.5} aria-hidden="true" />
                  ) : (
                    <Server size={14} strokeWidth={1.5} aria-hidden="true" />
                  )}
                  <span className="zf-room-mention-option-name">{host.name}</span>
                  <span className="zf-room-mention-option-role">
                    {isSelected ? "当前" : host.kind === "local" ? "本机" : "远端"}
                  </span>
                </button>
              );
            })}
          </div>
        )}

        {slashOpen && (
          <div ref={slashMenuRef} className="zf-composer-popover zf-slash-menu" role="listbox">
            {slashGroups.length === 0 ? (
              <div className="zf-slash-empty">
                {providerCommandsLoading
                  ? "正在探测当前运行时原生斜杠命令..."
                  : "没有匹配的斜杠命令"}
              </div>
            ) : (
              slashGroups.map((group) => (
                <div key={group.category} className="zf-slash-group">
                  <div className="zf-slash-group-head">
                    <span>{group.title}</span>
                    {group.category === "provider" && onRefreshProviderCommands && (
                      <button
                        type="button"
                        className="zf-slash-refresh-btn"
                        title="重新探测运行时命令与技能"
                        onClick={(e) => {
                          e.stopPropagation();
                          onRefreshProviderCommands();
                        }}
                      >
                        <RefreshCw
                          size={11}
                          className={providerCommandsLoading ? "zf-spin-icon" : ""}
                        />
                      </button>
                    )}
                  </div>
                  {group.items.map(({ item, flatIndex }) => (
                    <button
                      key={item.id}
                      type="button"
                      role="option"
                      aria-selected={flatIndex === slashIndex}
                      className={`zf-slash-item ${
                        flatIndex === slashIndex ? "is-active" : ""
                      }`.trim()}
                      onMouseEnter={() => setSlashIndex(flatIndex)}
                      onClick={() => selectSlashMenuItem(item)}
                    >
                      <span className="zf-slash-cmd-wrap">
                        <span className="zf-slash-cmd zf-mono" title={item.label}>
                          {item.label}
                        </span>
                        {item.argumentHint && (
                          <span className="zf-slash-arg-hint zf-mono" title={item.argumentHint}>
                            {item.argumentHint}
                          </span>
                        )}
                      </span>
                      <span className="zf-slash-meta">
                        <span className="zf-slash-desc" title={item.description}>
                          {item.description}
                        </span>
                        {item.sourceLabel && (
                          <span className="zf-slash-badge">{item.sourceLabel}</span>
                        )}
                      </span>
                    </button>
                  ))}
                </div>
              ))
            )}
          </div>
        )}

        {attachments.length > 0 && (
          <div className="zf-composer-att-strip">
            {attachments.map((att) => {
              const isImg = isImageAttachment(att);
              const imgSrc = att.previewUrl || att.thumbnail_data_url;
              if (isImg) {
                return (
                  <div key={att.id} className="zf-composer-img-item">
                    <Card
                      as="button"
                      variant="inset"
                      padding="none"
                      radius="md"
                      interactive
                      className="zf-composer-img-card"
                      title={`预览图片：${att.name}`}
                      onClick={() => setPreviewAtt(att)}
                    >
                      {imgSrc ? (
                        <img src={imgSrc} alt={att.name} className="zf-composer-img-thumb" />
                      ) : (
                        <ImageIcon size={18} />
                      )}
                    </Card>
                    <button
                      type="button"
                      className="zf-composer-att-x"
                      aria-label={`移除 ${att.name}`}
                      onClick={() => removeAttachment(att.id)}
                    >
                      <X size={10} />
                    </button>
                  </div>
                );
              }
              const cat = classifyAttachment(att);
              const ext = getAttachmentExtLabel(att);
              const sz = formatAttachmentSize(att.size);
              return (
                <div key={att.id} className="zf-composer-file-item">
                  <Card
                    as="button"
                    variant="subtle"
                    padding="none"
                    radius="md"
                    interactive
                    className="zf-composer-file-card"
                    title={`预览文件：${att.name}${sz ? ` (${sz})` : ""}`}
                    onClick={() => setPreviewAtt(att)}
                  >
                    <span className={`zf-att-icon-badge is-${cat}`}>
                      <AttachmentFileIcon att={att} size={15} />
                    </span>
                    <span className="zf-composer-file-info">
                      <span className="zf-composer-file-name">{att.name}</span>
                      <span className="zf-composer-file-meta">
                        {ext}
                        {sz ? ` · ${sz}` : ""}
                      </span>
                    </span>
                  </Card>
                  <button
                    type="button"
                    className="zf-composer-att-x"
                    aria-label={`移除 ${att.name}`}
                    onClick={() => removeAttachment(att.id)}
                  >
                    <X size={10} />
                  </button>
                </div>
              );
            })}
          </div>
        )}

        <div
          className="zf-tl-composer-input-row"
          onClick={(e) => {
            if (e.target === e.currentTarget) {
              textareaRef.current?.focus();
            }
          }}
        >
          {selectedCommand && (
            <span className="zf-composer-slash-token" title={selectedCommand.command}>
              {selectedCommand.category === "skill" ? (
                <SquareCode size={15} strokeWidth={1.5} className="zf-composer-slash-token-icon" aria-hidden="true" />
              ) : (
                <SquareTerminal size={15} strokeWidth={1.5} className="zf-composer-slash-token-icon" aria-hidden="true" />
              )}
              <span className="zf-composer-slash-token-label">
                {selectedCommand.category === "skill" ? selectedCommand.name : selectedCommand.command}
              </span>
              <button
                type="button"
                className="zf-composer-slash-token-remove"
                aria-label="移除命令"
                title="移除命令"
                onClick={(e) => {
                  e.stopPropagation();
                  setSelectedCommand(null);
                  window.requestAnimationFrame(() => {
                    textareaRef.current?.focus();
                  });
                }}
              >
                <X size={11} />
              </button>
            </span>
          )}

          <textarea
            ref={textareaRef}
            className="zf-tl-composer-input"
            rows={1}
            disabled={disabled}
            placeholder={
              selectedCommand
                ? selectedCommand.argumentHint ?? ""
                : isBusy
                ? `输入追加指令（Enter 加入队列，${formatShortcut("composerSteer")} 立即插入）...`
                : `想问什么都可以，输入 / 使用命令，拖拽或 ${formatShortcut("composerPaste")} 粘贴图片/文件`
            }
            value={text}
            onChange={(e) => {
              setText(e.target.value);
              setCursorPos(e.target.selectionStart ?? e.target.value.length);
              setDismissedSlashKey(null);
              setDismissedHostMentionKey(null);
            }}
            onSelect={(e) => {
              setCursorPos(e.currentTarget.selectionStart ?? e.currentTarget.value.length);
            }}
            onClick={(e) => {
              setCursorPos(e.currentTarget.selectionStart ?? e.currentTarget.value.length);
            }}
            onKeyUp={(e) => {
              setCursorPos(e.currentTarget.selectionStart ?? e.currentTarget.value.length);
            }}
            onCompositionStart={ime.onCompositionStart}
            onCompositionEnd={ime.onCompositionEnd}
            onKeyDown={handleKeyDown}
            onPaste={handlePaste}
          />
        </div>

        <div className="zf-composer-bar">
          <div className="zf-composer-tools">
            <input
              ref={fileInputRef}
              type="file"
              multiple
              hidden
              onChange={(e) => {
                if (e.target.files) void addFiles(e.target.files, false);
                e.target.value = "";
              }}
            />

            <button
              type="button"
              className="zf-tl-ghost-icon"
              title={`添加文件或图片（支持拖拽 / ${formatShortcut("composerPaste")} 粘贴截图）`}
              aria-label="添加文件或图片"
              onClick={() => fileInputRef.current?.click()}
            >
              <Plus size={16} />
            </button>

            {/* Unified 3-Column Portal Model & Reasoning Picker */}
            {!hideModelPicker && (
              <>
            <button
              ref={modelTriggerRef}
              type="button"
              className={`zf-composer-model-trigger ${modelOpen ? "is-active" : ""}`.trim()}
              title={`切换运行时、模型与思考等级 (${runtimeTooltip})`}
              aria-label="切换运行时与模型"
              aria-expanded={modelOpen}
              onClick={() => {
                if (modelOpen) {
                  closeModelPicker();
                } else {
                  openModelPicker();
                }
              }}
            >
              <RuntimeBrandIcon runtimeId={selectedRuntimeId} size={14} />
              {showTriggerModelIcon && (
                <ModelBrandIcon
                  modelId={selectedModelId}
                  modelName={activeModelObj?.display_name}
                  size={13}
                />
              )}
              <span className="zf-composer-model-label">{modelButtonLabel}</span>
              {activeEffortDisplay && (
                <span className="zf-composer-model-effort">{activeEffortDisplay}</span>
              )}
              <ChevronDown size={12} className="zf-composer-model-caret" />
            </button>

            <Popover
              open={modelOpen}
              onOpenChange={(next) => {
                if (!next) closeModelPicker();
              }}
              triggerRef={modelTriggerRef}
              placement="top"
              align="start"
              sideOffset={8}
              maxWidth={560}
              maxHeight={360}
              role="dialog"
              ariaLabel="模型与思考等级选择"
              className="zf-mp3-card"
            >
              <div className="zf-mp3-body">
                    {/* Left Column: Runtime Icon Rail */}
                    <div className="zf-mp3-rail" role="tablist" aria-label="运行时筛选">
                      <button
                        type="button"
                        role="tab"
                        aria-selected={railRuntimeId === "all"}
                        className={`zf-mp3-rail-btn ${railRuntimeId === "all" ? "is-active" : ""}`.trim()}
                        title="全部已启用运行时"
                        aria-label="全部已启用运行时"
                        onClick={() => {
                          setRailRuntimeId("all");
                          setHoveredModelKey(null);
                        }}
                      >
                        <Star size={16} fill="currentColor" />
                      </button>

                      {enabledRuntimes.map((rt) => {
                        const active = railRuntimeId === rt.runtime_id;
                        return (
                          <button
                            key={rt.runtime_id}
                            type="button"
                            role="tab"
                            aria-selected={active}
                            className={`zf-mp3-rail-btn ${active ? "is-active" : ""}`.trim()}
                            title={`${rt.display_name} · ${STATUS_TEXT[rt.status]}`}
                            aria-label={`${rt.display_name} (${STATUS_TEXT[rt.status]})`}
                            onClick={() => {
                              setRailRuntimeId(rt.runtime_id);
                              setHoveredModelKey(null);
                            }}
                          >
                            <RuntimeBrandIcon runtimeId={rt.runtime_id} size={18} />
                            <span
                              className="zf-mp3-rail-status"
                              style={{ background: STATUS_DOT_COLOR[rt.status] }}
                              aria-hidden="true"
                            />
                          </button>
                        );
                      })}
                    </div>

                    {/* Middle Column: Search + Model List */}
                    <div className="zf-mp3-models">
                      <div className="zf-mp3-search-row">
                        <Search size={14} className="zf-mp3-search-icon" />
                        <input
                          ref={modelSearchRef}
                          type="text"
                          className="zf-mp3-search-input"
                          placeholder={t("composer.searchModels")}
                          value={modelSearch}
                          onChange={(e) => setModelSearch(e.target.value)}
                        />
                        {modelSearch && (
                          <button
                            type="button"
                            className="zf-mp3-search-clear"
                            aria-label="清空搜索"
                            onClick={() => setModelSearch("")}
                          >
                            <X size={12} />
                          </button>
                        )}
                      </div>

                      <div className="zf-mp3-model-list" role="listbox" aria-label="模型列表">
                        {enabledRuntimes.length === 0 ? (
                          <div className="zf-mp3-empty">
                            暂无已启用的运行时，请在设置中扫描或启用
                          </div>
                        ) : visibleModelEntries.length === 0 ? (
                          <div className="zf-mp3-empty">
                            {modelSearch.trim()
                              ? `未找到匹配「${modelSearch.trim()}」的模型`
                              : "当前运行时未发现可用模型，请在设置中扫描"}
                          </div>
                        ) : (
                          visibleModelEntries.map((entry, idx) => {
                            const isSelected =
                              entry.runtime.runtime_id === selectedRuntimeId &&
                              entry.model.id === selectedModelId;
                            const isInspected = inspectedEntry?.key === entry.key;
                            return (
                              <button
                                key={entry.key}
                                type="button"
                                role="option"
                                aria-selected={isSelected}
                                className={`zf-mp3-model-row ${isSelected ? "is-selected" : ""} ${
                                  isInspected ? "is-inspected" : ""
                                }`.trim()}
                                onMouseEnter={() => setHoveredModelKey(entry.key)}
                                onFocus={() => setHoveredModelKey(entry.key)}
                                onClick={() => {
                                  const nextEffort = isSelected
                                    ? selectedEffort
                                    : entry.model.default_reasoning_effort ??
                                      entry.runtime.default_reasoning_effort ??
                                      "";
                                  onSelectModel?.(
                                    entry.runtime.runtime_id,
                                    entry.model.id,
                                    nextEffort
                                  );
                                  // 选择模型后浮层保持打开，便于继续调整思考等级或对比其他模型，由用户主动关闭
                                }}
                              >
                                <span className="zf-mp3-model-left">
                                  {resolveModelBrand(entry.model.id, entry.model.display_name) && (
                                    <span className="zf-mp3-model-icon">
                                      <ModelBrandIcon
                                        modelId={entry.model.id}
                                        modelName={entry.model.display_name}
                                        size={15}
                                      />
                                    </span>
                                  )}
                                  <span
                                    className="zf-mp3-model-name"
                                    title={`${entry.model.display_name} (${entry.model.id})`}
                                  >
                                    {entry.model.display_name}
                                  </span>
                                  {isSelected && (
                                    <Check size={13} className="zf-mp3-model-check" />
                                  )}
                                </span>
                                {railRuntimeId === "all" && (
                                  <span
                                    className="zf-mp3-model-rt-badge"
                                    title={entry.runtime.display_name}
                                  >
                                    <RuntimeBrandIcon
                                      runtimeId={entry.runtime.runtime_id}
                                      size={12}
                                    />
                                  </span>
                                )}
                                {idx < 9 && (
                                  <kbd className="zf-mp3-kbd">{formatModCombo(String(idx + 1))}</kbd>
                                )}
                              </button>
                            );
                          })
                        )}
                      </div>
                    </div>

                    {/* Right Column: Reasoning / Thinking Effort List */}
                    <div className="zf-mp3-reasoning">
                      <div className="zf-mp3-reasoning-head">
                        <span className="zf-mp3-reasoning-label">{t("composer.reasoning")}</span>
                        {inspectedEntry && (
                          <span
                            className="zf-mp3-reasoning-model"
                            title={inspectedEntry.model.display_name}
                          >
                            {inspectedEntry.model.display_name}
                          </span>
                        )}
                      </div>

                      <div className="zf-mp3-reasoning-list" role="listbox" aria-label="思考等级列表">
                        {!inspectedEntry ? (
                          <div className="zf-mp3-empty">请选择模型</div>
                        ) : inspectedEfforts.length === 0 ? (
                          <div className="zf-mp3-empty">当前模型不支持调节思考等级</div>
                        ) : (
                          <>
                            <button
                              type="button"
                              role="option"
                              aria-selected={isInspectedSelected && !selectedEffort}
                              className={`zf-mp3-effort-row ${
                                isInspectedSelected && !selectedEffort ? "is-selected" : ""
                              }`.trim()}
                              onClick={() => handlePickReasoning("")}
                            >
                              <span>{t("effort.default")}</span>
                              {isInspectedSelected && !selectedEffort && (
                                <Check size={14} className="zf-mp3-effort-check" />
                              )}
                            </button>

                            {inspectedEfforts.map((eff) => {
                              const effSelected =
                                isInspectedSelected && selectedEffort === eff;
                              return (
                                <button
                                  key={eff}
                                  type="button"
                                  role="option"
                                  aria-selected={effSelected}
                                  className={`zf-mp3-effort-row ${
                                    effSelected ? "is-selected" : ""
                                  }`.trim()}
                                  onClick={() => handlePickReasoning(eff)}
                                >
                                  <span>{formatReasoningEffortLabel(eff)}</span>
                                  {effSelected && (
                                    <Check size={14} className="zf-mp3-effort-check" />
                                  )}
                                </button>
                              );
                            })}
                          </>
                        )}
                      </div>
                    </div>
                  </div>

                  {/* Bottom Footer Bar */}
                  <div className="zf-mp3-footer">
                    <span className="zf-mp3-footer-status">
                      {railRuntime ? (
                        <>
                          <span
                            className="zf-dot"
                            style={{ background: STATUS_DOT_COLOR[railRuntime.status] }}
                          />
                          <span>
                            {railRuntime.display_name} · {STATUS_TEXT[railRuntime.status]}
                          </span>
                        </>
                      ) : (
                        <span>
                          已就绪 {readyRuntimeCount}/{enabledRuntimes.length} 运行时
                        </span>
                      )}
                    </span>

                    {onOpenRuntimeSettings && (
                      <button
                        type="button"
                        className="zf-mp3-footer-btn"
                        onClick={() => {
                          closeModelPicker();
                          onOpenRuntimeSettings();
                        }}
                      >
                        <Settings2 size={13} />
                        <span>{t("composer.manageRuntimes")}</span>
                        <ChevronRight size={13} />
                      </button>
                    )}
                  </div>
            </Popover>
              </>
            )}

            {flowId && (
              <PermissionModePicker
                permissionModes={activePermissionModes}
                selectedModeId={effectivePermissionMode}
                defaultModeId={activeDefaultPermissionMode}
                supportsOrthogonalPlan={activeSupportsOrthogonalPlan}
                interactionMode={effectiveInteractionMode}
                disabled={disabled || updatingRuntimeOpt}
                onSelectMode={(modeId) => void applyRuntimeOptions({ permission_mode: modeId })}
                onTogglePlanMode={(next) => void applyRuntimeOptions({ interaction_mode: next })}
              />
            )}

            {showTargetHostPicker && onSelectTargetHost && (
              <>
                <button
                  ref={hostPickerTriggerRef}
                  type="button"
                  className={`zf-composer-handoff-trigger ${hostPickerOpen ? "is-active" : ""} ${
                    (selectedTargetHostId || "local") !== "local" ? "is-custom" : ""
                  }`.trim()}
                  title={`本轮执行目标主机：${activeTargetHostObj?.name ?? selectedTargetHostId ?? "本机"}（也可在输入框键入 @ 选择）`}
                  aria-label="选择本轮执行目标主机"
                  aria-expanded={hostPickerOpen}
                  onClick={() => setHostPickerOpen((prev) => !prev)}
                >
                  {(activeTargetHostObj?.kind ?? "local") === "local" ? (
                    <Laptop size={13} strokeWidth={1.5} aria-hidden="true" />
                  ) : activeTargetHostObj?.kind === "paired" ? (
                    <ShieldCheck size={13} strokeWidth={1.5} aria-hidden="true" />
                  ) : (
                    <Server size={13} strokeWidth={1.5} aria-hidden="true" />
                  )}
                  <span>{activeTargetHostObj?.name ?? (selectedTargetHostId === "local" || !selectedTargetHostId ? "本机" : selectedTargetHostId)}</span>
                  <ChevronDown size={11} strokeWidth={1.5} aria-hidden="true" />
                </button>
                <Popover
                  open={hostPickerOpen}
                  onOpenChange={setHostPickerOpen}
                  triggerRef={hostPickerTriggerRef}
                  placement="top"
                  align="start"
                  sideOffset={8}
                  maxWidth={260}
                  role="menu"
                  ariaLabel="选择执行目标主机"
                  className="zf-composer-handoff-menu"
                >
                  <div className="zf-composer-handoff-list">
                    {hostMentions.map((host) => {
                      const active = (selectedTargetHostId || "local") === host.id;
                      const isAvailable = host.online || host.id === "local";
                      return (
                        <button
                          key={host.id}
                          type="button"
                          role="menuitemradio"
                          aria-checked={active}
                          disabled={!isAvailable}
                          className={`zf-composer-handoff-option ${active ? "is-active" : ""}`.trim()}
                          onClick={() => {
                            onSelectTargetHost(host.id);
                            setHostPickerOpen(false);
                          }}
                        >
                          <div className="zf-composer-handoff-option-head">
                            <span className="zf-composer-handoff-option-label">{host.name}</span>
                            {active && <Check size={13} strokeWidth={1.5} aria-hidden="true" />}
                          </div>
                          <span className="zf-composer-handoff-option-desc">
                            {host.id === "local"
                              ? "在本机执行"
                              : isAvailable
                                ? `${host.id} · 在线`
                                : `${host.id} · 离线`}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                </Popover>
              </>
            )}

            {showHandoffPicker && onSelectHandoffMode && (
              <>
                <button
                  ref={handoffTriggerRef}
                  type="button"
                  className={`zf-composer-handoff-trigger ${handoffOpen ? "is-active" : ""} ${
                    handoffMode !== "auto" ? "is-custom" : ""
                  }`.trim()}
                  title="选择本次跨运行时切换的上下文交接方式"
                  aria-label="选择跨运行时交接方式"
                  aria-expanded={handoffOpen}
                  onClick={() => setHandoffOpen((prev) => !prev)}
                >
                  <ArrowLeftRight size={13} strokeWidth={1.5} aria-hidden="true" />
                  <span>
                    {HANDOFF_MODE_OPTIONS.find((o) => o.value === handoffMode)?.shortLabel ??
                      "自动交接"}
                  </span>
                </button>
                <Popover
                  open={handoffOpen}
                  onOpenChange={setHandoffOpen}
                  triggerRef={handoffTriggerRef}
                  placement="top"
                  align="start"
                  sideOffset={8}
                  maxWidth={292}
                  role="menu"
                  ariaLabel="跨运行时交接方式"
                  className="zf-composer-handoff-menu"
                >
                  <div className="zf-composer-handoff-list">
                    {HANDOFF_MODE_OPTIONS.map((opt) => {
                      const active = opt.value === handoffMode;
                      return (
                        <button
                          key={opt.value}
                          type="button"
                          role="menuitemradio"
                          aria-checked={active}
                          className={`zf-composer-handoff-option ${active ? "is-active" : ""}`.trim()}
                          onClick={() => {
                            onSelectHandoffMode(opt.value);
                            setHandoffOpen(false);
                          }}
                        >
                          <div className="zf-composer-handoff-option-head">
                            <span className="zf-composer-handoff-option-label">{opt.label}</span>
                            {active && <Check size={13} strokeWidth={1.5} aria-hidden="true" />}
                          </div>
                          <span className="zf-composer-handoff-option-desc">
                            {opt.description}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                </Popover>
              </>
            )}
          </div>

          <div className="zf-composer-submit-group">
            {isBusy && hasDraft && (
              <>
                <button
                  type="button"
                  className="zf-tl-ghost-text"
                  title="加入待发送队列 (Enter)"
                  onClick={handleQueueCurrent}
                >
                  排队
                </button>
                {onSteerMessage && (
                  <button
                    type="button"
                    className="zf-tl-ghost-text is-accent"
                    title={`立即插入当前轮次 (${formatShortcut("composerSteer")})`}
                    onClick={() => void handleSteerCurrent()}
                  >
                    插入
                  </button>
                )}
              </>
            )}

            {isBusy && onInterrupt ? (
              forceStopReady ? (
                <button
                  type="button"
                  className="zf-tl-stop-force"
                  disabled={forceStopPending}
                  aria-label={t("permission.forceStop")}
                  onClick={handleStopClick}
                >
                  <Square size={10} fill="currentColor" aria-hidden="true" />
                  <span>{t("permission.forceStop")}</span>
                </button>
              ) : (
                <button
                  type="button"
                  className={`zf-tl-stop-circle ${stoppingSince !== null ? "is-stopping" : ""}`.trim()}
                  title={
                    stoppingSince !== null
                      ? t("permission.stoppingHint")
                      : t("permission.gracefulStop")
                  }
                  aria-label={t("permission.gracefulStop")}
                  onClick={handleStopClick}
                >
                  <Square size={10} fill="currentColor" aria-hidden="true" />
                </button>
              )
            ) : (
              <button
                type="button"
                className="zf-tl-send-circle"
                aria-label="发送"
                disabled={sending || disabled || !hasDraft}
                onClick={() => void handleSubmit()}
              >
                <ArrowRight size={15} />
              </button>
            )}
          </div>
        </div>
      </Card>

      <ChatAttachmentPreviewModal
        attachment={previewAtt}
        onClose={() => setPreviewAtt(null)}
      />
    </div>
  );
}

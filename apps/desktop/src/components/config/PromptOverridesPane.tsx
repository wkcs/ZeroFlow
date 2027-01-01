import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Bot, Eye, FileCode2, RefreshCw, RotateCcw, Save, Search, Workflow } from "lucide-react";
import { api } from "../../api";
import { useI18n, type MessageKey } from "../../i18n";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  useHostStore,
} from "../../stores/hostStore";
import {
  HostScopeBar,
  RemoteHostOfflineState,
} from "../remote/HostScopeBar";
import {
  Badge,
  Button,
  EmptyState,
  Input,
  ListItem,
  NoticeBanner,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  SegmentedControl,
  Textarea,
  toast,
} from "../ui";
import { ResizableConfigSplit } from "./ResizableConfigSplit";
import type { HostId, PromptTemplateItem } from "../../types";

/** 全部内置系统提示词模板 key 与 i18n 词条键映射。 */
const PROMPT_NAME_KEYS: Record<string, MessageKey> = {
  NodeContract: "prompts.name.NodeContract",
  OrchestratorContract: "prompts.name.OrchestratorContract",
  SkillsNav: "prompts.name.SkillsNav",
  TaskTurn: "prompts.name.TaskTurn",
  OrchestratorWake: "prompts.name.OrchestratorWake",
  NodeEvent: "prompts.name.NodeEvent",
  FinishNudge: "prompts.name.FinishNudge",
  SessionResume: "prompts.name.SessionResume",
  PreCompact: "prompts.name.PreCompact",
  CrossRuntimeHandoff: "prompts.name.CrossRuntimeHandoff",
  HookAdvisories: "prompts.name.HookAdvisories",
  BotSystemPrompt: "prompts.name.BotSystemPrompt",
  BotRoomContext: "prompts.name.BotRoomContext",
  BotHeartbeat: "prompts.name.BotHeartbeat",
  BotEventTrigger: "prompts.name.BotEventTrigger",
};

const SOURCE_VARIANTS: Record<string, "neutral" | "info" | "dynamic"> = {
  builtin: "neutral",
  user_override: "info",
  evolution_overlay: "dynamic",
};

const SOURCE_LABEL_KEYS: Record<string, MessageKey> = {
  builtin: "prompts.sourceBuiltin",
  user_override: "prompts.sourceUserOverride",
  evolution_overlay: "prompts.sourceEvolutionOverlay",
};

type PromptCategoryTab = "workflow" | "bot";

export interface PromptOverridesPaneProps {
  /** 可选：外部受控作用域主机 ID。 */
  hostId?: HostId;
  /** 可选：作用域主机切换回调。 */
  onHostChange?: (hostId: HostId) => void;
}

export function PromptOverridesPane({
  hostId: controlledHostId,
  onHostChange,
}: PromptOverridesPaneProps = {}) {
  const { t } = useI18n();
  const { statuses } = useHostStore();
  const [innerHostId, setInnerHostId] = useState<HostId>(LOCAL_HOST_ID);
  const activeHostId = controlledHostId ?? innerHostId;
  const isLocalScope = activeHostId === LOCAL_HOST_ID;
  const activeHostStatus = !isLocalScope
    ? statuses[activeHostId] ?? makeDisconnectedHostStatus(activeHostId)
    : null;
  const isTargetOffline = Boolean(!isLocalScope && activeHostStatus?.phase !== "connected");
  const hostScopeGenRef = useRef(0);
  const loadReqSeqRef = useRef(0);
  const activeHostIdRef = useRef<HostId>(activeHostId);
  activeHostIdRef.current = activeHostId;

  const [items, setItems] = useState<PromptTemplateItem[]>([]);
  const [activeTab, setActiveTab] = useState<PromptCategoryTab>("workflow");
  const [query, setQuery] = useState("");
  const [selectedRel, setSelectedRel] = useState<string>("");
  const selectedRelRef = useRef(selectedRel);
  selectedRelRef.current = selectedRel;
  const [draft, setDraft] = useState<string>("");
  const [showBuiltin, setShowBuiltin] = useState(false);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [validationError, setValidationError] = useState<string | null>(null);

  const handleSelectHost = useCallback(
    (nextHostId: HostId) => {
      if (controlledHostId === undefined) {
        setInnerHostId(nextHostId);
      }
      onHostChange?.(nextHostId);
      setShowBuiltin(false);
      setValidationError(null);
    },
    [controlledHostId, onHostChange]
  );

  // 根据当前界面语言解析模板友好显示名称，未知模板回退原始 key
  const resolveTemplateTitle = useCallback(
    (key: string): string => {
      const msgKey = PROMPT_NAME_KEYS[key];
      return msgKey ? t(msgKey) : key;
    },
    [t]
  );

  const resolveSourceMeta = useCallback(
    (source: string): { label: string; variant: "neutral" | "info" | "dynamic" } => ({
      label: t(SOURCE_LABEL_KEYS[source] ?? "prompts.sourceBuiltin"),
      variant: SOURCE_VARIANTS[source] ?? "neutral",
    }),
    [t]
  );

  const loadTemplates = useCallback(async () => {
    const targetHostId = activeHostId;
    const scopeGen = hostScopeGenRef.current;
    const loadSeq = ++loadReqSeqRef.current;
    if (isTargetOffline) {
      setItems([]);
      setSelectedRel("");
      setDraft("");
      setValidationError(null);
      setLoading(false);
      return;
    }
    setLoading(true);
    try {
      const list = await api.forHost(targetHostId).listPromptTemplates();
      if (
        activeHostIdRef.current !== targetHostId ||
        hostScopeGenRef.current !== scopeGen ||
        loadReqSeqRef.current !== loadSeq
      ) {
        return;
      }
      setItems(list);
      // 将关联状态更新移出 setSelectedRel updater，保证 updater 纯净无副作用
      const prevRel = selectedRelRef.current;
      const picked = list.find((item) => item.rel_path === prevRel) ?? list[0] ?? null;
      if (picked) {
        setSelectedRel(picked.rel_path);
        setDraft(picked.active_content);
        setValidationError(null);
      } else {
        setSelectedRel("");
        setDraft("");
      }
    } catch (e) {
      if (
        activeHostIdRef.current !== targetHostId ||
        hostScopeGenRef.current !== scopeGen ||
        loadReqSeqRef.current !== loadSeq
      ) {
        return;
      }
      toast.err(t("prompts.loadFailed", { error: String(e) }));
    } finally {
      if (
        activeHostIdRef.current === targetHostId &&
        hostScopeGenRef.current === scopeGen &&
        loadReqSeqRef.current === loadSeq
      ) {
        setLoading(false);
      }
    }
  }, [activeHostId, isTargetOffline, t]);

  useEffect(() => {
    // 仅在作用域主机或在线状态变化时递增代际并复位编辑态，避免手动刷新吞掉保存/重置复位
    hostScopeGenRef.current += 1;
    setItems([]);
    setSelectedRel("");
    setDraft("");
    setValidationError(null);
    setSaving(false);
    setResetting(false);
    void loadTemplates();
  }, [loadTemplates]);

  const workflowItems = useMemo(
    () => items.filter((item) => !item.rel_path.startsWith("bot/")),
    [items]
  );

  const botItems = useMemo(
    () => items.filter((item) => item.rel_path.startsWith("bot/")),
    [items]
  );

  const visibleItems = useMemo(() => {
    const bucket = activeTab === "bot" ? botItems : workflowItems;
    const q = query.trim().toLowerCase();
    if (!q) return bucket;
    return bucket.filter(
      (item) =>
        resolveTemplateTitle(item.key).toLowerCase().includes(q) ||
        item.key.toLowerCase().includes(q) ||
        item.rel_path.toLowerCase().includes(q)
    );
  }, [activeTab, botItems, workflowItems, query, resolveTemplateTitle]);

  const selected = useMemo(
    () => items.find((item) => item.rel_path === selectedRel) ?? null,
    [items, selectedRel]
  );

  const isDirty = selected ? draft !== selected.active_content : false;

  const handleSelect = useCallback((item: PromptTemplateItem) => {
    setSelectedRel(item.rel_path);
    setDraft(item.active_content);
    setShowBuiltin(false);
    setValidationError(null);
  }, []);

  const handleTabChange = useCallback(
    (nextTab: PromptCategoryTab) => {
      setActiveTab(nextTab);
      const nextBucket = nextTab === "bot" ? botItems : workflowItems;
      if (!nextBucket.some((item) => item.rel_path === selectedRel)) {
        const first = nextBucket[0];
        if (first) {
          setSelectedRel(first.rel_path);
          setDraft(first.active_content);
        } else {
          setSelectedRel("");
          setDraft("");
        }
        setShowBuiltin(false);
        setValidationError(null);
      }
    },
    [botItems, workflowItems, selectedRel]
  );

  const handleSave = useCallback(async () => {
    if (!selected || isTargetOffline) return;
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    const isStale = () =>
      activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen;
    setSaving(true);
    setValidationError(null);
    try {
      const updated = await api
        .forHost(targetHostId)
        .savePromptTemplateOverride(selected.rel_path, draft);
      if (isStale()) return;
      setItems((prev) => prev.map((item) => (item.rel_path === updated.rel_path ? updated : item)));
      setDraft(updated.active_content);
      toast.ok(t("prompts.savedToast", { name: resolveTemplateTitle(updated.key) }));
    } catch (e) {
      if (isStale()) return;
      const msg = String(e);
      setValidationError(msg);
      toast.err(t("prompts.saveFailed", { error: msg }));
    } finally {
      if (!isStale()) {
        setSaving(false);
      }
    }
  }, [isTargetOffline, selected, draft, resolveTemplateTitle, t]);

  const handleReset = useCallback(async () => {
    if (!selected || isTargetOffline) return;
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    const isStale = () =>
      activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen;
    setResetting(true);
    setValidationError(null);
    try {
      const updated = await api
        .forHost(targetHostId)
        .resetPromptTemplateOverride(selected.rel_path);
      if (isStale()) return;
      setItems((prev) => prev.map((item) => (item.rel_path === updated.rel_path ? updated : item)));
      setDraft(updated.active_content);
      toast.ok(t("prompts.resetToast", { name: resolveTemplateTitle(updated.key) }));
    } catch (e) {
      if (isStale()) return;
      toast.err(t("prompts.resetFailed", { error: String(e) }));
    } finally {
      if (!isStale()) {
        setResetting(false);
      }
    }
  }, [isTargetOffline, selected, resolveTemplateTitle, t]);

  const selectedTitle = selected ? resolveTemplateTitle(selected.key) : "";
  const selectedSourceMeta = selected ? resolveSourceMeta(selected.source) : null;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <HostScopeBar
        selectedHostId={activeHostId}
        onSelectHost={handleSelectHost}
        copyConfigKind="prompts"
        onCopied={() => void loadTemplates()}
      />

      {isTargetOffline ? (
        <Panel>
          <PanelBody>
            <RemoteHostOfflineState hostId={activeHostId} resourceLabel="系统提示词覆写" />
          </PanelBody>
        </Panel>
      ) : (
      <ResizableConfigSplit storageKey="zf_prompt_overrides_split" ariaLabel={t("prompts.splitAria")}>
      <Panel style={{ height: "100%", display: "flex", flexDirection: "column" }}>
        <PanelHeader
          title={t("prompts.paneTitle")}
          icon={<FileCode2 size={14} strokeWidth={1.5} />}
          actions={
            <Button
              variant="ghost"
              size="icon"
              title={t("prompts.refresh")}
              aria-label={t("prompts.refresh")}
              disabled={loading}
              onClick={() => void loadTemplates()}
            >
              <RefreshCw size={13} strokeWidth={1.5} />
            </Button>
          }
        />
        <PanelBody style={{ gap: 8, flex: 1, minHeight: 0, overflowY: "auto", overscrollBehavior: "contain" }}>
          <SegmentedControl<PromptCategoryTab>
            size="sm"
            value={activeTab}
            onChange={handleTabChange}
            options={[
              {
                value: "workflow",
                label: t("prompts.tabWorkflow"),
                icon: <Workflow size={13} strokeWidth={1.5} />,
                count: workflowItems.length,
              },
              {
                value: "bot",
                label: t("prompts.tabBot"),
                icon: <Bot size={13} strokeWidth={1.5} />,
                count: botItems.length,
              },
            ]}
          />
          <div style={{ position: "relative" }}>
            <Search
              size={13}
              strokeWidth={1.5}
              style={{
                position: "absolute",
                left: 10,
                top: "50%",
                transform: "translateY(-50%)",
                color: "var(--zf-text-faint)",
                pointerEvents: "none",
              }}
            />
            <Input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("prompts.searchPlaceholder")}
              style={{ paddingLeft: 30 }}
            />
          </div>
          {visibleItems.length === 0 ? (
            <EmptyState
              icon={<FileCode2 size={20} strokeWidth={1.5} />}
              title={
                loading
                  ? t("prompts.loading")
                  : items.length === 0
                    ? t("prompts.emptyTitle")
                    : t("prompts.tabEmptyTitle")
              }
              description={items.length === 0 ? t("prompts.emptyDesc") : undefined}
            />
          ) : (
            visibleItems.map((item) => {
              const meta = resolveSourceMeta(item.source);
              return (
                <ListItem
                  key={item.rel_path}
                  bordered
                  selected={item.rel_path === selectedRel}
                  onClick={() => handleSelect(item)}
                  title={resolveTemplateTitle(item.key)}
                  subtitle={
                    <span style={{ fontFamily: "var(--zf-font-mono)", fontSize: "var(--zf-text-2xs)" }}>
                      {item.rel_path}
                    </span>
                  }
                  meta={
                    <span
                      className="zf-tabular"
                      style={{ fontFamily: "var(--zf-font-mono)", fontSize: "var(--zf-text-2xs)" }}
                    >
                      {item.template_version}
                    </span>
                  }
                  trailing={<Badge variant={meta.variant}>{meta.label}</Badge>}
                />
              );
            })
          )}
        </PanelBody>
      </Panel>

      <Panel style={{ height: "100%", display: "flex", flexDirection: "column" }}>
        <PanelHeader
          title={selected ? selectedTitle : t("prompts.selectPlaceholder")}
          actions={
            selected && selectedSourceMeta && (
              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <Badge variant={selectedSourceMeta.variant}>{selectedSourceMeta.label}</Badge>
                <Button variant="ghost" size="sm" onClick={() => setShowBuiltin((v) => !v)}>
                  <Eye size={13} strokeWidth={1.5} />
                  {showBuiltin ? t("prompts.backToEdit") : t("prompts.viewBuiltin")}
                </Button>
              </div>
            )
          }
        />
        <PanelBody style={{ gap: 10, flex: 1, minHeight: 0, overflowY: "auto", overscrollBehavior: "contain" }}>
          {!selected ? (
            <EmptyState
              icon={<FileCode2 size={20} strokeWidth={1.5} />}
              title={t("prompts.unselectedTitle")}
              description={t("prompts.unselectedDesc")}
            />
          ) : (
            <>
              <div
                style={{
                  fontFamily: "var(--zf-font-mono)",
                  fontSize: "var(--zf-text-2xs)",
                  color: "var(--zf-text-muted)",
                }}
              >
                {selected.rel_path}
              </div>
              {selected.has_evolution_override && (
                <NoticeBanner tone="info">{t("prompts.evolutionBanner")}</NoticeBanner>
              )}
              {validationError && (
                <NoticeBanner tone="err">
                  {t("prompts.validationError", { error: validationError })}
                </NoticeBanner>
              )}
              <Textarea
                value={showBuiltin ? selected.builtin_content : draft}
                readOnly={showBuiltin}
                onChange={(e) => setDraft(e.target.value)}
                style={{
                  flex: 1,
                  minHeight: 360,
                  fontFamily: "var(--zf-font-mono)",
                  fontSize: "var(--zf-text-xs)",
                  lineHeight: 1.6,
                }}
              />
            </>
          )}
        </PanelBody>
        {selected && (
          <PanelFooter style={{ justifyContent: "space-between" }}>
            <span
              className="zf-tabular"
              style={{
                fontSize: "var(--zf-text-2xs)",
                color: "var(--zf-text-muted)",
                fontFamily: "var(--zf-font-mono)",
              }}
            >
              {t("prompts.versionLabel", { version: selected.template_version })}
              {selected.has_user_override ? ` · ${t("prompts.userOverrideSaved")}` : ""}
            </span>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <Button
                variant="ghost"
                size="sm"
                disabled={!selected.has_user_override || resetting}
                onClick={() => void handleReset()}
              >
                <RotateCcw size={13} strokeWidth={1.5} />
                {resetting ? t("prompts.resetting") : t("prompts.resetBuiltin")}
              </Button>
              <Button
                variant="primary"
                size="sm"
                disabled={showBuiltin || !isDirty || saving}
                onClick={() => void handleSave()}
              >
                <Save size={13} strokeWidth={1.5} />
                {saving ? t("prompts.saving") : t("prompts.saveOverride")}
              </Button>
            </div>
          </PanelFooter>
        )}
      </Panel>
    </ResizableConfigSplit>
      )}
    </div>
  );
}

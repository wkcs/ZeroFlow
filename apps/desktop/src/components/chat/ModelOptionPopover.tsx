/**
 * 三栏沉静模型与动态选项浮层（Portal + `modalStack`）：
 * - 左栏：运行时列表 + 三态认证标识（`ready` / `need_login` / `unverified`）+ 悬停账号/登录提示；
 * - 中栏：按主干折叠后的模型族列表 + 右侧 `.zf-tabular` 上下文窗口（`0` 隐藏）+ 可展开日期快照子行；
 * - 右栏：10 级升序思考档位（`Default` + 原厂档位）与能力驱动动态选项（`[1m]` / 速度档 / ACP 配置项），
 *   遵守 `conflicts_with` 互斥自动解除与 `idle_only` 运行中禁切提示；无动态选项时不渲染空块。
 */

import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type RefObject,
} from "react";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Search,
  Settings2,
  Star,
  X,
} from "lucide-react";
import { useI18n } from "../../i18n";
import { formatModCombo, matchesModKey } from "../../platform";
import {
  canonicalModelMemoryKey,
  foldRuntimeModels,
  formatContextWindowLabel,
  resolveFoldedModelSelection,
  snapReasoningEffort,
  sortEffortsByRank,
  stripSyntheticExtraOptions,
  SYNTHETIC_CONTEXT_OPTION_ID,
  SYNTHETIC_SPEED_OPTION_ID,
  type FoldedModelGroup,
} from "../../utils/modelCatalogFold";
import {
  applyOptionSelectionWithConflicts,
  mergeModelDisplayOptions,
  mergePreservedExtraOptions,
  recordToOptionValues,
  resolveBooleanOptionValues,
  resolveRuntimeAuthView,
  type RuntimeAuthView,
} from "../../utils/runtimeAuthView";
import {
  formatReasoningEffortLabel,
  resolveModelBrand,
} from "../../utils/runtimeDisplay";
import type {
  ModelDescriptor,
  ModelOptionPreferenceRecord,
  OptionDescriptor,
  RuntimeView,
  UpdateFlowRuntimeOptionsInput,
} from "../../types";
import { ModelBrandIcon, Popover, RuntimeBrandIcon, Select, Switch } from "../ui";
import { isTopModal, registerModal } from "../ui/modalStack";

interface FoldedModelEntry {
  key: string;
  runtime: RuntimeView;
  group: FoldedModelGroup;
}

export interface ModelOptionPopoverProps {
  open: boolean;
  onClose: () => void;
  triggerRef: RefObject<HTMLElement | null>;
  enabledRuntimes: RuntimeView[];
  selectedRuntimeId: string;
  selectedModelId: string;
  selectedEffort: string;
  sessionExtraOptions: Record<string, string>;
  sessionDynamicOptions: OptionDescriptor[];
  sessionDynamicOptionsRuntimeId?: string | null;
  modelOptionPreferences?: ModelOptionPreferenceRecord[];
  isBusy?: boolean;
  onSelectModel?: (runtimeId: string, modelId: string, defaultEffort?: string) => void;
  onSelectEffort?: (effort: string) => void;
  onCommitRuntimeOptions?: (
    patch: Partial<UpdateFlowRuntimeOptionsInput>
  ) => Promise<void> | void;
  onOpenRuntimeSettings?: () => void;
}

function groupContainsModelId(group: FoldedModelGroup, modelId: string): boolean {
  if (!modelId) return false;
  return (
    group.variants.some((v) => v.modelId === modelId) ||
    group.snapshots.some((s) => s.id === modelId)
  );
}

/** 构造某模型组当前的合成 + 原生选项值映射（优先使用传入记忆/会话值，其次采用变体或描述符默认）。 */
function deriveInitialGroupOptionValues(
  group: FoldedModelGroup,
  currentModelId: string,
  options: readonly OptionDescriptor[],
  sourceExtra: Record<string, string>
): Record<string, string> {
  const values: Record<string, string> = {};
  const matchedVariant =
    group.variants.find((v) => v.modelId === currentModelId) ??
    group.variants.find((v) => v.modelId === group.primaryModelId) ??
    group.variants[0];

  for (const opt of options) {
    if (opt.id === SYNTHETIC_CONTEXT_OPTION_ID) {
      values[opt.id] = matchedVariant?.contextTier ?? "default";
      continue;
    }
    if (opt.id === SYNTHETIC_SPEED_OPTION_ID) {
      values[opt.id] = matchedVariant?.speed ? "true" : "false";
      continue;
    }
    const saved = sourceExtra[opt.id];
    if (saved !== undefined) {
      values[opt.id] = saved;
    } else if (opt.current_value !== undefined && opt.current_value !== null) {
      values[opt.id] = opt.current_value;
    } else if (opt.choices[0]) {
      values[opt.id] = opt.choices[0].value;
    }
  }
  return values;
}

/** 查找某个快照模型对应的单模型描述符包装（便于复用右栏渲染）。 */
function wrapSnapshotAsGroup(snap: ModelDescriptor): FoldedModelGroup {
  return {
    baseId: snap.id,
    displayName: snap.display_name,
    primaryModelId: snap.id,
    isDefault: snap.is_default,
    contextWindow: snap.context_window,
    description: snap.description ?? null,
    defaultReasoningEffort: snap.default_reasoning_effort ?? null,
    supportedReasoningEfforts: sortEffortsByRank(snap.supported_reasoning_efforts ?? []),
    options: (snap.options ?? []).map((opt) => ({
      ...opt,
      choices: opt.choices.map((c) => ({ ...c })),
    })),
    variants: [
      {
        modelId: snap.id,
        contextTier: null,
        effort: null,
        speed: null,
        contextWindow: snap.context_window,
      },
    ],
    snapshots: [],
  };
}

export function ModelOptionPopover({
  open,
  onClose,
  triggerRef,
  enabledRuntimes,
  selectedRuntimeId,
  selectedModelId,
  selectedEffort,
  sessionExtraOptions,
  sessionDynamicOptions,
  sessionDynamicOptionsRuntimeId = null,
  modelOptionPreferences = [],
  isBusy = false,
  onSelectModel,
  onSelectEffort,
  onCommitRuntimeOptions,
  onOpenRuntimeSettings,
}: ModelOptionPopoverProps) {
  const { t } = useI18n();
  const [railRuntimeId, setRailRuntimeId] = useState<string>("all");
  const [modelSearch, setModelSearch] = useState("");
  const [hoveredEntryKey, setHoveredEntryKey] = useState<string | null>(null);
  const [expandedSnapshots, setExpandedSnapshots] = useState<Record<string, boolean>>({});
  const [conflictNote, setConflictNote] = useState<string | null>(null);

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const prevOpenRef = useRef(false);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  // 稳定身份标识，配合全局 modalStack 确保 Nested Select / Popover 按 LIFO 响应 Esc
  const modalIdRef = useRef<symbol | null>(null);
  if (modalIdRef.current === null) {
    modalIdRef.current = Symbol("zf-model-option-popover");
  }

  const authLabels = useMemo(
    () => ({
      ready: t("runtime.authReady"),
      needLogin: t("runtime.authNeedLogin"),
      offline: t("runtime.authOffline"),
      disabled: t("runtime.authDisabled"),
      authUnknown: t("runtime.authUnknown"),
    }),
    [t]
  );

  // 仅在浮层由关变开瞬间初始化左栏过滤与搜索焦点，避免浮层内跨运行时点选时重置搜索与筛选项
  useEffect(() => {
    const justOpened = open && !prevOpenRef.current;
    prevOpenRef.current = open;
    if (!justOpened) return;
    const hasSelectedRt = enabledRuntimes.some((r) => r.runtime_id === selectedRuntimeId);
    setRailRuntimeId(hasSelectedRt ? selectedRuntimeId : "all");
    setModelSearch("");
    setHoveredEntryKey(null);
    setConflictNote(null);
    const frame = window.requestAnimationFrame(() => {
      searchInputRef.current?.focus();
    });
    return () => window.cancelAnimationFrame(frame);
  }, [open, enabledRuntimes, selectedRuntimeId]);

  // 接入全局 modalStack：嵌套 <Select> 的捕获 Esc 优先消费，未消费时按栈顶关闭本浮层
  useEffect(() => {
    if (!open) return;
    const modalId = modalIdRef.current!;
    const unregister = registerModal(modalId);
    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape" && isTopModal(modalId)) {
        e.preventDefault();
        e.stopPropagation();
        onCloseRef.current();
        triggerRef.current?.focus();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      unregister();
    };
  }, [open, triggerRef]);

  const prefByKey = useMemo(() => {
    const map = new Map<string, ModelOptionPreferenceRecord>();
    for (const pref of modelOptionPreferences) {
      map.set(`${pref.runtime_id}::${pref.canonical_model_id}`, pref);
    }
    return map;
  }, [modelOptionPreferences]);

  const allEntries = useMemo<FoldedModelEntry[]>(() => {
    const out: FoldedModelEntry[] = [];
    for (const rt of enabledRuntimes) {
      const folded = foldRuntimeModels(rt.scan?.models ?? []);
      for (const group of folded) {
        out.push({
          key: `${rt.runtime_id}/${group.baseId}`,
          runtime: rt,
          group,
        });
      }
    }
    return out;
  }, [enabledRuntimes]);

  const visibleEntries = useMemo<FoldedModelEntry[]>(() => {
    const q = modelSearch.trim().toLowerCase();
    return allEntries.filter((entry) => {
      if (railRuntimeId !== "all" && entry.runtime.runtime_id !== railRuntimeId) {
        return false;
      }
      if (!q) return true;
      return (
        entry.group.displayName.toLowerCase().includes(q) ||
        entry.group.baseId.toLowerCase().includes(q) ||
        entry.group.primaryModelId.toLowerCase().includes(q) ||
        entry.group.variants.some((v) => v.modelId.toLowerCase().includes(q)) ||
        entry.group.snapshots.some(
          (s) => s.id.toLowerCase().includes(q) || s.display_name.toLowerCase().includes(q)
        ) ||
        entry.runtime.display_name.toLowerCase().includes(q) ||
        entry.runtime.runtime_id.toLowerCase().includes(q)
      );
    });
  }, [allEntries, railRuntimeId, modelSearch]);

  const inspectedEntry = useMemo<FoldedModelEntry | null>(() => {
    if (hoveredEntryKey) {
      const hit = visibleEntries.find((e) => e.key === hoveredEntryKey);
      if (hit) return hit;
    }
    const selectedHit = visibleEntries.find(
      (e) =>
        e.runtime.runtime_id === selectedRuntimeId &&
        groupContainsModelId(e.group, selectedModelId)
    );
    if (selectedHit) return selectedHit;
    if (visibleEntries.length > 0) return visibleEntries[0];
    return (
      allEntries.find(
        (e) =>
          e.runtime.runtime_id === selectedRuntimeId &&
          groupContainsModelId(e.group, selectedModelId)
      ) ?? null
    );
  }, [hoveredEntryKey, visibleEntries, allEntries, selectedRuntimeId, selectedModelId]);

  const inspectedSnapshotMatch = useMemo(() => {
    if (!inspectedEntry || inspectedEntry.runtime.runtime_id !== selectedRuntimeId) return null;
    return inspectedEntry.group.snapshots.find((s) => s.id === selectedModelId) ?? null;
  }, [inspectedEntry, selectedRuntimeId, selectedModelId]);

  const isInspectedSelected = Boolean(
    inspectedEntry &&
      inspectedEntry.runtime.runtime_id === selectedRuntimeId &&
      groupContainsModelId(inspectedEntry.group, selectedModelId)
  );

  const inspectedActiveGroup = useMemo<FoldedModelGroup | null>(() => {
    if (!inspectedEntry) return null;
    return inspectedSnapshotMatch
      ? wrapSnapshotAsGroup(inspectedSnapshotMatch)
      : inspectedEntry.group;
  }, [inspectedEntry, inspectedSnapshotMatch]);

  const inspectedEfforts = useMemo(
    () => sortEffortsByRank(inspectedActiveGroup?.supportedReasoningEfforts ?? []),
    [inspectedActiveGroup]
  );

  const canUseDynamicOptions =
    !sessionDynamicOptionsRuntimeId || sessionDynamicOptionsRuntimeId === selectedRuntimeId;

  // 仅合并当前选中会话且运行时匹配的实时动态选项；避免跨模型/跨运行时串入旧选项
  const inspectedOptions = useMemo<OptionDescriptor[]>(() => {
    if (!inspectedActiveGroup) return [];
    const live = isInspectedSelected && canUseDynamicOptions ? sessionDynamicOptions : [];
    return mergeModelDisplayOptions(inspectedActiveGroup.options, live, inspectedEfforts.length > 0);
  }, [
    inspectedActiveGroup,
    isInspectedSelected,
    canUseDynamicOptions,
    sessionDynamicOptions,
    inspectedEfforts.length,
  ]);

  const inspectedOptionValues = useMemo<Record<string, string>>(() => {
    if (!inspectedEntry || !inspectedActiveGroup) return {};
    const memKey = canonicalModelMemoryKey(inspectedActiveGroup.primaryModelId);
    const savedPref = memKey
      ? prefByKey.get(`${inspectedEntry.runtime.runtime_id}::${memKey}`)
      : undefined;
    const sourceExtra = isInspectedSelected
      ? { ...(savedPref?.extra_options ?? {}), ...sessionExtraOptions }
      : { ...(savedPref?.extra_options ?? {}) };
    return deriveInitialGroupOptionValues(
      inspectedActiveGroup,
      isInspectedSelected ? selectedModelId : inspectedActiveGroup.primaryModelId,
      inspectedOptions,
      sourceExtra
    );
  }, [
    inspectedEntry,
    inspectedActiveGroup,
    inspectedOptions,
    isInspectedSelected,
    prefByKey,
    selectedModelId,
    sessionExtraOptions,
  ]);

  const inspectedDisplayedEffort = useMemo(() => {
    if (!inspectedEntry || !inspectedActiveGroup) return "";
    if (isInspectedSelected) return selectedEffort;
    const memKey = canonicalModelMemoryKey(inspectedActiveGroup.primaryModelId);
    const savedPref = memKey
      ? prefByKey.get(`${inspectedEntry.runtime.runtime_id}::${memKey}`)
      : undefined;
    if (savedPref) {
      return savedPref.reasoning_effort
        ? snapReasoningEffort(
            savedPref.reasoning_effort,
            inspectedEfforts,
            inspectedActiveGroup.defaultReasoningEffort
          ) ?? ""
        : "";
    }
    return (
      snapReasoningEffort(
        selectedEffort,
        inspectedEfforts,
        inspectedActiveGroup.defaultReasoningEffort
      ) ??
      inspectedActiveGroup.defaultReasoningEffort ??
      inspectedEntry.runtime.default_reasoning_effort ??
      ""
    );
  }, [inspectedEntry, inspectedActiveGroup, isInspectedSelected, prefByKey, selectedEffort, inspectedEfforts]);

  // 解析并提交折叠模型选择（同步本地乐观选择与后端落盘热切）
  const commitFoldedSelection = (
    rt: RuntimeView,
    group: FoldedModelGroup,
    desiredEffort: string | null,
    optionValues: Record<string, string>,
    clearEffortExplicit = false,
    preserveBaseExtra?: Record<string, string>,
    managedOptionIds?: Iterable<string>
  ) => {
    const resolved = resolveFoldedModelSelection(
      group,
      desiredEffort,
      recordToOptionValues(optionValues)
    );
    const realExtraOptions = preserveBaseExtra
      ? mergePreservedExtraOptions(preserveBaseExtra, optionValues, managedOptionIds)
      : stripSyntheticExtraOptions(recordToOptionValues(optionValues));
    const effectiveEffort = resolved.reasoningEffort ?? "";
    onSelectModel?.(rt.runtime_id, resolved.modelId, effectiveEffort);
    void onCommitRuntimeOptions?.({
      runtime_id: rt.runtime_id,
      model_id: resolved.modelId,
      reasoning_effort: clearEffortExplicit || !effectiveEffort ? null : effectiveEffort,
      clear_reasoning_effort: clearEffortExplicit || !effectiveEffort ? true : undefined,
      extra_options: realExtraOptions,
    });
  };

  // 点击模型行：优先回显该模型偏好记忆，否则按 10 级谱系最近档向下吸附
  const handleSelectModelGroup = (entry: FoldedModelEntry) => {
    setConflictNote(null);
    const { runtime, group } = entry;
    const isSameGroup =
      runtime.runtime_id === selectedRuntimeId && groupContainsModelId(group, selectedModelId);
    const memKey = canonicalModelMemoryKey(group.primaryModelId);
    const savedPref = memKey ? prefByKey.get(`${runtime.runtime_id}::${memKey}`) : undefined;

    const mergedOptions = mergeModelDisplayOptions(
      group.options,
      isSameGroup && canUseDynamicOptions ? sessionDynamicOptions : [],
      group.supportedReasoningEfforts.length > 0
    );
    const baseSourceExtra = isSameGroup
      ? { ...(savedPref?.extra_options ?? {}), ...sessionExtraOptions }
      : { ...(savedPref?.extra_options ?? {}) };
    const optionValues = deriveInitialGroupOptionValues(
      group,
      isSameGroup ? selectedModelId : group.primaryModelId,
      mergedOptions,
      baseSourceExtra
    );

    let nextEffort = "";
    let clearExplicit = false;
    if (isSameGroup) {
      nextEffort = selectedEffort;
      clearExplicit = !selectedEffort;
    } else if (savedPref) {
      if (savedPref.reasoning_effort) {
        nextEffort =
          snapReasoningEffort(
            savedPref.reasoning_effort,
            group.supportedReasoningEfforts,
            group.defaultReasoningEffort
          ) ?? "";
      } else {
        clearExplicit = true;
      }
    } else if (selectedEffort) {
      nextEffort =
        snapReasoningEffort(
          selectedEffort,
          group.supportedReasoningEfforts,
          group.defaultReasoningEffort
        ) ?? "";
    } else {
      nextEffort = group.defaultReasoningEffort ?? runtime.default_reasoning_effort ?? "";
      if (!nextEffort) clearExplicit = true;
    }

    commitFoldedSelection(
      runtime,
      group,
      nextEffort || null,
      optionValues,
      clearExplicit,
      isSameGroup ? sessionExtraOptions : undefined,
      isSameGroup ? mergedOptions.map((o) => o.id) : undefined
    );
  };

  // 选择某个日期快照版本
  const handleSelectSnapshot = (runtime: RuntimeView, snap: ModelDescriptor) => {
    setConflictNote(null);
    const snapGroup = wrapSnapshotAsGroup(snap);
    const memKey = canonicalModelMemoryKey(snap.id);
    const savedPref = memKey ? prefByKey.get(`${runtime.runtime_id}::${memKey}`) : undefined;
    const optionValues = deriveInitialGroupOptionValues(
      snapGroup,
      snap.id,
      snapGroup.options,
      savedPref?.extra_options ?? {}
    );
    const snappedEffort = savedPref?.reasoning_effort
      ? snapReasoningEffort(savedPref.reasoning_effort, snapGroup.supportedReasoningEfforts, snap.default_reasoning_effort) ?? ""
      : snap.default_reasoning_effort ?? runtime.default_reasoning_effort ?? "";
    commitFoldedSelection(runtime, snapGroup, snappedEffort || null, optionValues, !snappedEffort);
  };

  // 切换思考等级：支持 Default 显式清空、固化变体 ID 解析与既有扩展选项保留
  const handlePickReasoning = (effortValue: string) => {
    if (!inspectedEntry || !inspectedActiveGroup) return;
    setConflictNote(null);
    const clearExplicit = !effortValue;
    const memKey = canonicalModelMemoryKey(inspectedActiveGroup.primaryModelId);
    const savedPref = memKey
      ? prefByKey.get(`${inspectedEntry.runtime.runtime_id}::${memKey}`)
      : undefined;
    const preserveBase = isInspectedSelected
      ? sessionExtraOptions
      : (savedPref?.extra_options ?? {});
    const managedIds = inspectedOptions.map((o) => o.id);
    if (isInspectedSelected && inspectedActiveGroup.variants.length <= 1) {
      onSelectEffort?.(effortValue);
      void onCommitRuntimeOptions?.({
        runtime_id: inspectedEntry.runtime.runtime_id,
        model_id: selectedModelId || inspectedActiveGroup.primaryModelId,
        reasoning_effort: clearExplicit ? null : effortValue,
        clear_reasoning_effort: clearExplicit ? true : undefined,
        extra_options: mergePreservedExtraOptions(preserveBase, inspectedOptionValues, managedIds),
      });
      return;
    }
    commitFoldedSelection(
      inspectedEntry.runtime,
      inspectedActiveGroup,
      clearExplicit ? null : effortValue,
      inspectedOptionValues,
      clearExplicit,
      preserveBase,
      managedIds
    );
  };

  // 切换动态选项：执行 `conflicts_with` 互斥自动解除、保留既有非合成键并立即落盘热切
  const handleChangeOption = (opt: OptionDescriptor, nextValue: string) => {
    if (!inspectedEntry || !inspectedActiveGroup) return;
    if (opt.idle_only && isBusy) return;
    const memKey = canonicalModelMemoryKey(inspectedActiveGroup.primaryModelId);
    const savedPref = memKey
      ? prefByKey.get(`${inspectedEntry.runtime.runtime_id}::${memKey}`)
      : undefined;
    const preserveBase = isInspectedSelected
      ? sessionExtraOptions
      : (savedPref?.extra_options ?? {});
    const { values, clearedLabels } = applyOptionSelectionWithConflicts(
      inspectedOptions,
      inspectedOptionValues,
      opt.id,
      nextValue
    );
    setConflictNote(
      clearedLabels.length > 0
        ? t("runtime.optionConflictCleared", { labels: clearedLabels.join("、") })
        : null
    );
    const desiredEffort = inspectedDisplayedEffort || null;
    commitFoldedSelection(
      inspectedEntry.runtime,
      inspectedActiveGroup,
      desiredEffort,
      values,
      !desiredEffort,
      preserveBase,
      inspectedOptions.map((o) => o.id)
    );
  };

  const handleSelectModelGroupRef = useRef(handleSelectModelGroup);
  handleSelectModelGroupRef.current = handleSelectModelGroup;

  // 支持 Mod+1..9 快捷切换前 9 个折叠模型组（仅在栈顶响应）
  useEffect(() => {
    if (!open) return;
    const onModDigit = (e: globalThis.KeyboardEvent) => {
      if (!isTopModal(modalIdRef.current!)) return;
      if (!matchesModKey(e) || e.altKey || e.shiftKey) return;
      const digit = Number(e.key);
      if (digit < 1 || digit > 9) return;
      const entry = visibleEntries[digit - 1];
      if (!entry) return;
      e.preventDefault();
      handleSelectModelGroupRef.current(entry);
    };
    window.addEventListener("keydown", onModDigit);
    return () => window.removeEventListener("keydown", onModDigit);
  }, [open, visibleEntries]);

  const authViewMap = useMemo(() => {
    const map = new Map<string, RuntimeAuthView>();
    for (const rt of enabledRuntimes) {
      map.set(rt.runtime_id, resolveRuntimeAuthView(rt, authLabels));
    }
    return map;
  }, [enabledRuntimes, authLabels]);

  const readyRuntimeCount = useMemo(
    () => enabledRuntimes.filter((r) => r.status === "ready").length,
    [enabledRuntimes]
  );
  const railRuntime =
    railRuntimeId === "all"
      ? null
      : enabledRuntimes.find((r) => r.runtime_id === railRuntimeId) ?? null;
  const railAuthView = railRuntime ? authViewMap.get(railRuntime.runtime_id) ?? null : null;

  const formatOptionLabel = (opt: OptionDescriptor): string => {
    if (opt.id === SYNTHETIC_CONTEXT_OPTION_ID) return t("runtime.contextTierLabel");
    if (opt.id === SYNTHETIC_SPEED_OPTION_ID) return t("runtime.speedTierLabel");
    return opt.label;
  };

  const formatChoiceLabel = (opt: OptionDescriptor, value: string, fallback: string): string => {
    if (opt.id === SYNTHETIC_CONTEXT_OPTION_ID && value === "default") {
      return formatContextWindowLabel(inspectedEntry?.group.contextWindow ?? 0) ?? t("runtime.contextStandard");
    }
    if (opt.id === SYNTHETIC_SPEED_OPTION_ID) {
      return value === "true" ? t("runtime.speedFast") : t("runtime.speedStandard");
    }
    return fallback;
  };

  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        if (!next) onClose();
      }}
      triggerRef={triggerRef}
      placement="top"
      align="start"
      sideOffset={8}
      maxWidth={620}
      maxHeight={400}
      closeOnEsc={false}
      role="dialog"
      ariaLabel={t("modelPicker.ariaLabel")}
      className="zf-mp3-card zf-mp3-card-v2"
    >
      <div className="zf-mp3-body zf-mp3-body-v2">
        {/* 左栏：运行时图标轨 + 三态认证点 */}
        <div className="zf-mp3-rail" role="tablist" aria-label={t("modelPicker.runtimeFilter")}>
          <button
            type="button"
            role="tab"
            aria-selected={railRuntimeId === "all"}
            className={`zf-mp3-rail-btn ${railRuntimeId === "all" ? "is-active" : ""}`.trim()}
            title={t("modelPicker.allRuntimes")}
            aria-label={t("modelPicker.allRuntimes")}
            onClick={() => {
              setRailRuntimeId("all");
              setHoveredEntryKey(null);
            }}
          >
            <Star size={15} strokeWidth={1.5} fill="currentColor" />
          </button>

          {enabledRuntimes.map((rt) => {
            const active = railRuntimeId === rt.runtime_id;
            const av = authViewMap.get(rt.runtime_id) ?? resolveRuntimeAuthView(rt, authLabels);
            return (
              <button
                key={rt.runtime_id}
                type="button"
                role="tab"
                aria-selected={active}
                className={`zf-mp3-rail-btn ${active ? "is-active" : ""}`.trim()}
                title={av.tooltip}
                aria-label={`${rt.display_name} (${av.label})`}
                onClick={() => {
                  setRailRuntimeId(rt.runtime_id);
                  setHoveredEntryKey(null);
                }}
              >
                <RuntimeBrandIcon runtimeId={rt.runtime_id} size={16} />
                <span
                  className={`zf-mp3-rail-status ${av.authState === "unknown" ? "is-unknown" : ""}`.trim()}
                  style={{ background: av.dotColor }}
                  aria-hidden="true"
                />
              </button>
            );
          })}
        </div>

        {/* 中栏：搜索 + 折叠模型族 + 可展开日期快照 */}
        <div className="zf-mp3-models">
          <div className="zf-mp3-search-row">
            <Search size={14} strokeWidth={1.5} className="zf-mp3-search-icon" />
            <input
              ref={searchInputRef}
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
                aria-label={t("modelPicker.clearSearch")}
                onClick={() => setModelSearch("")}
              >
                <X size={13} strokeWidth={1.5} />
              </button>
            )}
          </div>

          <div className="zf-mp3-model-list" role="listbox" aria-label={t("modelPicker.modelList")}>
            {enabledRuntimes.length === 0 ? (
              <div className="zf-mp3-empty">{t("modelPicker.noRuntimes")}</div>
            ) : visibleEntries.length === 0 ? (
              <div className="zf-mp3-empty">
                {modelSearch.trim()
                  ? t("modelPicker.noMatches", { query: modelSearch.trim() })
                  : t("modelPicker.noModels")}
              </div>
            ) : (
              visibleEntries.map((entry, idx) => {
                const { runtime, group } = entry;
                const isSelected =
                  runtime.runtime_id === selectedRuntimeId &&
                  groupContainsModelId(group, selectedModelId);
                const isInspected = inspectedEntry?.key === entry.key;
                const activeVariant = isSelected
                  ? group.variants.find((v) => v.modelId === selectedModelId)
                  : undefined;
                const displayCtx = activeVariant?.contextWindow ?? group.contextWindow;
                const ctxLabel = formatContextWindowLabel(displayCtx);
                const hasSelectedSnap =
                  isSelected && group.snapshots.some((s) => s.id === selectedModelId);
                const snapOpen =
                  group.snapshots.length > 0 &&
                  (expandedSnapshots[entry.key] || hasSelectedSnap);

                return (
                  <div key={entry.key} className="zf-mp3-model-group">
                    <button
                      type="button"
                      role="option"
                      aria-selected={isSelected}
                      className={`zf-mp3-model-row ${isSelected ? "is-selected" : ""} ${
                        isInspected ? "is-inspected" : ""
                      }`.trim()}
                      onMouseEnter={() => setHoveredEntryKey(entry.key)}
                      onFocus={() => setHoveredEntryKey(entry.key)}
                      onClick={() => handleSelectModelGroup(entry)}
                    >
                      <span className="zf-mp3-model-left">
                        {resolveModelBrand(group.primaryModelId, group.displayName) && (
                          <span className="zf-mp3-model-icon">
                            <ModelBrandIcon
                              modelId={group.primaryModelId}
                              modelName={group.displayName}
                              size={15}
                            />
                          </span>
                        )}
                        <span
                          className="zf-mp3-model-name"
                          title={`${group.displayName} (${group.primaryModelId})`}
                        >
                          {group.displayName}
                        </span>
                        {isSelected && (
                          <Check size={13} strokeWidth={1.5} className="zf-mp3-model-check" />
                        )}
                      </span>

                      <span className="zf-mp3-model-right">
                        {ctxLabel && (
                          <span className="zf-mp3-ctx-badge zf-tabular">{ctxLabel}</span>
                        )}
                        {railRuntimeId === "all" && (
                          <span
                            className="zf-mp3-model-rt-badge"
                            title={runtime.display_name}
                          >
                            <RuntimeBrandIcon runtimeId={runtime.runtime_id} size={12} />
                          </span>
                        )}
                        {idx < 9 && (
                          <kbd className="zf-mp3-kbd">{formatModCombo(String(idx + 1))}</kbd>
                        )}
                      </span>
                    </button>

                    {group.snapshots.length > 0 && (
                      <div className="zf-mp3-snapshots-wrap">
                        <button
                          type="button"
                          className="zf-mp3-snapshot-toggle"
                          aria-expanded={snapOpen}
                          onClick={(e) => {
                            e.stopPropagation();
                            setExpandedSnapshots((prev) => ({
                              ...prev,
                              [entry.key]: !prev[entry.key],
                            }));
                          }}
                        >
                          {snapOpen ? (
                            <ChevronDown size={13} strokeWidth={1.5} aria-hidden="true" />
                          ) : (
                            <ChevronRight size={13} strokeWidth={1.5} aria-hidden="true" />
                          )}
                          <span className="zf-tabular">
                            {t("runtime.snapshotVersions")} ({group.snapshots.length})
                          </span>
                        </button>
                        {snapOpen && (
                          <div className="zf-mp3-snapshot-list">
                            {group.snapshots.map((snap) => {
                              const snapSelected =
                                runtime.runtime_id === selectedRuntimeId &&
                                selectedModelId === snap.id;
                              const snapCtx = formatContextWindowLabel(snap.context_window);
                              return (
                                <button
                                  key={snap.id}
                                  type="button"
                                  className={`zf-mp3-snapshot-row ${
                                    snapSelected ? "is-selected" : ""
                                  }`.trim()}
                                  title={snap.id}
                                  onClick={() => handleSelectSnapshot(runtime, snap)}
                                >
                                  <span className="zf-mp3-snapshot-id zf-mono">
                                    {snap.id}
                                  </span>
                                  <span className="zf-mp3-model-right">
                                    {snapCtx && (
                                      <span className="zf-mp3-ctx-badge zf-tabular">
                                        {snapCtx}
                                      </span>
                                    )}
                                    {snapSelected && (
                                      <Check
                                        size={13}
                                        strokeWidth={1.5}
                                        className="zf-mp3-model-check"
                                      />
                                    )}
                                  </span>
                                </button>
                              );
                            })}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
        </div>

        {/* 右栏：能力驱动的思考等级（10 级升序）+ 动态选项 */}
        <div className="zf-mp3-reasoning">
          <div className="zf-mp3-reasoning-head">
            <span className="zf-mp3-reasoning-label">{t("composer.reasoning")}</span>
            {inspectedActiveGroup && (
              <span
                className="zf-mp3-reasoning-model"
                title={inspectedActiveGroup.displayName}
              >
                {inspectedActiveGroup.displayName}
              </span>
            )}
          </div>

          <div className="zf-mp3-reasoning-list" role="listbox" aria-label={t("modelPicker.effortList")}>
            {!inspectedActiveGroup ? (
              <div className="zf-mp3-empty">{t("modelPicker.selectModel")}</div>
            ) : (
              <>
                {inspectedEfforts.length === 0 ? (
                  inspectedOptions.length === 0 && (
                    <div className="zf-mp3-empty">{t("modelPicker.noOptions")}</div>
                  )
                ) : (
                  <>
                    <button
                      type="button"
                      role="option"
                      aria-selected={!inspectedDisplayedEffort}
                      className={`zf-mp3-effort-row ${
                        !inspectedDisplayedEffort ? "is-selected" : ""
                      }`.trim()}
                      onClick={() => handlePickReasoning("")}
                    >
                      <span>{t("effort.default")}</span>
                      {!inspectedDisplayedEffort && (
                        <Check size={14} strokeWidth={1.5} className="zf-mp3-effort-check" />
                      )}
                    </button>

                    {inspectedEfforts.map((eff) => {
                      const effSelected =
                        Boolean(inspectedDisplayedEffort) &&
                        inspectedDisplayedEffort.toLowerCase() === eff.toLowerCase();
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
                            <Check
                              size={14}
                              strokeWidth={1.5}
                              className="zf-mp3-effort-check"
                            />
                          )}
                        </button>
                      );
                    })}
                  </>
                )}

                {/* 动态选项区：仅在模型/会话真实声明选项时渲染，零空块 */}
                {inspectedOptions.length > 0 && (
                  <div className="zf-mp3-options-section">
                    <div className="zf-mp3-options-divider">
                      {t("runtime.optionsLabel")}
                    </div>
                    {inspectedOptions.map((opt) => {
                      const val = inspectedOptionValues[opt.id] ?? opt.choices[0]?.value ?? "";
                      const disabledByBusy = Boolean(opt.idle_only && isBusy);
                      const label = formatOptionLabel(opt);

                      if (opt.kind === "boolean") {
                        const { offValue, onValue } = resolveBooleanOptionValues(opt);
                        const checked = val === onValue;
                        return (
                          <div
                            key={opt.id}
                            className={`zf-mp3-option-block ${
                              disabledByBusy ? "is-disabled" : ""
                            }`.trim()}
                            title={disabledByBusy ? t("runtime.idleOnlyHint") : undefined}
                          >
                            <div className="zf-mp3-option-inline-row">
                              <span className="zf-mp3-option-label">{label}</span>
                              <Switch
                                checked={checked}
                                disabled={disabledByBusy}
                                ariaLabel={label}
                                onChange={(nextChecked) =>
                                  handleChangeOption(opt, nextChecked ? onValue : offValue)
                                }
                              />
                            </div>
                            {disabledByBusy && (
                              <span className="zf-mp3-option-hint">
                                {t("runtime.idleOnlyHint")}
                              </span>
                            )}
                          </div>
                        );
                      }

                      if (opt.choices.length <= 3) {
                        return (
                          <div
                            key={opt.id}
                            className={`zf-mp3-option-block ${
                              disabledByBusy ? "is-disabled" : ""
                            }`.trim()}
                            title={disabledByBusy ? t("runtime.idleOnlyHint") : undefined}
                          >
                            <span className="zf-mp3-option-label">{label}</span>
                            <div className="zf-mp3-option-seg" role="group" aria-label={label}>
                              {opt.choices.map((choice) => {
                                const active = val === choice.value;
                                return (
                                  <button
                                    key={choice.value}
                                    type="button"
                                    disabled={disabledByBusy}
                                    className={`zf-mp3-option-seg-btn ${
                                      active ? "is-active" : ""
                                    }`.trim()}
                                    title={choice.description ?? undefined}
                                    onClick={() => handleChangeOption(opt, choice.value)}
                                  >
                                    {formatChoiceLabel(opt, choice.value, choice.label)}
                                  </button>
                                );
                              })}
                            </div>
                            {disabledByBusy && (
                              <span className="zf-mp3-option-hint">
                                {t("runtime.idleOnlyHint")}
                              </span>
                            )}
                          </div>
                        );
                      }

                      return (
                        <div
                          key={opt.id}
                          className={`zf-mp3-option-block ${
                            disabledByBusy ? "is-disabled" : ""
                          }`.trim()}
                          title={disabledByBusy ? t("runtime.idleOnlyHint") : undefined}
                        >
                          <span className="zf-mp3-option-label">{label}</span>
                          <Select
                            size="sm"
                            disabled={disabledByBusy}
                            value={val}
                            aria-label={label}
                            options={opt.choices.map((c) => ({
                              value: c.value,
                              label: formatChoiceLabel(opt, c.value, c.label),
                              textLabel: formatChoiceLabel(opt, c.value, c.label),
                            }))}
                            onValueChange={(nextVal) => handleChangeOption(opt, nextVal)}
                          />
                          {disabledByBusy && (
                            <span className="zf-mp3-option-hint">
                              {t("runtime.idleOnlyHint")}
                            </span>
                          )}
                        </div>
                      );
                    })}
                    {conflictNote && (
                      <div className="zf-mp3-conflict-note" role="status">
                        {conflictNote}
                      </div>
                    )}
                  </div>
                )}
              </>
            )}
          </div>
        </div>
      </div>

      {/* 底部状态条：三态认证状态 + 账号/登录提示 + 管理入口 */}
      <div className="zf-mp3-footer">
        <span
          className="zf-mp3-footer-status"
          title={railAuthView?.tooltip}
        >
          {railRuntime && railAuthView ? (
            <>
              <span
                className="zf-dot"
                style={{ background: railAuthView.dotColor }}
              />
              <span>
                {railRuntime.display_name} · {railAuthView.label}
              </span>
            </>
          ) : (
            <span className="zf-tabular">
              {t("modelPicker.readySummary", {
                ready: readyRuntimeCount,
                total: enabledRuntimes.length,
              })}
            </span>
          )}
        </span>

        {onOpenRuntimeSettings && (
          <button
            type="button"
            className="zf-mp3-footer-btn"
            onClick={() => {
              onClose();
              onOpenRuntimeSettings();
            }}
          >
            <Settings2 size={13} strokeWidth={1.5} />
            <span>{t("composer.manageRuntimes")}</span>
            <ChevronRight size={13} strokeWidth={1.5} />
          </button>
        )}
      </div>
    </Popover>
  );
}

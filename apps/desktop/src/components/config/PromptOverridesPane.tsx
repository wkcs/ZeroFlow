import { useCallback, useEffect, useMemo, useState } from "react";
import { Eye, FileCode2, RefreshCw, RotateCcw, Save } from "lucide-react";
import { api } from "../../api";
import {
  Badge,
  Button,
  EmptyState,
  ListItem,
  NoticeBanner,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  Textarea,
  toast,
} from "../ui";
import { ResizableConfigSplit } from "./ResizableConfigSplit";
import type { PromptTemplateItem } from "../../types";

const SOURCE_META: Record<string, { label: string; variant: "neutral" | "info" | "dynamic" }> = {
  builtin: { label: "内置", variant: "neutral" },
  user_override: { label: "用户覆写", variant: "info" },
  evolution_overlay: { label: "演化覆写", variant: "dynamic" },
};

export function PromptOverridesPane() {
  const [items, setItems] = useState<PromptTemplateItem[]>([]);
  const [selectedRel, setSelectedRel] = useState<string>("");
  const [draft, setDraft] = useState<string>("");
  const [showBuiltin, setShowBuiltin] = useState(false);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [validationError, setValidationError] = useState<string | null>(null);

  const loadTemplates = useCallback(async () => {
    setLoading(true);
    try {
      const list = await api.listPromptTemplates();
      setItems(list);
      setSelectedRel((prev) => {
        const picked = list.find((t) => t.rel_path === prev) ?? list[0];
        if (picked) {
          setDraft(picked.active_content);
          setValidationError(null);
          return picked.rel_path;
        }
        return "";
      });
    } catch (e) {
      toast.err(`加载系统提示词模板失败：${String(e)}`);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadTemplates();
  }, [loadTemplates]);

  const selected = useMemo(
    () => items.find((t) => t.rel_path === selectedRel) ?? null,
    [items, selectedRel]
  );

  const isDirty = selected ? draft !== selected.active_content : false;

  const handleSelect = useCallback((item: PromptTemplateItem) => {
    setSelectedRel(item.rel_path);
    setDraft(item.active_content);
    setShowBuiltin(false);
    setValidationError(null);
  }, []);

  const handleSave = useCallback(async () => {
    if (!selected) return;
    setSaving(true);
    setValidationError(null);
    try {
      const updated = await api.savePromptTemplateOverride(selected.rel_path, draft);
      setItems((prev) => prev.map((t) => (t.rel_path === updated.rel_path ? updated : t)));
      setDraft(updated.active_content);
      toast.ok(`已校验并保存「${updated.rel_path}」用户覆写`);
    } catch (e) {
      const msg = String(e);
      setValidationError(msg);
      toast.err(`保存失败：${msg}`);
    } finally {
      setSaving(false);
    }
  }, [selected, draft]);

  const handleReset = useCallback(async () => {
    if (!selected) return;
    setResetting(true);
    setValidationError(null);
    try {
      const updated = await api.resetPromptTemplateOverride(selected.rel_path);
      setItems((prev) => prev.map((t) => (t.rel_path === updated.rel_path ? updated : t)));
      setDraft(updated.active_content);
      toast.ok(`已移除「${updated.rel_path}」用户覆写`);
    } catch (e) {
      toast.err(`恢复失败：${String(e)}`);
    } finally {
      setResetting(false);
    }
  }, [selected]);

  return (
    <ResizableConfigSplit storageKey="zf_prompt_overrides_split" ariaLabel="系统提示词模板列表分栏">
      <Panel style={{ height: "100%", display: "flex", flexDirection: "column" }}>
        <PanelHeader
          title="系统提示词模板"
          icon={<FileCode2 size={14} strokeWidth={1.5} />}
          actions={
            <Button
              variant="ghost"
              size="icon"
              title="刷新模板清单"
              aria-label="刷新模板清单"
              disabled={loading}
              onClick={() => void loadTemplates()}
            >
              <RefreshCw size={13} strokeWidth={1.5} />
            </Button>
          }
        />
        <PanelBody style={{ gap: 6, flex: 1, overflowY: "auto", overscrollBehavior: "contain" }}>
          {items.length === 0 ? (
            <EmptyState
              icon={<FileCode2 size={20} strokeWidth={1.5} />}
              title={loading ? "加载中…" : "暂无可用模板"}
              description="检查工作台服务是否正常初始化内置模板"
            />
          ) : (
            items.map((item) => {
              const meta = SOURCE_META[item.source] ?? SOURCE_META.builtin;
              return (
                <ListItem
                  key={item.rel_path}
                  bordered
                  selected={item.rel_path === selectedRel}
                  onClick={() => handleSelect(item)}
                  title={item.key}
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
          title={selected ? selected.rel_path : "选择左侧模板"}
          actions={
            selected && (
              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <Badge variant={(SOURCE_META[selected.source] ?? SOURCE_META.builtin).variant}>
                  {(SOURCE_META[selected.source] ?? SOURCE_META.builtin).label}
                </Badge>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setShowBuiltin((v) => !v)}
                >
                  <Eye size={13} strokeWidth={1.5} />
                  {showBuiltin ? "返回编辑" : "查看内置原文"}
                </Button>
              </div>
            )
          }
        />
        <PanelBody style={{ gap: 10, flex: 1, minHeight: 0, overflowY: "auto", overscrollBehavior: "contain" }}>
          {!selected ? (
            <EmptyState
              icon={<FileCode2 size={20} strokeWidth={1.5} />}
              title="未选中模板"
              description="从左侧选择任意内置 .md.j2 系统提示词模板进行查看或安全覆写"
            />
          ) : (
            <>
              {selected.has_evolution_override && (
                <NoticeBanner tone="info">
                  当前存在生效的演化覆写，优先级高于用户覆写；若需切换回用户覆写或内置原文，请先在 RSI 中回滚对应提案。
                </NoticeBanner>
              )}
              {validationError && (
                <NoticeBanner tone="err">
                  minijinja 严格语法校验未通过：{validationError}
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
              版本 {selected.template_version}
              {selected.has_user_override ? " · 已保存用户覆写" : ""}
            </span>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <Button
                variant="ghost"
                size="sm"
                disabled={!selected.has_user_override || resetting}
                onClick={() => void handleReset()}
              >
                <RotateCcw size={13} strokeWidth={1.5} />
                {resetting ? "恢复中…" : "恢复内置"}
              </Button>
              <Button
                variant="primary"
                size="sm"
                disabled={showBuiltin || !isDirty || saving}
                onClick={() => void handleSave()}
              >
                <Save size={13} strokeWidth={1.5} />
                {saving ? "保存中…" : "校验并保存覆写"}
              </Button>
            </div>
          </PanelFooter>
        )}
      </Panel>
    </ResizableConfigSplit>
  );
}

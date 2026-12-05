import { useState } from "react";
import { FileCode2, Play, Search, Store, Trash2 } from "lucide-react";
import { api } from "../api";
import {
  Badge,
  Button,
  Card,
  CodeBlock,
  EmptyState,
  Input,
  Modal,
  Panel,
  PanelBody,
  PanelHeader,
} from "../components/ui";
import type { MarketEntry } from "../types";

interface Props {
  entries: MarketEntry[];
  hasWorkspace: boolean;
  onSearch: (query: string) => Promise<void>;
  onInstantiate: (marketId: string, version: string) => Promise<void>;
  onDeleted?: () => Promise<void>;
}

export function MarketView({
  entries,
  hasWorkspace,
  onSearch,
  onInstantiate,
  onDeleted,
}: Props) {
  const [query, setQuery] = useState("");
  const [previewYaml, setPreviewYaml] = useState<string | null>(null);
  const [previewTitle, setPreviewTitle] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<MarketEntry | null>(null);

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    await api.marketDeleteWorkflow(deleteTarget.id, deleteTarget.version);
    if (previewTitle === `${deleteTarget.id}@${deleteTarget.version}`) {
      setPreviewTitle("");
      setPreviewYaml(null);
    }
    setDeleteTarget(null);
    if (onDeleted) {
      await onDeleted();
    } else {
      await onSearch(query);
    }
  };

  return (
    <div className="zf-market-grid">
      <Panel>
        <PanelHeader
          title="工作流市场"
          icon={<Store size={14} />}
          actions={
            <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
              <div style={{ width: 180, maxWidth: "100%" }}>
                <Input
                  leftIcon={<Search size={13} />}
                  placeholder="搜索工作流或标签..."
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") void onSearch(query);
                  }}
                />
              </div>
              <Button variant="secondary" size="sm" onClick={() => void onSearch(query)}>
                检索
              </Button>
            </div>
          }
        />

        <PanelBody>
          {entries.length === 0 ? (
            <EmptyState icon={<Store size={18} />} title="无匹配工作流" />
          ) : (
            entries.map((m) => {
              const isBuiltin =
                m.tags.includes("builtin") ||
                m.id === "feature-delivery" ||
                m.publisher.startsWith("zeroflow.");
              return (
                <Card
                  key={`${m.id}@${m.version}`}
                  variant="subtle"
                  padding="md"
                  selected={previewTitle === `${m.id}@${m.version}`}
                  style={{ display: "flex", flexDirection: "column", gap: 10 }}
                >
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "flex-start",
                      gap: 10,
                      flexWrap: "wrap",
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 4,
                        minWidth: 0,
                        flex: "1 1 220px",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                        <strong style={{ fontSize: "var(--zf-text-md)" }}>{m.name}</strong>
                        <Badge variant="neutral" mono>
                          {m.id}@{m.version}
                        </Badge>
                      </div>
                      <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                        {m.description}
                      </div>
                    </div>

                    <div style={{ display: "flex", gap: 6, flexShrink: 0, flexWrap: "wrap" }}>
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={async () => {
                          const raw = await api.marketGetYaml(m.id, m.version);
                          setPreviewTitle(`${m.id}@${m.version}`);
                          setPreviewYaml(raw);
                        }}
                      >
                        预览
                      </Button>
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={!hasWorkspace}
                        onClick={() => void onInstantiate(m.id, m.version)}
                      >
                        <Play size={13} /> 启动
                      </Button>
                      {!isBuiltin && (
                        <Button
                          variant="danger"
                          size="sm"
                          title="删除模板"
                          onClick={() => setDeleteTarget(m)}
                        >
                          <Trash2 size={13} />
                        </Button>
                      )}
                    </div>
                  </div>

                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                      flexWrap: "wrap",
                    }}
                  >
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                      {m.tags.map((t) => (
                        <Badge key={t} variant="accent">
                          #{t}
                        </Badge>
                      ))}
                    </div>
                    <span
                      className="zf-mono"
                      style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-faint)" }}
                    >
                      {m.blake3.slice(0, 12)}
                    </span>
                  </div>
                </Card>
              );
            })
          )}
        </PanelBody>
      </Panel>

      <Panel>
        <PanelHeader
          title={previewTitle ? `源码预览 · ${previewTitle}` : "DSL 源码预览"}
          icon={<FileCode2 size={14} />}
        />
        <PanelBody>
          {previewYaml ? (
            <CodeBlock title={`${previewTitle}.zf.yaml`} language="yaml" code={previewYaml} />
          ) : (
            <EmptyState icon={<FileCode2 size={18} />} title="选择条目预览 YAML" />
          )}
        </PanelBody>
      </Panel>

      <Modal
        open={Boolean(deleteTarget)}
        onClose={() => setDeleteTarget(null)}
        title="删除工作流模板"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteTarget(null)}>
              取消
            </Button>
            <Button variant="danger" onClick={() => void handleConfirmDelete()}>
              删除
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确定从工作流市场删除{" "}
          <strong className="zf-mono">
            {deleteTarget?.id}@{deleteTarget?.version}
          </strong>
          ？
        </div>
      </Modal>
    </div>
  );
}

import { AlertTriangle, Info, Puzzle } from "lucide-react";
import {
  Badge,
  Button,
  Card,
  CardDescription,
  CardHeader,
  EmptyState,
  ListGroup,
  ListItem,
  NoticeBanner,
  type BadgeVariant,
} from "../ui";
import type { DeclarativeBlock, NormalizedDeclarativeUiDoc } from "./pluginUiBridge";

export interface PluginDeclarativeRendererProps {
  doc: NormalizedDeclarativeUiDoc;
  busyActionId?: string | null;
  onAction?: (actionId: string, payload?: unknown) => void | Promise<void>;
  compact?: boolean;
}

function resolveMetricValueColor(tone?: BadgeVariant): string {
  switch (tone) {
    case "ok":
      return "var(--zf-ok-fg)";
    case "warn":
      return "var(--zf-warn-fg)";
    case "err":
      return "var(--zf-err-fg)";
    case "info":
      return "var(--zf-info-fg)";
    case "dynamic":
      return "var(--zf-dynamic-fg)";
    case "accent":
      return "var(--zf-accent)";
    default:
      return "var(--zf-text-primary)";
  }
}

function renderNoticeIcon(tone: "neutral" | "info" | "ok" | "warn" | "err") {
  if (tone === "warn" || tone === "err") {
    return <AlertTriangle size={14} strokeWidth={1.5} />;
  }
  return <Info size={14} strokeWidth={1.5} />;
}

/**
 * 插件 L1 声明式原生 UI 渲染器：
 * 零 `dangerouslySetInnerHTML`，100% 映射到 ZeroFlow 公共组件与 `--zf-*` 令牌，天然兼容亮/暗双模式与多主题。
 */
export function PluginDeclarativeRenderer({
  doc,
  busyActionId = null,
  onAction,
  compact = false,
}: PluginDeclarativeRendererProps) {
  const gapPx = compact ? 8 : 12;
  const hasHeader = Boolean(doc.title || doc.subtitle || doc.badge || doc.summary);
  const hasBlocks = doc.blocks.length > 0;

  if (!hasHeader && !hasBlocks && doc.statusItem) {
    const item = doc.statusItem;
    const isBusy = Boolean(busyActionId && busyActionId === item.action_id);
    return (
      <Card variant="subtle" padding={compact ? "sm" : "md"}>
        <CardHeader
          title={item.label}
          subtitle={item.tooltip}
          actions={
            <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
              {item.value && (
                <Badge variant={item.tone}>
                  <span className="zf-tabular">{item.value}</span>
                </Badge>
              )}
              {item.action_id && onAction && (
                <Button
                  variant="secondary"
                  size="xs"
                  disabled={Boolean(busyActionId)}
                  onClick={() => void onAction(item.action_id!, item.payload)}
                >
                  {isBusy ? "执行中…" : "触发"}
                </Button>
              )}
            </div>
          }
        />
      </Card>
    );
  }

  if (!hasHeader && !hasBlocks) {
    return (
      <EmptyState
        icon={<Puzzle size={16} strokeWidth={1.5} />}
        title="暂无可展示内容"
        description="该插件声明式插槽暂未返回视图区块。"
      />
    );
  }

  const renderBlock = (block: DeclarativeBlock, idx: number) => {
    switch (block.type) {
      case "text":
        return (
          <p
            key={`text-${idx}`}
            style={{
              margin: 0,
              fontSize: compact ? "var(--zf-text-xs)" : "var(--zf-text-sm)",
              lineHeight: 1.6,
              color: block.muted ? "var(--zf-text-muted)" : "var(--zf-text-primary)",
              overflowWrap: "anywhere",
            }}
          >
            {block.content}
          </p>
        );

      case "notice":
        return (
          <NoticeBanner
            key={`notice-${idx}`}
            tone={block.tone}
            icon={renderNoticeIcon(block.tone)}
          >
            {block.content}
          </NoticeBanner>
        );

      case "badges":
        return (
          <div
            key={`badges-${idx}`}
            style={{
              display: "flex",
              flexWrap: "wrap",
              alignItems: "center",
              gap: 8,
            }}
          >
            {block.items.map((item, bIdx) => (
              <Badge
                key={`${item.label}-${bIdx}`}
                variant={item.tone}
                mono={item.mono}
              >
                {item.label}
              </Badge>
            ))}
          </div>
        );

      case "kv":
        return (
          <Card key={`kv-${idx}`} variant="subtle" padding={compact ? "xs" : "sm"}>
            {block.title && (
              <div
                style={{
                  fontSize: "var(--zf-text-xs)",
                  fontWeight: 500,
                  color: "var(--zf-text-muted)",
                  marginBottom: 8,
                }}
              >
                {block.title}
              </div>
            )}
            <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {block.items.map((row, rIdx) => (
                <div
                  key={`${row.label}-${rIdx}`}
                  style={{
                    display: "flex",
                    alignItems: "baseline",
                    justifyContent: "space-between",
                    gap: 12,
                    fontSize: "var(--zf-text-xs)",
                  }}
                >
                  <span style={{ color: "var(--zf-text-muted)", flexShrink: 0 }}>
                    {row.label}
                  </span>
                  <span
                    className={row.mono ? "zf-mono zf-tabular" : "zf-tabular"}
                    style={{
                      color: "var(--zf-text-primary)",
                      textAlign: "right",
                      overflowWrap: "anywhere",
                    }}
                  >
                    {row.value}
                  </span>
                </div>
              ))}
            </div>
          </Card>
        );

      case "metrics":
        return (
          <div
            key={`metrics-${idx}`}
            style={{
              display: "grid",
              gridTemplateColumns: compact
                ? "repeat(auto-fit, minmax(112px, 1fr))"
                : "repeat(auto-fit, minmax(148px, 1fr))",
              gap: 8,
            }}
          >
            {block.items.map((m, mIdx) => (
              <Card
                key={`${m.label}-${mIdx}`}
                variant="subtle"
                padding={compact ? "xs" : "sm"}
              >
                <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                  <span
                    style={{
                      fontSize: "var(--zf-text-xs)",
                      color: "var(--zf-text-muted)",
                      fontWeight: 500,
                    }}
                  >
                    {m.label}
                  </span>
                  <span
                    className="zf-tabular"
                    style={{
                      fontSize: compact ? "var(--zf-text-md)" : "var(--zf-text-lg)",
                      fontWeight: 600,
                      lineHeight: 1.25,
                      color: resolveMetricValueColor(m.tone),
                    }}
                  >
                    {m.value}
                  </span>
                  {m.hint && (
                    <span
                      style={{
                        fontSize: "var(--zf-text-2xs)",
                        color: "var(--zf-text-faint)",
                      }}
                    >
                      {m.hint}
                    </span>
                  )}
                </div>
              </Card>
            ))}
          </div>
        );

      case "list": {
        const renderedItems = block.items.map((item, itemIdx) => {
          const isItemBusy = Boolean(
            item.action_id && busyActionId === item.action_id
          );
          return (
            <ListItem
              key={`${item.id}-${itemIdx}`}
              bordered
              padding={compact ? "xs" : "sm"}
              title={item.title}
              subtitle={item.subtitle}
              trailing={
                item.badge || (item.action_id && onAction) ? (
                  <div
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 8,
                      flexShrink: 0,
                    }}
                  >
                    {item.badge && (
                      <Badge variant={item.badge_tone ?? "neutral"}>
                        {item.badge}
                      </Badge>
                    )}
                    {item.action_id && onAction && (
                      <Button
                        variant="secondary"
                        size="xs"
                        disabled={Boolean(busyActionId)}
                        onClick={(e) => {
                          e.stopPropagation();
                          void onAction(item.action_id!, item.payload);
                        }}
                      >
                        {isItemBusy ? "执行中…" : item.action_label ?? "执行"}
                      </Button>
                    )}
                  </div>
                ) : undefined
              }
            />
          );
        });
        if (block.title) {
          return (
            <ListGroup
              key={`list-${idx}`}
              title={block.title}
              count={block.items.length}
            >
              {renderedItems}
            </ListGroup>
          );
        }
        return (
          <div
            key={`list-${idx}`}
            style={{ display: "flex", flexDirection: "column", gap: 8 }}
          >
            {renderedItems}
          </div>
        );
      }

      case "actions":
        return (
          <div
            key={`actions-${idx}`}
            style={{
              display: "flex",
              flexWrap: "wrap",
              alignItems: "center",
              gap: 8,
            }}
          >
            {block.items.map((act, aIdx) => {
              const isActBusy = busyActionId === act.action_id;
              return (
                <Button
                  key={`${act.action_id}-${aIdx}`}
                  variant={act.variant}
                  size={compact ? "xs" : "sm"}
                  disabled={!onAction || Boolean(busyActionId)}
                  onClick={() => {
                    if (onAction) {
                      void onAction(act.action_id, act.payload);
                    }
                  }}
                >
                  {isActBusy ? "执行中…" : act.label}
                </Button>
              );
            })}
          </div>
        );
    }
  };

  return (
    <div
      style={{
        display: "flex",
        flexDirection: "column",
        gap: gapPx,
        minWidth: 0,
      }}
    >
      {hasHeader && (
        <Card variant="subtle" padding={compact ? "sm" : "md"}>
          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            {(doc.title || doc.subtitle || doc.badge) && (
              <CardHeader
                title={doc.title}
                subtitle={doc.subtitle}
                actions={
                  doc.badge ? (
                    <Badge variant={doc.badge.tone}>{doc.badge.text}</Badge>
                  ) : undefined
                }
              />
            )}
            {doc.summary && <CardDescription>{doc.summary}</CardDescription>}
          </div>
        </Card>
      )}

      {doc.blocks.map((block, idx) => renderBlock(block, idx))}
    </div>
  );
}

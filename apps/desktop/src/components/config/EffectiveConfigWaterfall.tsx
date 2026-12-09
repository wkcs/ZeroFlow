import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, Layers } from "lucide-react";
import { api } from "../../api";
import type { EffectiveNodeConfig, EffectiveNodeConfigInput } from "../../types";
import { Badge } from "../ui";

interface Props {
  input: EffectiveNodeConfigInput;
  defaultOpen?: boolean;
  compact?: boolean;
}

const LAYER_META: Record<
  string,
  { label: string; variant: "accent" | "info" | "ok" | "warn" | "dynamic" | "neutral" }
> = {
  node: { label: "节点覆写", variant: "dynamic" },
  agent: { label: "Agent", variant: "info" },
  workflow: { label: "工作流", variant: "accent" },
  workspace: { label: "项目默认", variant: "ok" },
  runtime: { label: "运行时", variant: "neutral" },
  core: { label: "Core 必启", variant: "neutral" },
};

export function EffectiveConfigWaterfall({
  input,
  defaultOpen = false,
  compact = false,
}: Props) {
  const [open, setOpen] = useState(defaultOpen);
  const [data, setData] = useState<EffectiveNodeConfig | null>(null);
  const [loading, setLoading] = useState(false);

  const sig = JSON.stringify(input);

  useEffect(() => {
    if (!open) return;
    let active = true;
    setLoading(true);
    void api
      .previewEffectiveNodeConfig(input)
      .then((res) => {
        if (active) setData(res);
      })
      .catch(() => {
        if (active) setData(null);
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [open, sig]);

  return (
    <div className={`zf-waterfall ${compact ? "is-compact" : ""}`.trim()}>
      <button
        type="button"
        className="zf-waterfall-toggle"
        onClick={() => setOpen((prev) => !prev)}
        aria-expanded={open}
      >
        <span className="zf-waterfall-toggle-left">
          {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
          <Layers size={12} />
          <span>生效配置溯源</span>
        </span>
        <span className="zf-waterfall-toggle-hint">
          {data ? `${data.runtime}${data.model ? ` · ${data.model}` : ""}` : "查看最终合并来源"}
        </span>
      </button>

      {open && (
        <div className="zf-waterfall-body">
          {loading && !data ? (
            <div className="zf-waterfall-empty">计算生效配置中...</div>
          ) : !data ? (
            <div className="zf-waterfall-empty">暂无法获取生效配置</div>
          ) : (
            <div className="zf-waterfall-list">
              {data.provenance.map((row) => {
                const meta = LAYER_META[row.source_layer] ?? {
                  label: row.source_layer,
                  variant: "neutral" as const,
                };
                return (
                  <div key={row.field} className="zf-waterfall-row">
                    <div className="zf-waterfall-row-head">
                      <span className="zf-waterfall-label">{row.label}</span>
                      <Badge variant={meta.variant}>{meta.label}</Badge>
                    </div>
                    <div className="zf-waterfall-val zf-mono" title={row.value}>
                      {row.value}
                    </div>
                    <div className="zf-waterfall-detail">{row.source_detail}</div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

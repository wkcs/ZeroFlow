import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { api } from "../../api";
import type { EffectiveNodeConfig, EffectiveNodeConfigInput } from "../../types";

interface Props {
  input: EffectiveNodeConfigInput;
  defaultOpen?: boolean;
  compact?: boolean;
}

const LAYER_LABEL: Record<string, string> = {
  node: "节点覆写",
  agent: "Agent",
  workflow: "工作流",
  session: "跟随会话",
  workspace: "项目配置",
  runtime: "运行时",
  core: "内核必启",
};

/** 轻量单层键值溯源表，不再给每条字段套独立圆角边框 */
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

  const hintText = data
    ? `${data.runtime}${data.model ? ` · ${data.model}` : ""}`
    : "查看合并来源";

  return (
    <div className={`zf-waterfall ${compact ? "is-compact" : ""}`.trim()}>
      <button
        type="button"
        className="zf-waterfall-toggle"
        onClick={() => setOpen((prev) => !prev)}
        aria-expanded={open}
      >
        <span className="zf-waterfall-toggle-left">
          {open ? (
            <ChevronDown size={14} strokeWidth={1.5} />
          ) : (
            <ChevronRight size={14} strokeWidth={1.5} />
          )}
          <span>生效来源</span>
        </span>
        <span className="zf-waterfall-toggle-hint zf-mono" title={hintText}>
          {hintText}
        </span>
      </button>

      {open && (
        <div className="zf-waterfall-body">
          {loading && !data ? (
            <div className="zf-waterfall-empty">计算中…</div>
          ) : !data ? (
            <div className="zf-waterfall-empty">暂无生效配置</div>
          ) : (
            <div className="zf-waterfall-list">
              {data.provenance.map((row) => {
                const layerText = LAYER_LABEL[row.source_layer] ?? row.source_layer;
                return (
                  <div
                    key={row.field}
                    className="zf-waterfall-row"
                    title={row.source_detail}
                  >
                    <span className="zf-waterfall-label">{row.label}</span>
                    <span className="zf-waterfall-val zf-mono" title={row.value}>
                      {row.value}
                    </span>
                    <span
                      className={`zf-waterfall-source ${
                        row.source_layer === "node" ? "is-override" : ""
                      }`.trim()}
                    >
                      {layerText}
                    </span>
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

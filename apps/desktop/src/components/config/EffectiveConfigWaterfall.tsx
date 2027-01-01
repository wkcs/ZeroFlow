import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { api } from "../../api";
import type {
  EffectiveNodeConfig,
  EffectiveNodeConfigInput,
  RuntimeView,
} from "../../types";
import {
  formatReasoningEffortLabel,
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../../utils/runtimeDisplay";
import { FollowRuntimeIcon, ModelBrandIcon, RuntimeBrandIcon } from "../ui";

interface Props {
  input: EffectiveNodeConfigInput;
  runtimeConfigs?: RuntimeView[];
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
  runtimeConfigs,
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

  const rtIsConcrete = Boolean(data?.runtime && data.runtime !== "default");
  const hintRtLabel = rtIsConcrete
    ? resolveRuntimeDisplayName(runtimeConfigs, data!.runtime)
    : data
      ? "跟随会话"
      : "";
  const hintModelInfo =
    data?.model ? resolveModelDisplayInfo(runtimeConfigs, data.runtime, data.model) : null;
  const hintText = data
    ? `${hintRtLabel}${hintModelInfo ? ` · ${hintModelInfo.label}` : ""}`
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
        <span
          className="zf-waterfall-toggle-hint"
          title={hintText}
          style={{ display: "inline-flex", alignItems: "center", gap: 4, minWidth: 0 }}
        >
          {data &&
            (rtIsConcrete ? (
              <RuntimeBrandIcon runtimeId={data.runtime} size={12} />
            ) : (
              <FollowRuntimeIcon size={12} />
            ))}
          <span className="zf-truncate">{hintText}</span>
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
                const isRuntimeRow = row.field === "runtime";
                const isModelRow = row.field === "model";
                const isEffortRow = row.field === "reasoning_effort";
                const isSessionFollow = row.source_layer === "session";
                const concreteRt =
                  isRuntimeRow && !isSessionFollow && row.value && row.value !== "default"
                    ? row.value
                    : null;
                const modelInfo =
                  isModelRow && !isSessionFollow && row.value
                    ? resolveModelDisplayInfo(runtimeConfigs, data.runtime, row.value)
                    : null;
                const displayVal = isRuntimeRow
                  ? concreteRt
                    ? resolveRuntimeDisplayName(runtimeConfigs, concreteRt)
                    : row.value
                  : isModelRow && modelInfo
                    ? modelInfo.label
                    : isEffortRow
                      ? formatReasoningEffortLabel(row.value, row.value)
                      : row.value;
                return (
                  <div
                    key={row.field}
                    className="zf-waterfall-row"
                    title={row.source_detail}
                  >
                    <span className="zf-waterfall-label">{row.label}</span>
                    <span
                      className={`zf-waterfall-val ${
                        isRuntimeRow || isEffortRow || modelInfo?.isFriendly ? "" : "zf-mono"
                      }`.trim()}
                      title={modelInfo?.tooltip ?? row.value}
                      style={{ display: "inline-flex", alignItems: "center", gap: 4, minWidth: 0 }}
                    >
                      {isRuntimeRow &&
                        (concreteRt ? (
                          <RuntimeBrandIcon runtimeId={concreteRt} size={12} />
                        ) : (
                          <FollowRuntimeIcon size={12} />
                        ))}
                      {isModelRow && !isSessionFollow && row.value && (
                        <ModelBrandIcon
                          modelId={row.value}
                          modelName={modelInfo?.label}
                          size={12}
                        />
                      )}
                      <span className="zf-truncate">{displayVal}</span>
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

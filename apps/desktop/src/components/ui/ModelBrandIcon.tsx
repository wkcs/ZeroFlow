import { Link2 } from "lucide-react";
import baichuanIconUrl from "../../assets/models/baichuan.svg";
import claudeIconUrl from "../../assets/models/claude.svg";
import cohereIconUrl from "../../assets/models/cohere.svg";
import deepseekIconUrl from "../../assets/models/deepseek.svg";
import doubaoIconUrl from "../../assets/models/doubao.svg";
import geminiIconUrl from "../../assets/models/gemini.svg";
import gemmaIconUrl from "../../assets/models/gemma.svg";
import hunyuanIconUrl from "../../assets/models/hunyuan.svg";
import llamaIconUrl from "../../assets/models/llama.svg";
import minimaxIconUrl from "../../assets/models/minimax.svg";
import mistralIconUrl from "../../assets/models/mistral.svg";
import novaIconUrl from "../../assets/models/nova.svg";
import perplexityIconUrl from "../../assets/models/perplexity.svg";
import qwenIconUrl from "../../assets/models/qwen.svg";
import sparkIconUrl from "../../assets/models/spark.svg";
import stepfunIconUrl from "../../assets/models/stepfun.svg";
import wenxinIconUrl from "../../assets/models/wenxin.svg";
import { resolveModelBrand, type ModelBrandId } from "../../utils/runtimeDisplay";
import { RuntimeBrandIcon } from "./RuntimeBrandIcon";

export interface ModelBrandIconProps {
  /** 模型 ID（如 `claude-sonnet-4-6`、`gpt-5-codex`、`deepseek-r1`） */
  modelId?: string | null;
  /** 可选的模型友好名（当 ID 为代理别名时兜底匹配） */
  modelName?: string | null;
  size?: number;
  className?: string;
}

export interface FollowRuntimeIconProps {
  size?: number;
  className?: string;
  title?: string;
}

/** 独立官方彩色 SVG 资源映射（不含 currentColor，通过 <img> 渲染以隔离渐变 ID 冲突） */
const COLOR_MODEL_ICON_URLS: Partial<Record<ModelBrandId, string>> = {
  claude: claudeIconUrl,
  gemini: geminiIconUrl,
  gemma: gemmaIconUrl,
  deepseek: deepseekIconUrl,
  qwen: qwenIconUrl,
  minimax: minimaxIconUrl,
  llama: llamaIconUrl,
  mistral: mistralIconUrl,
  hunyuan: hunyuanIconUrl,
  doubao: doubaoIconUrl,
  stepfun: stepfunIconUrl,
  cohere: cohereIconUrl,
  nova: novaIconUrl,
  perplexity: perplexityIconUrl,
  spark: sparkIconUrl,
  baichuan: baichuanIconUrl,
  wenxin: wenxinIconUrl,
};

/**
 * 统一的「跟随会话 / 跟随默认」标识图标：
 * 当工作流节点或表单选项设置为跟随且运行时不确定时呈现。
 */
export function FollowRuntimeIcon({
  size = 14,
  className = "",
  title,
}: FollowRuntimeIconProps) {
  const cls = className
    ? `zf-follow-rt-icon ${className}`
    : "zf-follow-rt-icon";
  return (
    <span
      className={cls}
      title={title}
      aria-hidden={title ? undefined : "true"}
      style={{ display: "inline-flex", alignItems: "center", flexShrink: 0 }}
    >
      <Link2 size={size} strokeWidth={1.5} aria-hidden="true" />
    </span>
  );
}

/** 运行时品牌图标 + 单行截断名称（供 Select 选项、徽标与列表复用） */
export function RuntimeBrandLabel({
  runtimeId,
  label,
  size = 14,
  mono = false,
}: {
  runtimeId: string;
  label: string;
  size?: number;
  mono?: boolean;
}) {
  return (
    <span className="zf-brand-label">
      <RuntimeBrandIcon runtimeId={runtimeId} size={size} />
      <span className={`zf-brand-label-text ${mono ? "zf-mono" : ""}`.trim()}>
        {label}
      </span>
    </span>
  );
}

/** 模型品牌图标 + 单行截断名称（仅当模型名命中已知模型品牌时渲染图标，未匹配时不显示图标） */
export function ModelBrandLabel({
  modelId,
  modelName,
  label,
  size = 14,
  mono = false,
}: {
  modelId?: string | null;
  modelName?: string | null;
  label: string;
  size?: number;
  mono?: boolean;
}) {
  return (
    <span className="zf-brand-label">
      <ModelBrandIcon modelId={modelId} modelName={modelName ?? label} size={size} />
      <span className={`zf-brand-label-text ${mono ? "zf-mono" : ""}`.trim()}>
        {label}
      </span>
    </span>
  );
}

/** 跟随默认 / 跟随会话图标 + 单行截断名称 */
export function FollowRuntimeLabel({
  label,
  size = 13,
}: {
  label: string;
  size?: number;
}) {
  return (
    <span className="zf-brand-label">
      <FollowRuntimeIcon size={size} />
      <span className="zf-brand-label-text">{label}</span>
    </span>
  );
}

/**
 * 按模型名称/ID 精确匹配并渲染对应模型厂商的官方品牌图标。
 * - 严格按模型本身匹配，绝不回退运行时 Logo；
 * - 未匹配到任何已知模型家族时返回 `null`，不渲染占位图标；
 * - 有官方品牌色的模型使用正版彩色矢量 SVG，单色自适应品牌（OpenAI / Grok / GLM / MiMo / Kimi / Yi）使用内联 SVG 继承亮暗主题色。
 */
export function ModelBrandIcon({
  modelId,
  modelName,
  size = 14,
  className = "",
}: ModelBrandIconProps) {
  const brand: ModelBrandId | null = resolveModelBrand(modelId, modelName);
  if (!brand) return null;

  const baseClass = className
    ? `zf-model-brand-icon is-${brand} ${className}`
    : `zf-model-brand-icon is-${brand}`;

  const colorIconUrl = COLOR_MODEL_ICON_URLS[brand];
  if (colorIconUrl) {
    return (
      <img
        src={colorIconUrl}
        width={size}
        height={size}
        alt=""
        aria-hidden="true"
        className={baseClass}
        style={{ objectFit: "contain", flexShrink: 0, display: "block" }}
      />
    );
  }

  // OpenAI GPT / o1 / o3 / o4 / Codex — 官方原版结环图标（亮暗自适应）
  if (brand === "openai") {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        fillRule="evenodd"
        className={baseClass}
        aria-hidden="true"
      >
        <path d="M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z" />
      </svg>
    );
  }

  // xAI Grok — 官方原版斜切圆环标识（亮暗自适应）
  if (brand === "grok") {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        fillRule="evenodd"
        className={baseClass}
        aria-hidden="true"
      >
        <path d="M9.27 15.29l7.978-5.897c.391-.29.95-.177 1.137.272.98 2.369.542 5.215-1.41 7.169-1.951 1.954-4.667 2.382-7.149 1.406l-2.711 1.257c3.889 2.661 8.611 2.003 11.562-.953 2.341-2.344 3.066-5.539 2.388-8.42l.006.007c-.983-4.232.242-5.924 2.75-9.383.06-.082.12-.164.179-.248l-3.301 3.305v-.01L9.267 15.292M7.623 16.723c-2.792-2.67-2.31-6.801.071-9.184 1.761-1.763 4.647-2.483 7.166-1.425l2.705-1.25a7.808 7.808 0 00-1.829-1A8.975 8.975 0 005.984 5.83c-2.533 2.536-3.33 6.436-1.962 9.764 1.022 2.487-.653 4.246-2.34 6.022-.599.63-1.199 1.259-1.682 1.925l7.62-6.815" />
      </svg>
    );
  }

  // 智谱 GLM / Z.ai — 官方 Z 品牌标识（亮暗自适应）
  if (brand === "glm") {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        fillRule="evenodd"
        className={baseClass}
        aria-hidden="true"
      >
        <path d="M0.5 2H12.5L10.325 5H0.5V2ZM14.5 2H24L9.5 22H0L14.5 2ZM13.675 19H23.5V22H11.5L13.675 19Z" />
      </svg>
    );
  }

  // 小米 MiMo — 官方原版 xiaomi MiMo 标识（亮暗自适应）
  if (brand === "mimo") {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        fillRule="evenodd"
        className={baseClass}
        aria-hidden="true"
      >
        <path d="M.958 15.936a.459.459 0 01.459.44v2.729a.46.46 0 01-.918 0v-2.729a.459.459 0 01.459-.44zm4.814-2.035a.46.46 0 01.553.45v4.754a.458.458 0 11-.918 0V15.48L3.74 17.202a.462.462 0 01-.655.016.462.462 0 01-.065-.082L.628 14.67a.459.459 0 01.658-.637l2.124 2.187 2.127-2.188a.46.46 0 01.235-.13zm2.068.004a.46.46 0 01.458.445v4.755a.46.46 0 01-.458.458.459.459 0 01-.458-.458V14.35a.459.459 0 01.458-.445zm1.973 2.014a.46.46 0 01.46.457v2.729a.46.46 0 01-.784.324.46.46 0 01-.134-.324v-2.729a.46.46 0 01.458-.458zm.002-2.045a.458.458 0 01.328.157l2.127 2.19 2.125-2.19a.459.459 0 01.784.318v4.756a.46.46 0 01-.455.458.46.46 0 01-.458-.458V15.48l-1.667 1.723a.46.46 0 01-.65.008l-.005-.005c0-.002-.002-.002-.004-.003l-2.455-2.534a.46.46 0 01-.008-.667.461.461 0 01.338-.128zm6.797 1.206a.46.46 0 01.53.651A1.966 1.966 0 0019.81 18.4a.462.462 0 01.623.18.46.46 0 01-.181.624 2.863 2.863 0 01-1.38.353l-.142-.004a2.88 2.88 0 01-2.393-4.263.461.461 0 01.274-.21zm.864-.931a2.884 2.884 0 013.915 3.914.46.46 0 01-.402.24l-.057-.004a.458.458 0 01-.164-.055.46.46 0 01-.182-.622 1.967 1.967 0 00-2.669-2.67.459.459 0 11-.441-.803zM9.59 6.368c1.481 0 1.696 1.202 1.696 1.654v2.648h-.917v-.432c-.26.346-.792.535-1.36.535-.133 0-1.289-.03-1.384-1.136-.082-.932.675-1.61 2.053-1.61h.691c0-.563-.367-.886-.983-.886-.44.013-.864.174-1.2.458l-.36-.664c.484-.379 1.012-.567 1.764-.567zm4.427.1c1.263 0 2.082.97 2.083 2.15 0 1.181-.824 2.154-2.083 2.154-1.26 0-2.084-.972-2.084-2.152 0-1.18.82-2.153 2.084-2.153zm6.801.015c.68 0 1.202.465 1.197 1.548v2.642H21.1V8.29c0-.312-.002-.98-.63-.98s-.628.667-.628.838v2.524h-.89V8.148c0-.17-.001-.838-.63-.838-.628 0-.628.668-.628.98v2.383h-.917v-4.03h.917V7a1.22 1.22 0 01.947-.516c.398 0 .76.193.982.686a1.321 1.321 0 011.195-.686zm-18.093.872l1.457-1.772H5.32L3.311 8.07l2.14 2.602H4.24L2.725 8.796 1.21 10.672H0L2.138 8.07.13 5.583h1.138l1.458 1.772zm4.149 3.317h-.916V6.644h.916v4.028zm16.99 0h-.916V6.644h.916v4.028zM9.925 8.71c-1.055 0-1.359.412-1.326.742.032.329.324.537.757.537a1.013 1.013 0 001.014-.968l.002-.31h-.447zM14.018 7.3c-.663 0-1.184.487-1.184 1.32 0 .832.52 1.32 1.184 1.32.662 0 1.182-.49 1.182-1.32 0-.832-.52-1.32-1.182-1.32zM6.417 5.001a.568.568 0 01.587.582.588.588 0 01-1.175 0A.57.57 0 016.417 5zm16.991 0a.57.57 0 01.592.582.588.588 0 01-1.174 0 .57.57 0 01.357-.542.572.572 0 01.225-.04z" />
      </svg>
    );
  }

  // 月之暗面 Kimi — 官方原版 K + #1783FF 标志蓝点（主体亮暗自适应）
  if (brand === "kimi") {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        className={baseClass}
        aria-hidden="true"
      >
        <path
          d="M21.846 0a1.923 1.923 0 110 3.846H20.15a.226.226 0 01-.227-.226V1.923C19.923.861 20.784 0 21.846 0z"
          fill="#1783FF"
        />
        <path
          d="M11.065 11.199l7.257-7.2c.137-.136.06-.41-.116-.41H14.3a.164.164 0 00-.117.051l-7.82 7.756c-.122.12-.302.013-.302-.179V3.82c0-.127-.083-.23-.185-.23H3.186c-.103 0-.186.103-.186.23V19.77c0 .128.083.23.186.23h2.69c.103 0 .186-.102.186-.23v-3.25c0-.069.025-.135.069-.178l2.424-2.406a.158.158 0 01.205-.023l6.484 4.772a7.677 7.677 0 003.453 1.283c.108.012.2-.095.2-.23v-3.06c0-.117-.07-.212-.164-.227a5.028 5.028 0 01-2.027-.807l-5.613-4.064c-.117-.078-.132-.279-.028-.381z"
          fill="currentColor"
        />
      </svg>
    );
  }

  // 零一万物 Yi — 官方原版 Yi + #00FF25 标志绿点（主体亮暗自适应）
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="currentColor"
      fillRule="evenodd"
      className={baseClass}
      aria-hidden="true"
    >
      <path d="M18.62 13.927c.611 0 1.107.505 1.107 1.128v5.817c0 .623-.496 1.128-1.108 1.128a1.118 1.118 0 01-1.108-1.128v-5.817c0-.623.496-1.128 1.108-1.128zM16.59 3.052a1.094 1.094 0 011.562-.129c.466.404.522 1.116.126 1.59l-5.938 7.111v9.147c0 .624-.496 1.129-1.108 1.129a1.118 1.118 0 01-1.108-1.129v-9.477l.003-.088.01-.087c.015-.232.102-.462.261-.654l6.192-7.413zM2.906 2.256a1.094 1.094 0 011.559.157l4.387 5.45a1.142 1.142 0 01-.155 1.587 1.094 1.094 0 01-1.559-.157l-4.387-5.45a1.144 1.144 0 01.06-1.498l.095-.09z" />
      <ellipse cx="20.146" cy="10.692" fill="#00FF25" rx="1.354" ry="1.379" />
    </svg>
  );
}

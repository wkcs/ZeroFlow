import type { ModelDescriptor, RuntimeView } from "../../types";
import {
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../../utils/runtimeDisplay";
import {
  FollowRuntimeLabel,
  ModelBrandLabel,
  RuntimeBrandLabel,
} from "./ModelBrandIcon";
import type { SelectOption } from "./Select";

/** 构造带运行时品牌图标与跟随图标的 Select 选项列表 */
export function buildRuntimeSelectOptions(params: {
  runtimes: readonly RuntimeView[];
  emptyLabel?: string;
  filter?: (rt: RuntimeView) => boolean;
  getLabel?: (rt: RuntimeView) => string;
  isDisabled?: (rt: RuntimeView) => boolean;
  iconSize?: number;
}): SelectOption[] {
  const { runtimes, emptyLabel, filter, getLabel, isDisabled, iconSize = 14 } = params;
  const list: SelectOption[] = [];
  if (emptyLabel !== undefined) {
    list.push({
      value: "",
      label: <FollowRuntimeLabel label={emptyLabel} size={Math.max(12, iconSize - 1)} />,
      textLabel: emptyLabel,
    });
  }
  const filtered = filter ? runtimes.filter(filter) : runtimes;
  for (const rt of filtered) {
    const text = getLabel
      ? getLabel(rt)
      : resolveRuntimeDisplayName(runtimes, rt.runtime_id);
    list.push({
      value: rt.runtime_id,
      disabled: isDisabled ? isDisabled(rt) : undefined,
      label: <RuntimeBrandLabel runtimeId={rt.runtime_id} label={text} size={iconSize} />,
      textLabel: text,
    });
  }
  return list;
}

/** 构造带模型品牌图标的 Select 选项列表（仅命中已知模型品牌时展示图标，未匹配不显示） */
export function buildModelSelectOptions(params: {
  models: readonly ModelDescriptor[];
  emptyLabel?: string;
  emptyIcon?: boolean;
  currentValue?: string;
  runtimeConfigs?: readonly RuntimeView[];
  runtimeId?: string | null;
  iconSize?: number;
}): SelectOption[] {
  const {
    models,
    emptyLabel,
    emptyIcon = true,
    currentValue,
    runtimeConfigs,
    runtimeId,
    iconSize = 14,
  } = params;
  const list: SelectOption[] = [];
  if (emptyLabel !== undefined) {
    list.push({
      value: "",
      label: emptyIcon ? (
        <FollowRuntimeLabel label={emptyLabel} size={Math.max(12, iconSize - 1)} />
      ) : (
        emptyLabel
      ),
      textLabel: emptyLabel,
    });
  }
  if (currentValue && !models.some((m) => m.id === currentValue)) {
    const info = runtimeConfigs
      ? resolveModelDisplayInfo(runtimeConfigs, runtimeId, currentValue)
      : { label: currentValue, isFriendly: false };
    list.push({
      value: currentValue,
      label: (
        <ModelBrandLabel
          modelId={currentValue}
          modelName={info.label}
          label={info.label}
          size={iconSize}
          mono={!info.isFriendly}
        />
      ),
      textLabel: info.label,
    });
  }
  for (const m of models) {
    const info = runtimeConfigs
      ? resolveModelDisplayInfo(runtimeConfigs, runtimeId, m.id)
      : { label: m.display_name || m.id, isFriendly: Boolean(m.display_name) };
    list.push({
      value: m.id,
      label: (
        <ModelBrandLabel
          modelId={m.id}
          modelName={info.label}
          label={info.label}
          size={iconSize}
          mono={!info.isFriendly}
        />
      ),
      textLabel: info.label,
    });
  }
  return list;
}

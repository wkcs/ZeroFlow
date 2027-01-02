import type { ArtifactPreviewMode } from "../artifacts/ArtifactPreview";

export type ContentBrowserTabKind =
  | "canvas"
  | "trace"
  | "artifacts"
  | "artifact"
  | "diff"
  | "files"
  | "file"
  | "terminal"
  | "plugin"
  | "newtab";

export interface ContentBrowserTab {
  id: string;
  kind: ContentBrowserTabKind;
  title: string;
  /** 可选徽章计数（如交付件总数） */
  count?: number;
  /** trace 标签字段（一条轨迹对应一个独立标签页） */
  nodeKey?: string;
  /** artifact 标签字段 */
  artifactKey?: string;
  version?: number;
  initialMode?: ArtifactPreviewMode;
  /** file 标签字段 */
  filePath?: string;
  relPath?: string;
  /** terminal 标签字段 */
  sessionId?: string;
  /** plugin 扩展抽屉标签字段 */
  pluginName?: string;
  pluginSlotId?: string;
}

/** 创建默认打开的内容浏览器标签（默认仅打开画布，其余按需自行打开） */
export function createDefaultBrowserTabs(): ContentBrowserTab[] {
  return [{ id: "core:canvas", kind: "canvas", title: "画布" }];
}

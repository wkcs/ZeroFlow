import type { ArtifactPreviewMode } from "../artifacts/ArtifactPreview";

export type ContentBrowserTabKind =
  | "canvas"
  | "trace"
  | "artifacts"
  | "artifact"
  | "files"
  | "file"
  | "terminal"
  | "newtab";

export interface ContentBrowserTab {
  id: string;
  kind: ContentBrowserTabKind;
  title: string;
  /** 可选徽章计数（如交付件总数） */
  count?: number;
  /** artifact 标签字段 */
  artifactKey?: string;
  version?: number;
  initialMode?: ArtifactPreviewMode;
  /** file 标签字段 */
  filePath?: string;
  relPath?: string;
  /** terminal 标签字段 */
  sessionId?: string;
}

/** 创建默认打开的 5 个核心内容浏览器标签（不含冗余的文档标签） */
export function createDefaultBrowserTabs(flowId: string, artifactCount = 0): ContentBrowserTab[] {
  return [
    { id: "core:canvas", kind: "canvas", title: "画布" },
    { id: "core:trace", kind: "trace", title: "轨迹" },
    { id: "core:artifacts", kind: "artifacts", title: "交付件", count: artifactCount },
    { id: "core:files", kind: "files", title: "文件" },
    { id: "core:terminal", kind: "terminal", title: "终端", sessionId: `term:${flowId}:1` },
  ];
}

/**
 * 跨平台操作系统检测与路径语义抽象层。
 * 运行时优先使用 Tauri hostInfo 校准结果，其次读取浏览器 userAgentData / platform / userAgent。
 */

export type PlatformOS = "macos" | "windows" | "linux";

let platformOverride: PlatformOS | null = null;

function normalizePlatformToken(raw: string): PlatformOS | null {
  const s = raw.trim().toLowerCase();
  if (!s) return null;
  if (s.includes("mac") || s.includes("darwin") || s.includes("osx")) return "macos";
  if (s.includes("win")) return "windows";
  if (s.includes("linux") || s.includes("unix") || s.includes("bsd")) return "linux";
  return null;
}

/** 探测当前前端运行所在的操作系统。 */
export function detectPlatformOS(): PlatformOS {
  if (typeof navigator !== "undefined") {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
    const uaPlatform = nav.userAgentData?.platform ?? "";
    const matchedUaData = normalizePlatformToken(uaPlatform);
    if (matchedUaData) return matchedUaData;

    const matchedPlatform = normalizePlatformToken(nav.platform ?? "");
    if (matchedPlatform) return matchedPlatform;

    const matchedUa = normalizePlatformToken(nav.userAgent ?? "");
    if (matchedUa) return matchedUa;
  }
  return "macos";
}

/** 获取当前生效的操作系统（含宿主校准覆盖值）。 */
export function getPlatformOS(): PlatformOS {
  return platformOverride ?? detectPlatformOS();
}

/** 使用后端 hostInfo 返回的真实 OS 标识进行校准。 */
export function setPlatformOSOverride(rawOs: string | null | undefined): PlatformOS {
  if (!rawOs) return getPlatformOS();
  const normalized = normalizePlatformToken(rawOs);
  if (normalized) {
    platformOverride = normalized;
    syncDocumentOSDataset();
  }
  return getPlatformOS();
}

/** 是否为 macOS 平台。 */
export function isMacOS(os: PlatformOS = getPlatformOS()): boolean {
  return os === "macos";
}

/** 将当前平台同步到 `document.documentElement.dataset.os`，供 CSS 样式差异化使用。 */
export function syncDocumentOSDataset(): void {
  if (typeof document === "undefined") return;
  document.documentElement.dataset.os = getPlatformOS();
}

/** 根据当前平台与远程状态返回自然的仓库路径示例占位符。 */
export function getLocalProjectPathPlaceholder(
  isRemote = false,
  os: PlatformOS = getPlatformOS()
): string {
  if (isRemote) return "/home/user/projects/demo";
  switch (os) {
    case "windows":
      return "C:\\projects\\demo";
    case "macos":
      return "~/projects/demo";
    default:
      return "/home/user/projects/demo";
  }
}

/** 根据当前平台返回预览模式下的示例根目录。 */
export function getSampleProjectsRoot(os: PlatformOS = getPlatformOS()): string {
  switch (os) {
    case "windows":
      return "C:\\projects";
    case "macos":
      return "/Users/developer/projects";
    default:
      return "/home/developer/projects";
  }
}

/** 根据当前平台返回预览模式下的示例用户主目录。 */
export function getSampleHomeDir(os: PlatformOS = getPlatformOS()): string {
  switch (os) {
    case "windows":
      return "C:\\Users\\developer";
    case "macos":
      return "/Users/developer";
    default:
      return "/home/developer";
  }
}

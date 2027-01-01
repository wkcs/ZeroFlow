import { save } from "@tauri-apps/plugin-dialog";
import { api, isTauriEnv } from "../api";

export interface CanvasImageExportOptions {
  /** 包含 React Flow 画布的容器元素 */
  container: HTMLElement | null;
  /** 导出文件名（不含扩展名），默认 workflow-canvas */
  fileName?: string;
  /** 导出倍率，默认 2（高分辨率），超出画布尺寸上限时自动收敛 */
  scale?: number;
  /** 内容四周留白（逻辑像素），默认 48 */
  padding?: number;
}

export interface CanvasImageExportResult {
  /** 是否已写入文件（桌面端保存对话框中取消时为 false） */
  saved: boolean;
  /** 桌面端实际保存路径 */
  path?: string;
}

const SVG_NS = "http://www.w3.org/2000/svg";

/** 克隆画布 DOM 时需内联的计算样式属性白名单（覆盖节点卡片、徽章、端口与边的视觉） */
const INLINE_STYLE_PROPERTIES: string[] = [
  "display",
  "position",
  "top",
  "right",
  "bottom",
  "left",
  "z-index",
  "width",
  "height",
  "min-width",
  "min-height",
  "max-width",
  "max-height",
  "margin-top",
  "margin-right",
  "margin-bottom",
  "margin-left",
  "padding-top",
  "padding-right",
  "padding-bottom",
  "padding-left",
  "border-top-width",
  "border-right-width",
  "border-bottom-width",
  "border-left-width",
  "border-top-style",
  "border-right-style",
  "border-bottom-style",
  "border-left-style",
  "border-top-color",
  "border-right-color",
  "border-bottom-color",
  "border-left-color",
  "border-top-left-radius",
  "border-top-right-radius",
  "border-bottom-right-radius",
  "border-bottom-left-radius",
  "background-color",
  "background-image",
  "background-size",
  "background-position",
  "background-repeat",
  "color",
  "font-family",
  "font-size",
  "font-weight",
  "font-style",
  "font-variant-numeric",
  "line-height",
  "letter-spacing",
  "text-align",
  "text-transform",
  "text-decoration-line",
  "white-space",
  "text-overflow",
  "word-break",
  "overflow-wrap",
  "overflow-x",
  "overflow-y",
  "box-sizing",
  "opacity",
  "visibility",
  "flex-direction",
  "flex-wrap",
  "flex-grow",
  "flex-shrink",
  "flex-basis",
  "align-items",
  "align-self",
  "align-content",
  "justify-content",
  "justify-items",
  "gap",
  "row-gap",
  "column-gap",
  "order",
  "box-shadow",
  "transform",
  "transform-origin",
  "vertical-align",
  "fill",
  "fill-opacity",
  "fill-rule",
  "stroke",
  "stroke-width",
  "stroke-dasharray",
  "stroke-dashoffset",
  "stroke-linecap",
  "stroke-linejoin",
  "stroke-miterlimit",
  "stroke-opacity",
];

interface FlowNodeBox {
  el: HTMLElement;
  x: number;
  y: number;
  w: number;
  h: number;
}

/** 读取节点在画布逻辑坐标系中的位置（React Flow 通过 transform translate 定位节点） */
function readTransformOffset(el: Element): { x: number; y: number } {
  const transform = getComputedStyle(el).transform;
  if (!transform || transform === "none") return { x: 0, y: 0 };
  try {
    const matrix = new DOMMatrixReadOnly(transform);
    return { x: matrix.m41, y: matrix.m42 };
  } catch {
    return { x: 0, y: 0 };
  }
}

function isOpaqueColor(value: string): boolean {
  const v = value.trim().toLowerCase();
  if (!v || v === "transparent") return false;
  const match = v.match(/^rgba?\(([^)]+)\)$/);
  if (match) {
    const parts = match[1].split(/[,/\s]+/).filter(Boolean);
    if (parts.length >= 4) {
      const alpha = Number.parseFloat(parts[3]);
      return Number.isFinite(alpha) ? alpha > 0 : true;
    }
  }
  return true;
}

/** 解析导出图片的背景色：优先画布本体（.react-flow）背景，再回退到宿主容器与主题表面令牌 */
function resolveCanvasBackground(container: HTMLElement, flowRoot: HTMLElement): string {
  const candidates = [
    getComputedStyle(flowRoot).backgroundColor,
    getComputedStyle(container).backgroundColor,
    getComputedStyle(document.documentElement).getPropertyValue("--zf-bg-inset"),
    getComputedStyle(document.body).backgroundColor,
  ];
  for (const candidate of candidates) {
    if (candidate && isOpaqueColor(candidate)) return candidate.trim();
  }
  return "#ffffff";
}

/** 判断元素的所有子项是否原本就排在同一行（用于 wrap 容器判断） */
function isSingleLineChildren(el: Element): boolean {
  const children = Array.from(el.children) as HTMLElement[];
  if (children.length < 2) return false;
  const firstTop = children[0].offsetTop;
  return children.every((child) => Math.abs(child.offsetTop - firstTop) <= 1);
}

/** 判断元素是否为单行纯文本（无元素子节点且实际高度仅占一行） */
function isSingleLinePlainText(el: Element): boolean {
  if (el.children.length > 0) return false;
  if (!el.textContent || !el.textContent.trim()) return false;
  const computed = getComputedStyle(el);
  if (computed.whiteSpace === "nowrap" || computed.whiteSpace === "pre") return false;
  const lineHeight = Number.parseFloat(computed.lineHeight);
  const fontSize = Number.parseFloat(computed.fontSize) || 12;
  const effectiveLineHeight = Number.isFinite(lineHeight) ? lineHeight : fontSize * 1.4;
  const padY =
    (Number.parseFloat(computed.paddingTop) || 0) + (Number.parseFloat(computed.paddingBottom) || 0);
  const borderY =
    (Number.parseFloat(computed.borderTopWidth) || 0) +
    (Number.parseFloat(computed.borderBottomWidth) || 0);
  const contentHeight = (el as HTMLElement).clientHeight - padY - borderY;
  return contentHeight > 0 && contentHeight <= effectiveLineHeight * 1.5;
}

/** 计算连线标签层（EdgeLabelRenderer）在逻辑坐标系中的包围范围 */
function collectEdgeLabelBounds(
  viewport: HTMLElement
): { minX: number; minY: number; maxX: number; maxY: number } | null {
  const labelRoot = viewport.querySelector<HTMLElement>(".react-flow__edgelabel-renderer");
  if (!labelRoot) return null;
  const viewportRect = viewport.getBoundingClientRect();
  const zoom = viewport.offsetWidth > 0 ? viewportRect.width / viewport.offsetWidth : 1;
  if (!Number.isFinite(zoom) || zoom <= 0) return null;
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  labelRoot.querySelectorAll<HTMLElement>(".zf-studio-edge-overlay").forEach((el) => {
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    minX = Math.min(minX, (rect.left - viewportRect.left) / zoom);
    minY = Math.min(minY, (rect.top - viewportRect.top) / zoom);
    maxX = Math.max(maxX, (rect.right - viewportRect.left) / zoom);
    maxY = Math.max(maxY, (rect.bottom - viewportRect.top) / zoom);
  });
  if (!Number.isFinite(minX)) return null;
  return { minX, minY, maxX, maxY };
}

function inlineElementTree(source: Element, target: Element) {
  const computed = getComputedStyle(source);
  const style = (target as HTMLElement | SVGElement).style;
  if (style) {
    for (const prop of INLINE_STYLE_PROPERTIES) {
      const value = computed.getPropertyValue(prop);
      if (value) style.setProperty(prop, value);
    }
    // 导出图片中不应出现滚动容器：把 auto/scroll 收敛为 hidden，避免滚动条轨道伪影
    for (const prop of ["overflow-x", "overflow-y"]) {
      const value = computed.getPropertyValue(prop);
      if (value === "auto" || value === "scroll") style.setProperty(prop, "hidden");
    }
    // 超长文本自动滚动元素的滚动偏移不会随克隆复制，恢复为标准省略号文本
    if (source.classList.contains("zf-ellipsis-scrolling")) {
      style.setProperty("overflow-x", "hidden");
      style.setProperty("text-overflow", "ellipsis");
    }
    // 原本单行排布的 wrap 弹性容器在克隆再布局时可能因亚像素/字体差异临界换行，强制不换行保持原貌
    if (
      computed.getPropertyValue("flex-wrap") === "wrap" &&
      isSingleLineChildren(source)
    ) {
      style.setProperty("flex-wrap", "nowrap");
    }
    // 单行纯文本在 WebKit 与 Chrome 字体度量略有差异时可能被挤成两行，强制不换行
    if (isSingleLinePlainText(source)) {
      style.setProperty("white-space", "nowrap");
    }
    // 源中未发生截断的单行省略号文本在克隆中放宽为内容宽度，避免字体度量差异导致误截断
    // （必须附带 nowrap 条件，排除卡片等自身有固定宽度且 text-overflow 继承为 ellipsis 的容器）
    const sourceWidth = (source as HTMLElement).scrollWidth;
    const sourceClientWidth = (source as HTMLElement).clientWidth;
    const whiteSpace = computed.getPropertyValue("white-space");
    if (
      typeof sourceWidth === "number" &&
      typeof sourceClientWidth === "number" &&
      computed.getPropertyValue("text-overflow") === "ellipsis" &&
      computed.getPropertyValue("overflow-x") === "hidden" &&
      (whiteSpace === "nowrap" || whiteSpace === "pre") &&
      sourceWidth <= sourceClientWidth + 1
    ) {
      style.setProperty("width", "max-content");
      style.setProperty("max-width", "none");
      style.setProperty("flex-shrink", "0");
    }
  }
  const srcChildren = source.children;
  const dstChildren = target.children;
  const count = Math.min(srcChildren.length, dstChildren.length);
  for (let i = 0; i < count; i += 1) {
    inlineElementTree(srcChildren[i], dstChildren[i]);
  }
}

/** 克隆元素并把整棵子树的最终计算样式内联到 style 属性上，脱离原样式表也能还原外观 */
function cloneWithInlineStyles<T extends Element>(source: T): T {
  const clone = source.cloneNode(true) as T;
  inlineElementTree(source, clone);
  return clone;
}

function sanitizeFileName(raw?: string): string {
  const cleaned = (raw ?? "")
    .trim()
    .replace(/[\\/:*?"<>|\s]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned || "workflow-canvas";
}

function loadImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.decoding = "sync";
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("画布图片渲染失败"));
    img.src = url;
  });
}

/** 将 SVG 文本转为 base64 data URL（UTF-8 安全） */
function svgXmlToDataUrl(xml: string): string {
  const utf8 = new TextEncoder().encode(xml);
  const CHUNK = 0x8000;
  let binary = "";
  for (let i = 0; i < utf8.length; i += CHUNK) {
    binary += String.fromCharCode(...utf8.subarray(i, i + CHUNK));
  }
  return `data:image/svg+xml;base64,${btoa(binary)}`;
}

async function blobToHex(blob: Blob): Promise<string> {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  const CHUNK = 0x2000;
  let hex = "";
  for (let i = 0; i < bytes.length; i += CHUNK) {
    const slice = bytes.subarray(i, i + CHUNK);
    let part = "";
    for (let j = 0; j < slice.length; j += 1) {
      part += slice[j].toString(16).padStart(2, "0");
    }
    hex += part;
  }
  return hex;
}

function triggerBrowserDownload(blob: Blob, fileName: string) {
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = fileName;
  document.body.appendChild(link);
  link.click();
  link.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 4000);
}

/**
 * 导出 React Flow 画布为 PNG 图片。
 * 覆盖当前作用域内的全部节点、连线与连线标签，不受当前缩放/平移后的视口裁剪影响；
 * 桌面端弹出保存对话框写入指定路径，浏览器预览模式直接触发下载。
 */
export async function exportFlowCanvasImage(
  options: CanvasImageExportOptions
): Promise<CanvasImageExportResult> {
  const { container } = options;
  if (!container) {
    throw new Error("画布尚未挂载完成");
  }
  const flowRoot = container.querySelector<HTMLElement>(".react-flow");
  if (!flowRoot) {
    throw new Error("未找到可导出的画布");
  }
  const viewport = flowRoot.querySelector<HTMLElement>(".react-flow__viewport");
  if (!viewport) {
    throw new Error("未找到画布视口");
  }

  // 1. 收集可见节点及其逻辑坐标边界
  const nodeEls = Array.from(
    viewport.querySelectorAll<HTMLElement>(".react-flow__nodes > .react-flow__node")
  );
  const boxes: FlowNodeBox[] = [];
  for (const el of nodeEls) {
    const computed = getComputedStyle(el);
    if (computed.display === "none" || computed.visibility === "hidden") continue;
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    if (w <= 0 || h <= 0) continue;
    const { x, y } = readTransformOffset(el);
    boxes.push({ el, x, y, w, h });
  }
  if (boxes.length === 0) {
    throw new Error("当前画布没有可导出的节点");
  }

  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const box of boxes) {
    minX = Math.min(minX, box.x);
    minY = Math.min(minY, box.y);
    maxX = Math.max(maxX, box.x + box.w);
    maxY = Math.max(maxY, box.y + box.h);
  }
  // 把回环连线可能超出节点包围盒的部分也纳入导出范围
  viewport
    .querySelectorAll<SVGGraphicsElement>(".react-flow__edges .react-flow__edge")
    .forEach((group) => {
      try {
        const bbox = group.getBBox();
        if (bbox && bbox.width > 0 && bbox.height > 0) {
          minX = Math.min(minX, bbox.x);
          minY = Math.min(minY, bbox.y);
          maxX = Math.max(maxX, bbox.x + bbox.width);
          maxY = Math.max(maxY, bbox.y + bbox.height);
        }
      } catch {
        // 忽略不可测量的边
      }
    });
  // 连线标签（条件/回环标签等）可能超出节点与连线包围盒，一并纳入导出范围
  const labelBounds = collectEdgeLabelBounds(viewport);
  if (labelBounds) {
    minX = Math.min(minX, labelBounds.minX);
    minY = Math.min(minY, labelBounds.minY);
    maxX = Math.max(maxX, labelBounds.maxX);
    maxY = Math.max(maxY, labelBounds.maxY);
  }

  const padding = Math.max(0, options.padding ?? 48);
  const offsetX = minX - padding;
  const offsetY = minY - padding;
  const width = Math.max(1, Math.ceil(maxX - minX + padding * 2));
  const height = Math.max(1, Math.ceil(maxY - minY + padding * 2));

  // 2. 组装导出根节点（以导出图片像素为坐标系）
  const flowStyle = getComputedStyle(flowRoot);
  const bgColor = resolveCanvasBackground(container, flowRoot);
  const fontFamily = flowStyle.fontFamily || getComputedStyle(document.body).fontFamily;
  const textColor = flowStyle.color || "inherit";
  const root = document.createElement("div");
  root.style.cssText = [
    "position:relative",
    `width:${width}px`,
    `height:${height}px`,
    "overflow:hidden",
    `background-color:${bgColor}`,
    `color:${textColor}`,
    `font-family:${fontFamily}`,
    "-webkit-font-smoothing:antialiased",
  ].join(";");

  // 连线层：通过 viewBox 把逻辑坐标映射到导出区域，保持边与箭头不变形
  const globalMarkerDefs = document.querySelector<SVGDefsElement>(
    'svg[data-zf-edge-markers="true"] > defs'
  );
  const cloneResolvedMarkerDefs = (): SVGDefsElement | null => {
    if (!globalMarkerDefs) return null;
    const clonedDefs = globalMarkerDefs.cloneNode(true) as SVGDefsElement;
    const srcPaths = globalMarkerDefs.querySelectorAll("path");
    const dstPaths = clonedDefs.querySelectorAll("path");
    const count = Math.min(srcPaths.length, dstPaths.length);
    for (let i = 0; i < count; i += 1) {
      const computed = getComputedStyle(srcPaths[i]);
      const stroke = computed.getPropertyValue("stroke");
      if (stroke) dstPaths[i].setAttribute("stroke", stroke);
    }
    return clonedDefs;
  };
  const edgesRoot = viewport.querySelector<HTMLElement>(".react-flow__edges");
  if (edgesRoot) {
    const clonedEdges = cloneWithInlineStyles(edgesRoot);
    clonedEdges.style.position = "absolute";
    clonedEdges.style.left = "0";
    clonedEdges.style.top = "0";
    clonedEdges.style.width = `${width}px`;
    clonedEdges.style.height = `${height}px`;
    clonedEdges.style.transform = "none";
    clonedEdges.querySelectorAll<SVGSVGElement>("svg").forEach((svgEl) => {
      svgEl.style.position = "absolute";
      svgEl.style.left = "0";
      svgEl.style.top = "0";
      svgEl.style.maxWidth = "none";
      if (svgEl.querySelector(".react-flow__edge")) {
        svgEl.setAttribute("viewBox", `${offsetX} ${offsetY} ${width} ${height}`);
        svgEl.style.width = `${width}px`;
        svgEl.style.height = `${height}px`;
        const resolvedDefs = cloneResolvedMarkerDefs();
        if (resolvedDefs) {
          svgEl.prepend(resolvedDefs);
        }
      }
    });
    root.appendChild(clonedEdges);
  }

  // 连线标签层：逻辑坐标整体平移至导出坐标，并移除仅用于编辑的“插入节点”加号按钮
  const labelRoot = viewport.querySelector<HTMLElement>(".react-flow__edgelabel-renderer");
  if (labelRoot) {
    const clonedLabels = cloneWithInlineStyles(labelRoot);
    clonedLabels.querySelectorAll(".zf-studio-edge-insert-btn").forEach((btn) => btn.remove());
    clonedLabels.style.position = "absolute";
    clonedLabels.style.left = "0";
    clonedLabels.style.top = "0";
    clonedLabels.style.width = `${width}px`;
    clonedLabels.style.height = `${height}px`;
    clonedLabels.style.transform = `translate(${-offsetX}px, ${-offsetY}px)`;
    root.appendChild(clonedLabels);
  }

  // 节点层：按节点逻辑坐标平移到导出坐标
  for (const box of boxes) {
    const clonedNode = cloneWithInlineStyles(box.el);
    clonedNode.style.transform = `translate(${box.x - offsetX}px, ${box.y - offsetY}px)`;
    root.appendChild(clonedNode);
  }

  // 3. 用 SVG foreignObject 载体把 DOM 渲染成图片
  const baseScale = Math.max(1, options.scale ?? 2);
  const MAX_DIMENSION = 8192;
  const MAX_AREA = 32_000_000;
  let scale = Math.min(baseScale, MAX_DIMENSION / width, MAX_DIMENSION / height);
  if (width * height * scale * scale > MAX_AREA) {
    scale = Math.sqrt(MAX_AREA / (width * height));
  }
  scale = Math.max(1, scale);

  const outputWidth = Math.max(1, Math.round(width * scale));
  const outputHeight = Math.max(1, Math.round(height * scale));
  // 不在 SVG viewBox 上做缩放：WebKit（Tauri macOS WKWebView）不会把 foreignObject 内的 HTML 按 viewBox 缩放，
  // 会导致导出内容挤在左上角且只剩 1x。改为在 foreignObject 外部 1:1 渲染，用 CSS transform 放大内容层。
  const exportRatio = outputWidth / width;
  root.style.transformOrigin = "0 0";
  root.style.transform = `scale(${exportRatio})`;

  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("width", String(outputWidth));
  svg.setAttribute("height", String(outputHeight));
  svg.setAttribute("viewBox", `0 0 ${outputWidth} ${outputHeight}`);
  const foreignObject = document.createElementNS(SVG_NS, "foreignObject");
  foreignObject.setAttribute("x", "0");
  foreignObject.setAttribute("y", "0");
  foreignObject.setAttribute("width", String(outputWidth));
  foreignObject.setAttribute("height", String(outputHeight));
  foreignObject.appendChild(root);
  svg.appendChild(foreignObject);

  const xml = new XMLSerializer().serializeToString(svg);
  // 使用 data URL 而非 blob URL：避免 chrome 将含 foreignObject 的图片标记为跨源画布而禁止导出
  const svgUrl = svgXmlToDataUrl(xml);
  const image = await loadImage(svgUrl);

  const canvas = document.createElement("canvas");
  canvas.width = outputWidth;
  canvas.height = outputHeight;
  const ctx = canvas.getContext("2d");
  if (!ctx) {
    throw new Error("当前环境不支持 Canvas 2D 导出");
  }
  ctx.fillStyle = bgColor;
  ctx.fillRect(0, 0, outputWidth, outputHeight);
  ctx.imageSmoothingEnabled = true;
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(image, 0, 0, outputWidth, outputHeight);

  const pngBlob = await new Promise<Blob>((resolve, reject) => {
    canvas.toBlob((result) => {
      if (result) resolve(result);
      else reject(new Error("生成 PNG 图片失败"));
    }, "image/png");
  });

  // 4. 保存：桌面端走保存对话框 + 本地写入，浏览器预览直接触发下载
  const baseName = sanitizeFileName(options.fileName);
  if (isTauriEnv()) {
    const targetPath = await save({
      title: "导出画布图片",
      defaultPath: `${baseName}.png`,
      filters: [{ name: "PNG 图片", extensions: ["png"] }],
    });
    if (!targetPath) return { saved: false };
    const dataHex = await blobToHex(pngBlob);
    const savedPath = await api.saveExportImage(targetPath, dataHex);
    return { saved: true, path: savedPath };
  }
  triggerBrowserDownload(pngBlob, `${baseName}.png`);
  return { saved: true };
}

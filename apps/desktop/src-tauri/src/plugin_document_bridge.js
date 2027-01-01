// 受控 HTML 入口在插件代码之前执行。端口属于当前文档，不会随 WindowProxy 转给导航后的页面。
(() => {
  const script = document.currentScript;
  const proof = script?.dataset.proof;
  script?.remove();
  if (!proof || window.parent === window) return;
  const { port1, port2 } = new MessageChannel();
  const parent = window.parent;
  // 保持现有插件的 message 监听契约，绝不经可跨导航复用的窗口发送下行数据。
  port1.onmessage = ({ data }) => {
    window.dispatchEvent(new MessageEvent("message", { source: parent, data }));
  };
  window.addEventListener("pagehide", () => {
    port1.onmessage = null;
    port1.postMessage({ type: "zf:disconnect" });
    port1.close();
  }, { once: true });
  parent.postMessage({ channel: "zeroflow-plugin-ui", type: "zf:connect", proof }, "*", [port2]);
})();

import { describe, expect, test } from "bun:test";
import { PLUGIN_UI_CHANNEL as channel, createPluginIframeSession, generatePluginSessionNonce } from "../src/components/plugins/pluginUiBridge";

function fixture() {
  const win = {} as Window;
  const messages: Record<string, unknown>[] = [];
  let closed = false;
  const port = {
    postMessage: (data: Record<string, unknown>) => messages.push(data),
    close: () => { closed = true; },
  } as unknown as MessagePort;
  const session = createPluginIframeSession(win, "proof", "secret", () => ({ context: { project: "project" } }));
  const send = (data: object, ports: MessagePort[] = [], source = win) =>
    session.receive({ data: { channel, ...data }, ports, source } as MessageEvent);
  const connect = { type: "zf:connect", proof: "proof" };
  const rpc = { type: "zf:get-config", requestId: "cfg", nonce: "secret" };
  return { win, session, send, port, messages, connect, rpc, closed: () => closed };
}

describe("L2 文档授权", () => {
  test("同一窗口的首次加载、ready、错误凭据和其他窗口均不能单独获得授权", () => {
    const { session, send, port, messages, connect, rpc } = fixture();
    session.load();
    send({ type: "zf:ready" });
    send(connect);
    send(connect, [port], {} as Window);
    send({ ...connect, proof: "wrong" }, [port]);
    session.post({ type: "zf:theme" });
    expect(send(rpc)).toBeNull();
    expect(messages).toHaveLength(0);
    send(connect, [port]);
    expect(messages).toEqual([{ channel, type: "zf:init", nonce: "secret", context: { project: "project" } }]);
  });

  test("先绑定端口再加载也只初始化一次，保留主题、上下文与白名单 RPC", () => {
    const { session, send, port, messages, connect, rpc } = fixture();
    send(connect, [port]);
    expect(messages).toHaveLength(0);
    session.load();
    send({ type: "zf:ready", nonce: "secret" });
    send({ type: "zf:ready" });
    send(connect, [port]);
    session.post({ type: "zf:theme" });
    session.post({ type: "zf:context" });
    expect(messages.map((m) => m.type)).toEqual(["zf:init", "zf:theme", "zf:context"]);
    expect(send({ ...rpc, nonce: "proof" })).toBeNull();
    expect(send(rpc, [], {} as Window)).toBeNull();
    expect(send(rpc)).toEqual({ ...rpc, channel });
  });

  test("迟到监听仅可在原端口补收一次初始化，错误来源和格式不能消耗机会", () => {
    const { session, send, port, messages, connect } = fixture();
    const ready = { type: "zf:ready" };
    send(connect, [port]);
    send(ready);
    expect(messages).toHaveLength(0);
    session.load();
    send(ready, [], {} as Window);
    send({ ...ready, channel: "wrong" });
    send({ ...ready, nonce: "wrong" });
    send({ ...ready, nonce: "" });
    send({ ...ready, nonce: null });
    send({ type: "zf:get-config", nonce: "secret" });
    expect(messages).toHaveLength(1);
    expect(send(ready)).toBeNull();
    send(ready);
    expect(messages).toEqual([messages[0], messages[0]]);
    session.load();
    send(ready);
    expect(messages).toHaveLength(2);
  });

  test("首条合法 RPC 表明插件已收到初始化，后续无 nonce 的 ready 不再重发", () => {
    const { session, send, port, messages, connect, rpc } = fixture();
    session.load();
    send(connect, [port]);
    expect(send(rpc)?.type).toBe("zf:get-config");
    send({ type: "zf:ready" });
    expect(messages).toHaveLength(1);
  });

  for (const reason of ["第二次 load", "pagehide", "卸载"]) {
    test(`${reason} 后同一个窗口不可再次握手，旧请求的异步响应被丢弃`, async () => {
      const { session, send, port, messages, connect, rpc, closed } = fixture();
      session.load();
      send(connect, [port]);
      const delayed = Promise.resolve().then(() => session.post({ type: "zf:response", requestId: "cfg" }));
      if (reason === "第二次 load") session.load();
      else if (reason === "pagehide") port.onmessage!({ data: { type: "zf:disconnect" } } as MessageEvent);
      else session.close();
      expect(closed()).toBe(true);
      send({ type: "zf:ready" });
      send(connect, [port]);
      expect(send(rpc)).toBeNull();
      session.post({ type: "zf:context" });
      await delayed;
      expect(messages).toHaveLength(1);
    });
  }
});

test("无 Web Crypto 时拒绝发放凭据", () => {
  expect(generatePluginSessionNonce(null)).toBeNull();
  expect(generatePluginSessionNonce()).toMatch(/^[0-9a-f]{32}$/);
});

test("引导脚本经原端口向迟到的监听器补发初始化，页面离开时撤销", async () => {
  const bridge = await Bun.file(new URL("../src-tauri/src/plugin_document_bridge.js", import.meta.url)).text();
  let removed = false;
  let pagehide!: () => void;
  const doc = { currentScript: { dataset: { proof: "private" }, remove: () => { removed = true; } } };
  type Event = { source: unknown; data: { type: string; nonce: string } };
  const missed = Promise.withResolvers<void>();
  const delivered = Promise.withResolvers<void>();
  const received: Event[] = [];
  let listening = false;
  const parent = {
    postMessage(data: object, _origin: string, ports: MessagePort[] = []) {
      expect(removed).toBe(true);
      session.receive({ source: win, data, ports } as unknown as MessageEvent);
    },
  };
  const win = {
    parent,
    addEventListener(name: string, listener: () => void) {
      if (name === "pagehide") pagehide = listener;
    },
    dispatchEvent(event: Event) {
      if (!listening) return missed.resolve();
      received.push(event);
      if (event.data.type === "zf:theme") delivered.resolve();
    },
  };
  const session = createPluginIframeSession(win as unknown as Window, "private", "nonce", () => ({}));
  const message = class {
    constructor(_type: string, init: object) { Object.assign(this, init); }
  };
  new Function("window", "document", "MessageEvent", bridge)(win, doc, message);
  session.load();
  await missed.promise;
  listening = true;
  parent.postMessage({ channel, type: "zf:ready" }, "*");
  parent.postMessage({ channel, type: "zf:ready" }, "*");
  // 以同一端口后续的主题消息为界，确认监听器只收到一次补发。
  session.post({ type: "zf:theme" });
  await delivered.promise;
  expect(received.map((ev) => ev.data.type)).toEqual(["zf:init", "zf:theme"]);
  expect(received[0].source).toBe(parent);
  expect(received[0].data.nonce).toBe("nonce");
  const request = { source: win, data: { channel, type: "zf:get-config", requestId: "r", nonce: "nonce" } };
  expect(session.receive(request as unknown as MessageEvent)?.type).toBe("zf:get-config");
  pagehide();
  // 待端口投递队列处理完 pagehide，再验证旧凭据无法调用 RPC。
  await new Promise<void>((resolve) => setImmediate(resolve));
  expect(session.receive(request as unknown as MessageEvent)).toBeNull();
  session.close();
});

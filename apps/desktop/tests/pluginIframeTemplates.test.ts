import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

for (const path of ["crates/zf-cli/src/lib.rs", "builtins/skills/zf-plugin-creator/references/sdk-and-ui-patterns.md"]) {
  test(`${path} 只接受父窗口的首次 init，伪造消息不能冒充父窗口或替换授权`, () => {
    const source = readFileSync(new URL(`../../../${path}`, import.meta.url), "utf8");
    const script = source.match(/<script>([^]*?zeroflow-plugin-ui[^]*?)<\/script>/)![1];
    const output: unknown[] = [];
    const parent = { postMessage: (data: unknown) => output.push(data) };
    let receive!: (event: object) => void;
    const win = { parent, addEventListener: (_: string, handler: typeof receive) => { receive = handler; } };
    const buttons = new Map<string, () => void>();
    const doc = { getElementById: (id: string) => ({
      addEventListener: (_: string, handler: () => void) => buttons.set(id, handler),
    }) };
    const run = new Function("window", "document", path.endsWith(".rs") ? script.replaceAll("{{", "{").replaceAll("}}", "}") : script);
    run(win, doc);
    const init = (source: object, nonce: string) => receive({ source, data: { type: "zf:init", channel: "zeroflow-plugin-ui", nonce } });
    init({ ...parent }, "forged");
    expect(output).toHaveLength(0);
    init(parent, "first");
    init(parent, "second");
    buttons.get("btn-toast")!();
    expect(output).toMatchObject([{ type: "zf:ready", nonce: "first" }, { type: "zf:toast", nonce: "first" }]);
  });
}

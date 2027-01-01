import { describe, expect, test } from "bun:test";
import {
  formatSubagentElapsed,
  mergeSubagentWorkEntry,
  normalizeSubagentStatus,
} from "../src/components/chat/SubagentRunGroup";
import { mergeSubagentEntries } from "../src/components/chat/SubagentDetailDrawer";
import { formatWorkSummaryZh } from "../src/components/chat/timelineLogic";
import type { LiveStreamingTurn, WorkEntryItem } from "../src/components/chat/chatTypes";
import type { RuntimeInfo, SubagentRunRecord, TranscriptItemRecord } from "../src/types";
import { mockBackend } from "../src/preview/mockBackend";
import {
  createV3DemoApprovals,
  createV3DemoOrchestratorTranscripts,
  enrichMockRuntimesV3,
  getMockSubagentRuns,
  getMockSubagentTranscript,
  resolveMockRuntimePermission,
  V3_APPROVAL_DESTRUCTIVE_ID,
  V3_DEMO_PLAIN_FLOW_ID,
  V3_SUBAGENT_AUDIT_ID,
  V3_SUBAGENT_CLEANUP_ID,
} from "../src/preview/mockRuntimeV3Fixtures";

describe("Subagent UI 纯逻辑与工作摘要", () => {
  test("formatSubagentElapsed 与 normalizeSubagentStatus 覆盖边界与 6 态", () => {
    expect(formatSubagentElapsed(-100)).toBe("0s");
    expect(formatSubagentElapsed(0)).toBe("0s");
    expect(formatSubagentElapsed(42_900)).toBe("42s");
    expect(formatSubagentElapsed(60_000)).toBe("1m");
    expect(formatSubagentElapsed(135_000)).toBe("2m 15s");
    expect(formatSubagentElapsed(3_600_000)).toBe("1h");
    expect(formatSubagentElapsed(3_720_000)).toBe("1h 2m");

    for (const s of ["running", "waiting", "parked", "completed", "failed", "stopped"]) {
      expect(normalizeSubagentStatus(s)).toBe(s);
    }
    expect(normalizeSubagentStatus("unknown_state")).toBe("stopped");
  });

  test("mergeSubagentWorkEntry 优先采用实时运行态并保留历史兜底", () => {
    const entry: Extract<WorkEntryItem, { kind: "subagent" }> = {
      kind: "subagent",
      id: "ref-1",
      subagent_id: "sub-1",
      title: "历史标题",
      role_label: "审查",
      model_id: "sonnet",
      status: "running",
      tool_calls_count: 1,
    };
    const fallback = mergeSubagentWorkEntry(entry, undefined);
    expect(fallback.status).toBe("running");
    expect(fallback.title).toBe("历史标题");

    const live: SubagentRunRecord = {
      subagent_id: "sub-1",
      flow_id: "f1",
      parent_turn_id: "t1",
      parent_subagent_id: null,
      parent_call_id: null,
      runtime_id: "claude-code",
      model_id: "opus",
      reasoning_effort: "high",
      title: "最新标题",
      description: null,
      role_label: "审查",
      status: "completed",
      current_action: null,
      summary: "完成",
      error: null,
      input_tokens: 100,
      output_tokens: 50,
      tool_calls_count: 6,
      started_at: "2026-12-05T15:00:00Z",
      updated_at: "2026-12-05T15:01:00Z",
      finished_at: "2026-12-05T15:01:00Z",
    };
    const merged = mergeSubagentWorkEntry(entry, { "sub-1": live });
    expect(merged.status).toBe("completed");
    expect(merged.title).toBe("最新标题");
    expect(merged.tool_calls_count).toBe(6);
  });

  test("formatWorkSummaryZh 将原生 subagent 与 workflow child_node 区分统计", () => {
    const entries: WorkEntryItem[] = [
      {
        kind: "subagent",
        id: "s1",
        subagent_id: "sub-1",
        title: "子代理 1",
        status: "running",
      },
      {
        kind: "subagent",
        id: "s2",
        subagent_id: "sub-2",
        title: "子代理 2",
        status: "completed",
      },
      {
        kind: "child_node",
        id: "c1",
        node_key: "dev-tasks/auth",
        message: "已完成",
        status: "done",
      },
    ];
    expect(formatWorkSummaryZh(entries)).toBe("已调度 1 个节点 和 已调用 2 个子代理");
    expect(formatWorkSummaryZh(entries.slice(0, 2))).toBe("已调用 2 个子代理");
  });

  test("mergeSubagentEntries 单调保护已落盘工具终态且保留实时新增增量", () => {
    const persisted: TranscriptItemRecord[] = [
      {
        id: 1,
        flow_id: "f1",
        channel: "subagent:sub-1",
        node_key: null,
        attempt: 1,
        role: "assistant",
        runtime_id: "claude-code",
        model_id: "sonnet",
        content: "初步结论",
        metadata_json: JSON.stringify({
          work_entries: [
            {
              entry_kind: "tool",
              tool: {
                id: "tc-done",
                kind: "read",
                title: "Read",
                target: "a.ts",
                status: "done",
                output: "file content",
                duration_ms: 420,
              },
            },
            {
              entry_kind: "text",
              id: "txt-1",
              content: "初步结论",
            },
          ],
        }),
        created_at: "2026-12-05T15:00:00Z",
      },
    ];
    const live: LiveStreamingTurn = {
      runtime_id: "claude-code",
      model_id: "sonnet",
      startedAt: 1000,
      thinking: "补充推演",
      thinkingStartedAt: 1000,
      thinkingDoneAt: null,
      tool_calls: [
        {
          id: "tc-done",
          kind: "read",
          title: "Read",
          target: "a.ts",
          status: "running",
          output: "running 14 tests...",
          duration_ms: 120,
        },
        {
          id: "tc-new",
          kind: "command",
          title: "Bash",
          target: "bun test",
          status: "running",
        },
      ],
      child_nodes: [],
      work_entries: [
        {
          kind: "tool",
          id: "tc-done",
          tool: {
            id: "tc-done",
            kind: "read",
            title: "Read",
            target: "a.ts",
            status: "running",
            output: "running 14 tests...",
            duration_ms: 120,
          },
        },
        {
          kind: "tool",
          id: "tc-new",
          tool: {
            id: "tc-new",
            kind: "command",
            title: "Bash",
            target: "bun test",
            status: "running",
          },
        },
        { kind: "thinking", id: "live-th", content: "补充推演" },
        { kind: "text", id: "txt-dup", content: "初步结论" },
        { kind: "text", id: "txt-new", content: "补充输出" },
      ],
      content: "初步结论补充输出",
      statusText: null,
      warnings: [],
    };
    const merged = mergeSubagentEntries(persisted, live);
    const doneTool = merged.find((e) => e.kind === "tool" && e.tool.id === "tc-done");
    expect(doneTool && doneTool.kind === "tool" ? doneTool.tool.status : null).toBe("done");
    expect(doneTool && doneTool.kind === "tool" ? doneTool.tool.output : null).toBe("file content");
    expect(doneTool && doneTool.kind === "tool" ? doneTool.tool.duration_ms : null).toBe(420);
    expect(merged.some((e) => e.kind === "tool" && e.tool.id === "tc-new")).toBe(true);
    expect(merged.filter((e) => e.kind === "text").length).toBe(2);
    expect(merged.some((e) => e.kind === "thinking" && e.content === "补充推演")).toBe(true);
  });
});

describe("mockRuntimeV3Fixtures 差异化能力与子代理闭环", () => {
  test("Claude/Codex/ACP/Pi 具备差异化原生权限模式与正交 Plan 声明", () => {
    const baseCap = {
      transport: "native-stream" as const,
      supports_resume: true,
      supports_followup: true,
      supports_mcp: true,
      supports_tool_policy: true,
      supports_reasoning_effort: true,
      supports_compact: true,
      skill_delivery: "native-roots" as const,
      instructions_each_start: false,
      hooks: { pre_tool_use: true, post_tool_use: true, session_start: true, pre_compact: true },
    };
    const makeRt = (id: string, transport: RuntimeInfo["capabilities"]["transport"]): RuntimeInfo => ({
      id,
      display_name: id,
      cli_version: "1.0.0",
      binary_path: `/bin/${id}`,
      online: true,
      authenticated: true,
      account_label: null,
      status_message: null,
      capabilities: { ...baseCap, transport },
      models: [],
    });
    const enriched = enrichMockRuntimesV3([
      makeRt("claude-code", "native-stream"),
      makeRt("codex", "app-server"),
      makeRt("opencode", "acp"),
      makeRt("agy", "acp"),
      makeRt("pi", "app-server"),
    ]);
    const byId = new Map(enriched.map((r) => [r.id, r]));

    expect(byId.get("claude-code")?.permission_modes?.length).toBe(5);
    expect(byId.get("claude-code")?.capabilities.supports_orthogonal_plan).toBe(false);
    expect(byId.get("codex")?.permission_modes?.length).toBe(4);
    expect(byId.get("codex")?.capabilities.supports_orthogonal_plan).toBe(true);
    expect(byId.get("opencode")?.permission_modes?.some((m) => m.enforcement === "acp-callback")).toBe(true);
    expect(byId.get("agy")?.permission_modes?.some((m) => m.requires_restart)).toBe(true);
    expect(byId.get("pi")?.permission_modes).toEqual([]);
  });

  test("PlainChat 演示流具备 3 并发子代理、高危拦截与实时审批联动", () => {
    const transcripts = createV3DemoOrchestratorTranscripts();
    expect(transcripts.some((t) => t.metadata_json.includes('"entry_kind":"subagent"'))).toBe(true);

    const runs = getMockSubagentRuns(V3_DEMO_PLAIN_FLOW_ID);
    expect(runs.length).toBe(3);
    expect(runs.map((r) => r.status)).toEqual(["running", "waiting", "completed"]);

    const auditTranscript = getMockSubagentTranscript(V3_DEMO_PLAIN_FLOW_ID, V3_SUBAGENT_AUDIT_ID);
    expect(auditTranscript.length).toBeGreaterThan(0);

    const approvals = createV3DemoApprovals();
    const destructive = approvals.find((a) => a.approval_id === V3_APPROVAL_DESTRUCTIVE_ID);
    expect(destructive?.payload.kind === "permission" && destructive.payload.is_destructive).toBe(true);
    expect(destructive?.payload.kind === "permission" && destructive.payload.allow_session_grant).toBe(false);
    expect(destructive?.payload.kind === "permission" && destructive.payload.subagent_id).toBe(
      V3_SUBAGENT_CLEANUP_ID
    );

    const emitted: Array<{ event: string; payload: unknown }> = [];
    const res = resolveMockRuntimePermission(
      approvals,
      V3_DEMO_PLAIN_FLOW_ID,
      V3_APPROVAL_DESTRUCTIVE_ID,
      "deny",
      "改用 npm run clean",
      (event, payload) => emitted.push({ event, payload })
    );
    expect(res.outbound_decision).toBe("deny");
    expect(emitted.some((e) => e.event === "zeroflow://permission-event")).toBe(true);
    expect(emitted.some((e) => e.event === "zeroflow://approval-updated")).toBe(true);
    const after = getMockSubagentRuns(V3_DEMO_PLAIN_FLOW_ID).find(
      (r) => r.subagent_id === V3_SUBAGENT_CLEANUP_ID
    );
    expect(after?.status).toBe("running");
    expect(after?.current_action).toContain("改用 npm run clean");
  });

  test("mockBackend updateFlowRuntimeOptions 按目标运行时区分 requires_restart 并派发 host-event 信封", async () => {
    const dispatched: Array<{ event?: string; payload?: unknown }> = [];
    const prevWindow = (globalThis as { window?: unknown }).window;
    (globalThis as { window?: unknown }).window = {
      dispatchEvent: (ev: Event) => {
        dispatched.push((ev as CustomEvent<{ event?: string; payload?: unknown }>).detail);
        return true;
      },
    };
    try {
      const resRestart = await mockBackend.updateFlowRuntimeOptions({
        flow_id: V3_DEMO_PLAIN_FLOW_ID,
        runtime_id: "agy",
        permission_mode: "dangerously-skip-permissions",
      });
      expect(resRestart.outcome).toBe("requires_restart");

      const resLive = await mockBackend.updateFlowRuntimeOptions({
        flow_id: V3_DEMO_PLAIN_FLOW_ID,
        runtime_id: "claude-code",
        permission_mode: "acceptEdits",
      });
      expect(resLive.outcome).toBe("applied_live");

      const lastDetail = dispatched[dispatched.length - 1];
      expect(lastDetail?.event).toBe("zeroflow://host-event");
      expect(lastDetail?.payload).toMatchObject({
        host_id: "local",
        event: "zeroflow://runtime-options-updated",
        payload: {
          flow_id: V3_DEMO_PLAIN_FLOW_ID,
          permission_mode: "acceptEdits",
          outcome: "applied_live",
        },
      });

      // 恢复演示流初始权限模式
      await mockBackend.updateFlowRuntimeOptions({
        flow_id: V3_DEMO_PLAIN_FLOW_ID,
        runtime_id: "claude-code",
        permission_mode: "default",
      });

      const beforePermCount = dispatched.length;
      await mockBackend.respondRuntimePermission(
        V3_DEMO_PLAIN_FLOW_ID,
        "apr-probe-host-event",
        "allow_once"
      );
      const permEnvelopes = dispatched.slice(beforePermCount);
      expect(
        permEnvelopes.some(
          (d) =>
            d.event === "zeroflow://host-event" &&
            (d.payload as { host_id?: string; event?: string })?.host_id === "local" &&
            (d.payload as { event?: string })?.event === "zeroflow://permission-event"
        )
      ).toBe(true);
      expect(
        permEnvelopes.some(
          (d) =>
            d.event === "zeroflow://host-event" &&
            (d.payload as { host_id?: string; event?: string })?.host_id === "local" &&
            (d.payload as { event?: string })?.event === "zeroflow://approval-updated"
        )
      ).toBe(true);
    } finally {
      if (prevWindow === undefined) {
        delete (globalThis as { window?: unknown }).window;
      } else {
        (globalThis as { window?: unknown }).window = prevWindow;
      }
    }
  });
});

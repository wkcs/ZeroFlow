import { beforeEach, describe, expect, test } from "bun:test";
import { api } from "../src/api";
import {
  applyStudioDelta,
  getStudioCopilotSnapshot,
  hydrateStudioCopilotFromBackend,
  ingestStudioCopilotApproval,
  ingestStudioCopilotDelta,
  markStudioCopilotProposalApplied,
  queueStudioCopilotMessage,
  resetStudioCopilotSession,
  resetStudioCopilotStoreForTests,
  sendStudioCopilotMessage,
  setStudioCopilotOpen,
  setStudioCopilotPageVisible,
  submitStudioCopilotApproval,
} from "../src/components/studio/studioCopilotStore";
import type {
  StudioCopilotChatRequest,
  StudioCopilotChatResponse,
  StudioCopilotSessionSnapshot,
} from "../src/types";

function makeResponse(
  req: StudioCopilotChatRequest,
  overrides: Partial<StudioCopilotChatResponse> = {}
): StudioCopilotChatResponse {
  return {
    session_id: req.session_id,
    reply_markdown: "已完成草稿更新",
    thinking: "分析 DAG",
    thinking_duration_s: 0.8,
    tool_calls: [],
    work_entries: [{ entry_kind: "text", id: "txt-1", content: "已完成草稿更新" }],
    runtime_id: req.runtime_id || "claude-code",
    model_id: req.model_id || "claude-sonnet-4-6",
    duration_ms: 800,
    interrupted: false,
    workspace_dir: "~/.zeroflow/studio_workspace/sessions/studio-test",
    proposed_yaml: "schema: zeroflow/v1\nid: demo\n",
    proposal_valid: true,
    proposal_error: null,
    changes: ["新增审计节点"],
    warnings: [],
    engine_used: "runtime:claude-code",
    ...overrides,
  };
}

describe("studioCopilotStore", () => {
  beforeEach(() => {
    resetStudioCopilotStoreForTests("studio-test");
  });

  test("离开编排工坊期间持续合入流式增量与 system 警告，并按 session_id 隔离", () => {
    setStudioCopilotPageVisible(false);

    ingestStudioCopilotDelta({
      session_id: "other-session",
      role: "assistant",
      runtime_id: "claude-code",
      content: "不应混入",
    });
    ingestStudioCopilotDelta({
      session_id: "studio-test",
      role: "thinking",
      runtime_id: "claude-code",
      model_id: "claude-sonnet-4-6",
      content: "先读取草稿",
    });
    ingestStudioCopilotDelta({
      session_id: "studio-test",
      role: "tool_call",
      runtime_id: "claude-code",
      call_id: "tc-1",
      tool_name: "Read",
      content: "draft.workflow.yaml",
    });
    ingestStudioCopilotDelta({
      session_id: "studio-test",
      role: "tool_result",
      runtime_id: "claude-code",
      call_id: "tc-1",
      is_error: false,
      content: "ok",
    });
    ingestStudioCopilotDelta({
      session_id: "studio-test",
      role: "system",
      runtime_id: "claude-code",
      tool_name: "warning",
      content: "[WARN] 已降级工具调用",
    });
    ingestStudioCopilotDelta({
      session_id: "studio-test",
      role: "assistant",
      runtime_id: "claude-code",
      content: "正在修改节点",
    });

    const snap = getStudioCopilotSnapshot();
    expect(snap.isBusy).toBe(true);
    expect(snap.liveTurn?.thinking).toBe("先读取草稿");
    expect(snap.liveTurn?.tool_calls.length).toBe(1);
    expect(snap.liveTurn?.tool_calls[0].status).toBe("done");
    expect(snap.liveTurn?.warnings).toEqual(["[WARN] 已降级工具调用"]);
    expect(snap.liveTurn?.content).toBe("正在修改节点");
  });

  test("同一 call_id 的 tool_call 事件原地更新，不产生重复工具条目", () => {
    const first = applyStudioDelta(null, {
      session_id: "studio-test",
      role: "tool_call",
      runtime_id: "claude-code",
      call_id: "tc-dup",
      tool_name: "Write",
      content: "draft.workflow.yaml",
    });
    const second = applyStudioDelta(first, {
      session_id: "studio-test",
      role: "tool_call",
      runtime_id: "claude-code",
      call_id: "tc-dup",
      tool_name: "Write",
      tool_input: '{"file_path":"draft.workflow.yaml"}',
      content: "draft.workflow.yaml",
    });
    expect(second.tool_calls.length).toBe(1);
    expect(second.tool_calls[0].input).toBe('{"file_path":"draft.workflow.yaml"}');
    expect(second.work_entries.length).toBe(1);
  });

  test("后台完成生成提案时标记未读，切回并展开后自动清除；队列消息自动出队发送", async () => {
    const origChat = api.studioCopilotChat;
    const sentMessages: string[] = [];
    let resolveFirst!: (val: StudioCopilotChatResponse) => void;
    let callCount = 0;

    api.studioCopilotChat = async (req) => {
      sentMessages.push(req.message);
      callCount += 1;
      if (callCount === 1) {
        return new Promise<StudioCopilotChatResponse>((resolve) => {
          resolveFirst = resolve;
        });
      }
      return makeResponse(req, { reply_markdown: "第二轮回复", proposed_yaml: null });
    };

    try {
      setStudioCopilotPageVisible(false);
      setStudioCopilotOpen(false);

      const firstPromise = sendStudioCopilotMessage({
        text: "第一轮需求",
        attachments: [],
        currentYaml: "schema: zeroflow/v1\nid: v1\n",
      });

      // 发送期间排队第二条消息
      queueStudioCopilotMessage({ text: "第二轮追加需求", attachments: [] });
      expect(getStudioCopilotSnapshot().isBusy).toBe(true);
      expect(getStudioCopilotSnapshot().queuedMessages.length).toBe(1);

      resolveFirst(
        makeResponse({
          session_id: "studio-test",
          message: "第一轮需求",
        })
      );
      await firstPromise;
      // 等待微任务让第二轮自动出队执行完成
      await new Promise((r) => setTimeout(r, 10));

      const snap = getStudioCopilotSnapshot();
      expect(sentMessages).toEqual(["第一轮需求", "第二轮追加需求"]);
      expect(snap.queuedMessages.length).toBe(0);
      expect(snap.isBusy).toBe(false);
      expect(snap.proposal?.proposedYaml).toBe("schema: zeroflow/v1\nid: demo\n");
      expect(snap.hasUnreadProposal).toBe(true);

      // 切回编排工坊并展开对话窗，未读点自动清除
      setStudioCopilotOpen(true);
      setStudioCopilotPageVisible(true);
      expect(getStudioCopilotSnapshot().hasUnreadProposal).toBe(false);

      markStudioCopilotProposalApplied();
      expect(getStudioCopilotSnapshot().proposal?.applied).toBe(true);
    } finally {
      api.studioCopilotChat = origChat;
    }
  });

  test("在途请求期间重置会话会丢弃过期响应，绝不污染新会话", async () => {
    const origChat = api.studioCopilotChat;
    const origReset = api.studioCopilotReset;
    let resolveStale!: (val: StudioCopilotChatResponse) => void;

    api.studioCopilotChat = async () =>
      new Promise<StudioCopilotChatResponse>((resolve) => {
        resolveStale = resolve;
      });
    api.studioCopilotReset = async () => {};

    try {
      const pending = sendStudioCopilotMessage({
        text: "旧会话需求",
        attachments: [],
        currentYaml: "",
      });
      const oldSid = getStudioCopilotSnapshot().sessionId;

      await resetStudioCopilotSession();
      const newSid = getStudioCopilotSnapshot().sessionId;
      expect(newSid).not.toBe(oldSid);

      resolveStale(makeResponse({ session_id: oldSid, message: "旧会话需求" }));
      await pending;

      const snap = getStudioCopilotSnapshot();
      expect(snap.sessionId).toBe(newSid);
      expect(snap.messages).toEqual([]);
      expect(snap.proposal).toBeNull();
      expect(snap.isBusy).toBe(false);
    } finally {
      api.studioCopilotChat = origChat;
      api.studioCopilotReset = origReset;
    }
  });

  test("刷新后通过 hydrate 恢复进行中轮次，并在收到 turn_end 后自动拉取落盘结果", async () => {
    const origGetState = api.studioCopilotGetState;
    let callIdx = 0;

    api.studioCopilotGetState = async (): Promise<StudioCopilotSessionSnapshot> => {
      callIdx += 1;
      if (callIdx === 1) {
        return {
          session_id: "persisted-s1",
          workspace_dir: "~/.zeroflow/studio_workspace/sessions/persisted-s1",
          busy: true,
          runtime_id: "codex",
          model_id: "gpt-5.3-codex",
          turns: [],
          active_turn: {
            user_message: "重构构建流水线",
            runtime_id: "codex",
            model_id: "gpt-5.3-codex",
            started_at_ms: 1_700_000_000_000,
            thinking: "正在检查现有节点…",
            content: "已完成前半部分",
            tool_calls: [],
            work_entries: [
              { entry_kind: "text", id: "txt-1", content: "已完成前半部分" },
            ],
          },
          latest_proposal: null,
        };
      }
      return {
        session_id: "persisted-s1",
        workspace_dir: "~/.zeroflow/studio_workspace/sessions/persisted-s1",
        busy: false,
        runtime_id: "codex",
        model_id: "gpt-5.3-codex",
        turns: [
          {
            seq: 1,
            user_message: "重构构建流水线",
            assistant_reply: "已完成全部重构并生成提案。",
            runtime_id: "codex",
            model_id: "gpt-5.3-codex",
            created_at: "2026-12-30T00:01:00Z",
            thinking: "正在检查现有节点…",
            thinking_duration_s: 1.5,
            tool_calls: [],
            work_entries: [
              { entry_kind: "text", id: "txt-1", content: "已完成全部重构并生成提案。" },
            ],
            duration_ms: 3000,
            engine_used: "runtime:codex",
            proposed_yaml: "schema: zeroflow/v1\nid: rebuilt\n",
            proposal_base_yaml: "schema: zeroflow/v1\nid: old\n",
            proposal_valid: true,
            proposal_error: null,
            changes: ["重构并发节点"],
            warnings: [],
          },
        ],
        active_turn: null,
        latest_proposal: {
          seq: 1,
          proposed_yaml: "schema: zeroflow/v1\nid: rebuilt\n",
          base_yaml: "schema: zeroflow/v1\nid: old\n",
          valid: true,
          error: null,
          changes: ["重构并发节点"],
          warnings: [],
          engine_used: "runtime:codex",
        },
      };
    };

    try {
      await hydrateStudioCopilotFromBackend();
      const mid = getStudioCopilotSnapshot();
      expect(mid.sessionId).toBe("persisted-s1");
      expect(mid.isBusy).toBe(true);
      expect(mid.liveTurn?.content).toBe("已完成前半部分");
      expect(mid.messages.length).toBe(1);
      expect(mid.messages[0].role).toBe("human");

      // 收到 turn_end 后自动向后端同步落盘结果与提案，并标记未读
      ingestStudioCopilotDelta({
        session_id: "persisted-s1",
        role: "turn_end",
        runtime_id: "codex",
        is_error: false,
        content: "",
      });
      await new Promise((r) => setTimeout(r, 15));

      const done = getStudioCopilotSnapshot();
      expect(done.isBusy).toBe(false);
      expect(done.liveTurn).toBeNull();
      expect(done.messages.length).toBe(2);
      expect(done.messages[1].content).toBe("已完成全部重构并生成提案。");
      expect(done.proposal?.proposedYaml).toBe("schema: zeroflow/v1\nid: rebuilt\n");
      expect(done.hasUnreadProposal).toBe(true);
    } finally {
      api.studioCopilotGetState = origGetState;
    }
  });

  test("独立审批通道事件实时同步并在提交或重置后清理待审列表", async () => {
    const origSubmit = api.studioCopilotSubmitApproval;
    const origReset = api.studioCopilotReset;
    const submitted: Array<{ sid: string; aid: string; verdict: unknown }> = [];
    api.studioCopilotSubmitApproval = async (sid, aid, verdict) => {
      submitted.push({ sid, aid, verdict });
      return {
        approval_id: aid,
        flow_id: sid,
        node_key: "studio-copilot",
        kind: "question",
        status: "resolved",
        payload: { kind: "question", title: "确认阶段", prompt: "", fields: [] },
        verdict,
        resume_session_id: null,
        created_at: new Date().toISOString(),
        resolved_at: new Date().toISOString(),
      };
    };
    api.studioCopilotReset = async () => {};

    try {
      const sid = getStudioCopilotSnapshot().sessionId;
      // 非当前会话事件应被忽略
      ingestStudioCopilotApproval({
        session_id: "other-session",
        approvals: [
          {
            approval_id: "sapr-other",
            flow_id: "other-session",
            node_key: "studio-copilot",
            kind: "question",
            status: "pending",
            payload: { kind: "question", title: "忽略", prompt: "", fields: [] },
            verdict: null,
            resume_session_id: null,
            created_at: new Date().toISOString(),
            resolved_at: null,
          },
        ],
      });
      expect(getStudioCopilotSnapshot().pendingApprovals).toEqual([]);

      // 当前会话收到待回答提问
      ingestStudioCopilotApproval({
        session_id: sid,
        approvals: [
          {
            approval_id: "sapr-1",
            flow_id: sid,
            node_key: "studio-copilot",
            kind: "question",
            status: "pending",
            payload: { kind: "question", title: "是否需要人工门禁？", prompt: "", fields: [] },
            verdict: null,
            resume_session_id: null,
            created_at: new Date().toISOString(),
            resolved_at: null,
          },
        ],
      });
      expect(getStudioCopilotSnapshot().pendingApprovals.map((a) => a.approval_id)).toEqual([
        "sapr-1",
      ]);

      // 提交裁决后应立即调用后端并移除本地待审项
      await submitStudioCopilotApproval("sapr-1", {
        verdict: "answered",
        answers: { 门禁: "需要（推荐）" },
      });
      expect(submitted.length).toBe(1);
      expect(submitted[0].aid).toBe("sapr-1");
      expect(getStudioCopilotSnapshot().pendingApprovals).toEqual([]);

      // 再次注入待审后重置会话应彻底清空
      ingestStudioCopilotApproval({
        session_id: sid,
        approvals: [
          {
            approval_id: "sapr-2",
            flow_id: sid,
            node_key: "studio-copilot",
            kind: "permission",
            status: "pending",
            payload: {
              kind: "permission",
              title: "覆盖草稿",
              action: "file:overwrite",
              resource: "draft.workflow.yaml",
              reason: "重建工作流",
            },
            verdict: null,
            resume_session_id: null,
            created_at: new Date().toISOString(),
            resolved_at: null,
          },
        ],
      });
      await resetStudioCopilotSession();
      expect(getStudioCopilotSnapshot().pendingApprovals).toEqual([]);
    } finally {
      api.studioCopilotSubmitApproval = origSubmit;
      api.studioCopilotReset = origReset;
    }
  });
});

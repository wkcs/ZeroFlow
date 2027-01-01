import { describe, expect, test } from "bun:test";
import type { FlowRecord } from "../src/types";
import {
  makeHostWorkspaceKey,
  resolveActiveFlowRecord,
  resolveActiveFlowViewMode,
  upsertFlowInWsMap,
} from "../src/utils/activeSession";
import { PLAIN_CHAT_WORKFLOW_ID } from "../src/utils/plainChat";

function makeFlow(overrides: Partial<FlowRecord>): FlowRecord {
  return {
    flow_id: "20270101-abcd",
    workspace_id: "ws-1",
    workflow_id: "superpowers.dev",
    workflow_name: "研发流",
    workflow_version: "1.0.0",
    status: "running",
    workflow_yaml: "id: superpowers.dev\n",
    inputs_json: "{}",
    session_title: null,
    orchestrator_session_id: null,
    active_node_key: null,
    total_reworks: 0,
    total_human_turns: 0,
    created_at: "2027-01-01T10:00:00Z",
    updated_at: "2027-01-01T10:00:00Z",
    ...overrides,
  };
}

describe("activeSession 跨主机活跃会话隔离不变量", () => {
  test("切换至远端空项目时即使残留本机 activeFlowId 也必须回落 empty，绝不误挂远端 FlowDetailView", () => {
    const localFlow = makeFlow({ flow_id: "flow-local-1", workspace_id: "ws-local" });
    const flowsByWsKey: Record<string, FlowRecord[]> = {
      [makeHostWorkspaceKey("local", "ws-local")]: [localFlow],
      [makeHostWorkspaceKey("wsl:Arch", "ws-nos")]: [],
    };

    const resolved = resolveActiveFlowRecord("wsl:Arch", "ws-nos", "flow-local-1", flowsByWsKey);
    expect(resolved).toBeNull();
    expect(resolveActiveFlowViewMode("ws-nos", "flow-local-1", resolved)).toBe("empty");
  });

  test("本机与远端存在相同 flow_id 时严格按 activeHostId 隔离", () => {
    const localWorkflow = makeFlow({
      flow_id: "20270101-same",
      workspace_id: "ws-local",
      workflow_id: "superpowers.dev",
    });
    const remotePlainChat = makeFlow({
      flow_id: "20270101-same",
      workspace_id: "ws-nos",
      workflow_id: PLAIN_CHAT_WORKFLOW_ID,
      workflow_name: "普通对话",
    });
    const flowsByWsKey: Record<string, FlowRecord[]> = {
      [makeHostWorkspaceKey("local", "ws-local")]: [localWorkflow],
      [makeHostWorkspaceKey("wsl:Arch", "ws-nos")]: [remotePlainChat],
    };

    const onLocal = resolveActiveFlowRecord("local", "ws-local", "20270101-same", flowsByWsKey);
    expect(onLocal?.workspace_id).toBe("ws-local");
    expect(resolveActiveFlowViewMode("ws-local", "20270101-same", onLocal)).toBe("flow");

    const onRemote = resolveActiveFlowRecord("wsl:Arch", "ws-nos", "20270101-same", flowsByWsKey);
    expect(onRemote?.workspace_id).toBe("ws-nos");
    expect(resolveActiveFlowViewMode("ws-nos", "20270101-same", onRemote)).toBe("plain_chat");
  });

  test("远端项目新建普通对话或工作流会话后经 upsert 立即可解析对应视图模式", () => {
    const sortDesc = (list: FlowRecord[]) =>
      [...list].sort((a, b) => b.updated_at.localeCompare(a.updated_at));
    const remoteChat = makeFlow({
      flow_id: "20270101-chat",
      workspace_id: "ws-nos",
      workflow_id: PLAIN_CHAT_WORKFLOW_ID,
      workflow_name: "普通对话",
    });

    const nextMap = upsertFlowInWsMap({}, "wsl:Arch", "ws-nos", remoteChat, sortDesc);
    const resolved = resolveActiveFlowRecord("wsl:Arch", "ws-nos", "20270101-chat", nextMap);
    expect(resolved?.flow_id).toBe("20270101-chat");
    expect(resolveActiveFlowViewMode("ws-nos", "20270101-chat", resolved)).toBe("plain_chat");
  });
});

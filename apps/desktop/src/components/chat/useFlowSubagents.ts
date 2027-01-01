/**
 * 会话级原生 Subagent 水合、停止与详情抽屉状态 Hook（供 PlainChatView 与 FlowDetailView 共用）。
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../../api";
import type { HostId } from "../../types";
import { toast } from "../ui";
import { setFlowNativeSubagentRuns } from "./flowSessionStore";

export function useFlowSubagents({
  hostId,
  flowId,
  sessionKey,
  hostPhase,
}: {
  hostId: HostId;
  flowId: string;
  sessionKey: string;
  hostPhase: string;
}) {
  const [inspectedSubagentId, setInspectedSubagentId] = useState<string | null>(null);
  const [drawerPortalEl, setDrawerPortalEl] = useState<HTMLElement | null>(null);
  const reqSeqRef = useRef(0);
  const activeKeyRef = useRef(sessionKey);

  useEffect(() => {
    activeKeyRef.current = sessionKey;
    setInspectedSubagentId(null);
  }, [sessionKey]);

  const refreshSubagents = useCallback(async () => {
    if (!flowId) return;
    const seq = ++reqSeqRef.current;
    const reqKey = sessionKey;
    try {
      const runs = await api.forHost(hostId).listSubagentRuns(flowId);
      if (seq !== reqSeqRef.current || activeKeyRef.current !== reqKey) return;
      setFlowNativeSubagentRuns(reqKey, runs);
    } catch {
      // 静默容错：不阻断主会话加载
    }
  }, [hostId, flowId, sessionKey]);

  useEffect(() => {
    if (hostPhase === "connected") {
      void refreshSubagents();
    }
  }, [hostPhase, refreshSubagents]);

  const stopSubagent = useCallback(
    async (subagentId: string) => {
      try {
        await api.forHost(hostId).stopSubagent(flowId, subagentId);
        await refreshSubagents();
      } catch (err) {
        toast.err(String(err));
      }
    },
    [hostId, flowId, refreshSubagents]
  );

  return {
    inspectedSubagentId,
    setInspectedSubagentId,
    drawerPortalEl,
    setDrawerPortalEl,
    refreshSubagents,
    stopSubagent,
  };
}

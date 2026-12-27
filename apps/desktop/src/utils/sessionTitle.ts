import type { FlowRecord } from "../types";

/**
 * 获取会话展示标题：优先使用后端根据首条用户消息与工作流带入信息总结的标题，
 * 缺失时回退到工作流带入需求首行，最后回退到工作流名称。
 */
export function getSessionDisplayTitle(flow: FlowRecord): string {
  const summarized =
    typeof flow.session_title === "string" ? flow.session_title.trim() : "";
  if (summarized) return summarized;
  try {
    const parsed = JSON.parse(flow.inputs_json) as Record<string, unknown>;
    for (const key of ["user_request", "requirement", "bug_report"]) {
      const val = parsed?.[key];
      if (typeof val === "string") {
        const firstLine = val
          .split(/\r?\n/)
          .map((l) => l.trim())
          .find((l) => l.length > 0);
        if (firstLine) return firstLine;
      }
    }
  } catch {
    // fallback to workflow_name
  }
  return flow.workflow_name || flow.flow_id;
}

import { describe, expect, test } from "bun:test";
import {
  canUpgradeRemoteHost,
  getHostStatus,
  handleHostEventEnvelope,
  isHostProtocolMismatch,
  makeDisconnectedHostStatus,
  resetHostStoreForTests,
} from "../src/stores/hostStore";
import { HOST_ERROR_CODES } from "../src/types";

describe("hostStore 协议不兼容与一键升级判定", () => {
  test("SSH 与 WSL 主机在 PROTOCOL_MISMATCH 错误态下必须允许展示一键升级入口", () => {
    const mismatchStatus = {
      ...makeDisconnectedHostStatus("ssh:legacy"),
      phase: "error" as const,
      error_code: HOST_ERROR_CODES.PROTOCOL_MISMATCH,
      recoverable: false,
      remote_protocol: 1,
      remote_version: "0.1.0",
      // 即使旧版本快照尚未显式标记 upgrade_available，也必须凭 PROTOCOL_MISMATCH 允许升级
      upgrade_available: false,
    };

    expect(isHostProtocolMismatch(mismatchStatus)).toBe(true);
    expect(canUpgradeRemoteHost({ kind: "ssh" }, mismatchStatus)).toBe(true);
    expect(canUpgradeRemoteHost({ kind: "wsl" }, mismatchStatus)).toBe(true);
    // 配对电脑仅能在被控端本机更新，绝不展示 SSH/WSL 一键升级按钮
    expect(canUpgradeRemoteHost({ kind: "paired" }, mismatchStatus)).toBe(false);
    expect(canUpgradeRemoteHost({ kind: "local" }, mismatchStatus)).toBe(false);
  });

  test("在线主机的版本可升级判定与非协议错误态隔离", () => {
    const onlineUpgradable = {
      ...makeDisconnectedHostStatus("ssh:prod"),
      phase: "connected" as const,
      upgrade_available: true,
      remote_protocol: 2,
      remote_version: "0.3.0",
    };
    expect(isHostProtocolMismatch(onlineUpgradable)).toBe(false);
    expect(canUpgradeRemoteHost({ kind: "ssh" }, onlineUpgradable)).toBe(true);
    expect(canUpgradeRemoteHost({ kind: "paired" }, onlineUpgradable)).toBe(false);

    const onlineCurrent = { ...onlineUpgradable, upgrade_available: false };
    expect(canUpgradeRemoteHost({ kind: "ssh" }, onlineCurrent)).toBe(false);

    const authFailed = {
      ...makeDisconnectedHostStatus("ssh:prod"),
      phase: "error" as const,
      error_code: HOST_ERROR_CODES.AUTH_FAILED,
      recoverable: false,
      upgrade_available: false,
    };
    expect(isHostProtocolMismatch(authFailed)).toBe(false);
    expect(canUpgradeRemoteHost({ kind: "ssh" }, authFailed)).toBe(false);

    const disconnected = makeDisconnectedHostStatus("ssh:prod");
    expect(canUpgradeRemoteHost({ kind: "ssh" }, disconnected)).toBe(false);
  });

  test("状态事件从 PROTOCOL_MISMATCH 升级恢复为 connected 后自动清空错误码与可升级标记", () => {
    resetHostStoreForTests();
    const hostId = "ssh:legacy-node";

    handleHostEventEnvelope({
      host_id: hostId,
      event: "zeroflow://host-status",
      payload: {
        ...makeDisconnectedHostStatus(hostId),
        phase: "error",
        error_code: HOST_ERROR_CODES.PROTOCOL_MISMATCH,
        recoverable: false,
        remote_protocol: 1,
        remote_version: "0.1.0",
        upgrade_available: true,
        message: "PROTOCOL_MISMATCH: 远端 zf 不支持常驻附着协议 v2",
      },
    });

    const errSnap = getHostStatus(hostId);
    expect(isHostProtocolMismatch(errSnap)).toBe(true);
    expect(errSnap.remote_protocol).toBe(1);
    expect(errSnap.upgrade_available).toBe(true);

    handleHostEventEnvelope({
      host_id: hostId,
      event: "zeroflow://host-status",
      payload: {
        ...makeDisconnectedHostStatus(hostId),
        phase: "connected",
        error_code: null,
        recoverable: true,
        remote_protocol: 2,
        remote_version: "0.4.0",
        upgrade_available: false,
        message: "已连接 legacy-node",
      },
    });

    const okSnap = getHostStatus(hostId);
    expect(isHostProtocolMismatch(okSnap)).toBe(false);
    expect(okSnap.phase).toBe("connected");
    expect(okSnap.remote_protocol).toBe(2);
    expect(okSnap.upgrade_available).toBe(false);
    resetHostStoreForTests();
  });
});

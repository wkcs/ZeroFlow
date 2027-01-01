import type { ReactNode } from "react";
import { ArrowUpCircle, ChevronDown, ChevronRight, Plug, Plus, RefreshCw } from "lucide-react";
import { useI18n } from "../../i18n";
import {
  canUpgradeRemoteHost,
  isHostProtocolMismatch,
  makeDisconnectedHostStatus,
} from "../../stores/hostStore";
import {
  LOCAL_HOST_ID,
  type HostId,
  type HostRecord,
  type HostStatusSnapshot,
  type WorkspaceRecord,
} from "../../types";
import {
  HostKindIcon,
  isHostPhaseBusy,
  resolveHostPhaseTone,
} from "../remote/HostScopeBar";
import { Button } from "../ui";

export interface SidebarHostGroupsProps {
  hosts: HostRecord[];
  statuses: Record<string, HostStatusSnapshot>;
  collapsedHosts: Record<string, boolean>;
  setCollapsedHosts: (
    updater: (prev: Record<string, boolean>) => Record<string, boolean>
  ) => void;
  localWorkspaces: WorkspaceRecord[];
  workspaceItems: Array<{ hostId: HostId; workspace: WorkspaceRecord }>;
  connectingHostId: HostId | null;
  upgradingHostId?: HostId | null;
  openAddProjectModal: (hostId: HostId) => void;
  onConnectHost: (hostId: HostId, hostName: string) => void;
  onUpgradeHost?: (hostId: HostId, hostName: string) => void;
  renderProjectBlock: (hostId: HostId, ws: WorkspaceRecord) => ReactNode;
}

/** 侧边栏多机主机分组树：按「本机」与各远端主机展示可折叠分组头、状态点与快捷操作。 */
export function SidebarHostGroups({
  hosts,
  statuses,
  collapsedHosts,
  setCollapsedHosts,
  localWorkspaces,
  workspaceItems,
  connectingHostId,
  upgradingHostId = null,
  openAddProjectModal,
  onConnectHost,
  onUpgradeHost,
  renderProjectBlock,
}: SidebarHostGroupsProps) {
  const { t } = useI18n();
  return (
    <div className="zf-sidebar-host-groups">
      {/* 本机主机分组 */}
      <div className="zf-host-group">
        <div className="zf-host-group-header">
          <button
            type="button"
            className="zf-host-group-toggle"
            aria-expanded={!collapsedHosts[LOCAL_HOST_ID]}
            onClick={() =>
              setCollapsedHosts((prev) => ({
                ...prev,
                [LOCAL_HOST_ID]: !prev[LOCAL_HOST_ID],
              }))
            }
          >
            <span className="zf-host-group-chevron">
              {collapsedHosts[LOCAL_HOST_ID] ? (
                <ChevronRight size={12} strokeWidth={1.5} />
              ) : (
                <ChevronDown size={12} strokeWidth={1.5} />
              )}
            </span>
            <span className="zf-host-scope-dot is-ok" aria-hidden="true" />
            <HostKindIcon kind="local" size={12} />
            <span className="zf-host-group-name">{t("host.local")}</span>
          </button>
          <div className="zf-host-group-actions">
            <button
              type="button"
              className="zf-sidebar-icon-btn"
              title="在本机添加项目"
              aria-label="在本机添加项目"
              onClick={(e) => {
                e.stopPropagation();
                openAddProjectModal(LOCAL_HOST_ID);
              }}
            >
              <Plus size={12} strokeWidth={1.5} />
            </button>
          </div>
        </div>
        {!collapsedHosts[LOCAL_HOST_ID] &&
          (localWorkspaces.length === 0 ? (
            <div className="zf-host-group-empty">
              <span>{t("nav.noProjects")}</span>
            </div>
          ) : (
            <div className="zf-projects-list">
              {localWorkspaces.map((ws) => renderProjectBlock(LOCAL_HOST_ID, ws))}
            </div>
          ))}
      </div>

      {/* 各远端主机分组 */}
      {hosts.map((host) => {
        const st = statuses[host.id] ?? makeDisconnectedHostStatus(host.id);
        const toneMeta = resolveHostPhaseTone(st.phase);
        const isHostOnline = st.phase === "connected";
        const isHostUpgrading = upgradingHostId === host.id;
        const isHostBusy =
          connectingHostId === host.id || isHostUpgrading || isHostPhaseBusy(st.phase);
        const showUpgrade = Boolean(
          onUpgradeHost && isHostProtocolMismatch(st) && canUpgradeRemoteHost(host, st)
        );
        const isHostCollapsed = Boolean(collapsedHosts[host.id]);
        const hostWs = workspaceItems
          .filter((item) => item.hostId === host.id)
          .map((item) => item.workspace);

        return (
          <div key={host.id} className="zf-host-group">
            <div className="zf-host-group-header">
              <button
                type="button"
                className="zf-host-group-toggle"
                title={`${host.name} · ${toneMeta.label}`}
                aria-expanded={!isHostCollapsed}
                onClick={() =>
                  setCollapsedHosts((prev) => ({
                    ...prev,
                    [host.id]: !prev[host.id],
                  }))
                }
              >
                <span className="zf-host-group-chevron">
                  {isHostCollapsed ? (
                    <ChevronRight size={12} strokeWidth={1.5} />
                  ) : (
                    <ChevronDown size={12} strokeWidth={1.5} />
                  )}
                </span>
                <span
                  className={`zf-host-scope-dot is-${toneMeta.tone}`}
                  aria-hidden="true"
                />
                <HostKindIcon kind={host.kind} size={12} />
                <span className="zf-host-group-name">{host.name}</span>
              </button>
              <div className="zf-host-group-actions">
                {isHostOnline ? (
                  <button
                    type="button"
                    className="zf-sidebar-icon-btn"
                    title={`在「${host.name}」添加项目`}
                    aria-label={`在 ${host.name} 添加项目`}
                    onClick={(e) => {
                      e.stopPropagation();
                      openAddProjectModal(host.id);
                    }}
                  >
                    <Plus size={12} strokeWidth={1.5} />
                  </button>
                ) : showUpgrade ? (
                  <button
                    type="button"
                    className="zf-sidebar-icon-btn"
                    title={`一键升级「${host.name}」`}
                    aria-label={`一键升级 ${host.name}`}
                    disabled={isHostBusy}
                    onClick={(e) => {
                      e.stopPropagation();
                      onUpgradeHost?.(host.id, host.name);
                    }}
                  >
                    {isHostBusy ? (
                      <RefreshCw size={12} strokeWidth={1.5} className="zf-spin" />
                    ) : (
                      <ArrowUpCircle size={12} strokeWidth={1.5} />
                    )}
                  </button>
                ) : (
                  <button
                    type="button"
                    className="zf-sidebar-icon-btn"
                    title={
                      st.phase === "error"
                        ? `重新连接「${host.name}」`
                        : `连接「${host.name}」`
                    }
                    aria-label={`连接 ${host.name}`}
                    disabled={isHostBusy}
                    onClick={(e) => {
                      e.stopPropagation();
                      onConnectHost(host.id, host.name);
                    }}
                  >
                    {isHostBusy ? (
                      <RefreshCw size={12} strokeWidth={1.5} className="zf-spin" />
                    ) : (
                      <Plug size={12} strokeWidth={1.5} />
                    )}
                  </button>
                )}
              </div>
            </div>
            {!isHostCollapsed &&
              (!isHostOnline ? (
                <div className="zf-host-group-offline">
                  <span>{showUpgrade ? t("host.protocolOutdated") : toneMeta.label}</span>
                  {showUpgrade ? (
                    <Button
                      variant="ghost"
                      size="xs"
                      disabled={isHostBusy}
                      onClick={() => onUpgradeHost?.(host.id, host.name)}
                    >
                      {isHostUpgrading ? t("host.upgrading") : t("host.oneClickUpgrade")}
                    </Button>
                  ) : (
                    <Button
                      variant="ghost"
                      size="xs"
                      disabled={isHostBusy}
                      onClick={() => onConnectHost(host.id, host.name)}
                    >
                      {isHostBusy
                        ? t("host.connecting")
                        : st.phase === "error"
                          ? t("host.reconnect")
                          : t("host.connect")}
                    </Button>
                  )}
                </div>
              ) : hostWs.length === 0 ? (
                <div className="zf-host-group-empty">
                  <span>{t("nav.noProjects")}</span>
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() => openAddProjectModal(host.id)}
                  >
                    <Plus size={11} strokeWidth={1.5} /> {t("common.add")}
                  </Button>
                </div>
              ) : (
                <div className="zf-projects-list">
                  {hostWs.map((ws) => renderProjectBlock(host.id, ws))}
                </div>
              ))}
          </div>
        );
      })}
    </div>
  );
}

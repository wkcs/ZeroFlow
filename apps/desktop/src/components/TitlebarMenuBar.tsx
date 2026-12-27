import { useState } from "react";
import { useI18n } from "../i18n";
import { formatModCombo, formatShortcut } from "../platform";
import { DropdownMenu, type DropdownMenuItem } from "./ui";

interface TitlebarMenuBarProps {
  /** 统一的菜单动作分发入口，与 macOS 原生全局菜单保持同一套 actionId */
  onAction: (actionId: string) => void;
  /** 当前窗口是否处于最大化/全屏状态，用于切换「最大化 / 还原」文案 */
  maximized: boolean;
}

interface MenuDefinition {
  id: "file" | "edit" | "view" | "window" | "help";
  label: string;
  items: DropdownMenuItem[];
}

/**
 * Windows / Linux 窗口顶栏应用菜单栏：
 * - macOS 使用系统原生全局菜单，本组件仅在非 macOS 平台渲染
 * - 每个一级菜单复用 Portal DropdownMenu，支持键盘导航、点击外部与 Esc 收起
 * - 展开某个菜单后，指针滑过其他一级菜单会直接切换，符合桌面端菜单栏习惯
 */
export function TitlebarMenuBar({ onAction, maximized }: TitlebarMenuBarProps) {
  const { t } = useI18n();
  const [openMenuId, setOpenMenuId] = useState<string | null>(null);

  const item = (
    id: string,
    label: string,
    meta?: string,
    extra?: Partial<DropdownMenuItem>
  ): DropdownMenuItem => ({
    id,
    label,
    meta: meta ? <span className="zf-tabular">{meta}</span> : undefined,
    onSelect: () => onAction(id),
    ...extra,
  });

  const menus: MenuDefinition[] = [
    {
      id: "file",
      label: t("menu.file"),
      items: [
        item("menu:new-local-window", t("menu.newWindow"), formatShortcut("newWindow")),
        item("menu:remote-connect", t("menu.remoteConnect"), formatShortcut("remoteConnect")),
        item("menu:add-workspace", t("menu.addProject"), formatShortcut("addWorkspace")),
        item("menu:command-palette", t("menu.commandPalette"), formatShortcut("commandPalette"), {
          dividerBefore: true,
        }),
        item("menu:open-settings", t("menu.settings"), formatShortcut("openSettings")),
        item("menu:quit", t("menu.quit"), undefined, { dividerBefore: true }),
      ],
    },
    {
      id: "edit",
      label: t("menu.edit"),
      items: [
        item("menu:undo", t("menu.undo"), formatModCombo("Z")),
        item("menu:redo", t("menu.redo"), formatModCombo("Z", { shift: true })),
        item("menu:cut", t("menu.cut"), formatModCombo("X"), { dividerBefore: true }),
        item("menu:copy", t("menu.copy"), formatModCombo("C")),
        item("menu:paste", t("menu.paste"), formatModCombo("V")),
        item("menu:select-all", t("menu.selectAll"), formatModCombo("A")),
      ],
    },
    {
      id: "view",
      label: t("menu.view"),
      items: [
        item("menu:nav-tower", t("nav.tower"), formatShortcut("navTower")),
        item("menu:nav-approvals", t("nav.approvals"), formatShortcut("navApprovals")),
        item("menu:nav-ops", t("nav.ops"), formatShortcut("navOps")),
        item("menu:nav-studio", t("nav.studio"), formatShortcut("navStudio")),
        item("menu:nav-market", t("nav.market"), formatShortcut("navMarket")),
        item(
          "menu:toggle-sidebar",
          t("menu.toggleSidebar"),
          formatShortcut("toggleSidebar"),
          { dividerBefore: true }
        ),
        item("menu:toggle-theme", t("menu.toggleTheme"), formatShortcut("toggleTheme")),
        item("menu:toggle-fullscreen", t("menu.toggleFullscreen"), formatShortcut("toggleFullscreen"), {
          dividerBefore: true,
        }),
      ],
    },
    {
      id: "window",
      label: t("menu.window"),
      items: [
        item("menu:minimize", t("menu.minimize")),
        item("menu:toggle-maximize", maximized ? t("menu.restore") : t("menu.maximize")),
        item("menu:close-window", t("menu.closeWindow"), undefined, { dividerBefore: true }),
      ],
    },
    {
      id: "help",
      label: t("menu.help"),
      items: [item("menu:about", t("menu.about"))],
    },
  ];

  return (
    <div className="zf-menubar" role="menubar" aria-label={t("menu.app")}>
      {menus.map((menu) => {
        const open = openMenuId === menu.id;
        return (
          <DropdownMenu
            key={menu.id}
            open={open}
            onOpenChange={(next) => {
              setOpenMenuId((prev) => {
                if (next) return menu.id;
                return prev === menu.id ? null : prev;
              });
            }}
            align="start"
            placement="bottom"
            minWidth={220}
            maxHeight={360}
            className="zf-menubar-dropdown"
            ariaLabel={menu.label}
            items={menu.items}
            trigger={({ ref, toggle, ariaProps }) => (
              <button
                ref={ref}
                type="button"
                role="menuitem"
                className={`zf-menubar-trigger ${open ? "is-open" : ""}`.trim()}
                onMouseEnter={() => {
                  if (openMenuId && openMenuId !== menu.id) {
                    setOpenMenuId(menu.id);
                  }
                }}
                onClick={toggle}
                {...ariaProps}
              >
                {menu.label}
              </button>
            )}
          />
        );
      })}
    </div>
  );
}

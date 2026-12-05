import { Check, Monitor, Moon, Palette, Sun } from "lucide-react";
import { THEME_PRESETS, type AppearanceMode, type DensityMode } from "../../theme/themeConfig";
import { useTheme } from "../../theme/ThemeProvider";
import { Badge } from "./Badge";
import { Button } from "./Button";
import { Field } from "./Input";
import { Modal } from "./Modal";
import { SegmentedControl } from "./SegmentedControl";

export function ThemePopover({
  open,
  onClose,
}: {
  open: boolean;
  onClose: () => void;
}) {
  const { mode, resolvedMode, theme, density, setMode, setTheme, setDensity } = useTheme();

  return (
    <Modal
      open={open}
      onClose={onClose}
      size="lg"
      title={
        <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
          <Palette size={16} />
          外观与主题
        </span>
      }
      footer={
        <Button variant="primary" size="sm" onClick={onClose}>
          完成
        </Button>
      }
    >
      <Field
        label="明暗模式"
        hint={mode === "system" ? (resolvedMode === "dark" ? "暗色" : "亮色") : undefined}
      >
        <SegmentedControl<AppearanceMode>
          fullWidth
          value={mode}
          onChange={setMode}
          options={[
            { value: "dark", label: "暗色", icon: <Moon size={13} /> },
            { value: "light", label: "亮色", icon: <Sun size={13} /> },
            { value: "system", label: "跟随系统", icon: <Monitor size={13} /> },
          ]}
        />
      </Field>

      <Field label="主题预设">
        <div className="zf-theme-grid">
          {THEME_PRESETS.map((preset) => {
            const active = preset.id === theme;
            const sw = preset.preview[resolvedMode];
            return (
              <button
                key={preset.id}
                type="button"
                className={`zf-theme-option ${active ? "is-active" : ""}`.trim()}
                onClick={() => setTheme(preset.id)}
              >
                <div
                  className="zf-theme-preview"
                  style={{ borderColor: sw.border, background: sw.canvas }}
                >
                  <div
                    className="zf-theme-preview-side"
                    style={{
                      background: sw.app,
                      borderRight: `1px solid ${sw.border}`,
                    }}
                  >
                    <div
                      style={{
                        height: 4,
                        width: "65%",
                        borderRadius: 2,
                        background: sw.accent,
                      }}
                    />
                    <div
                      style={{
                        height: 3,
                        width: "85%",
                        borderRadius: 2,
                        background: sw.border,
                      }}
                    />
                    <div
                      style={{
                        height: 3,
                        width: "70%",
                        borderRadius: 2,
                        background: sw.border,
                      }}
                    />
                  </div>
                  <div className="zf-theme-preview-main">
                    <div
                      style={{
                        height: 12,
                        borderRadius: 3,
                        background: sw.surface,
                        border: `1px solid ${sw.border}`,
                      }}
                    />
                    <div style={{ display: "flex", justifyContent: "flex-end" }}>
                      <div
                        style={{
                          height: 8,
                          width: 24,
                          borderRadius: 99,
                          background: sw.accent,
                        }}
                      />
                    </div>
                  </div>
                </div>

                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 6,
                      fontSize: "var(--zf-text-sm)",
                      fontWeight: 600,
                      color: "var(--zf-text-primary)",
                    }}
                  >
                    <span>{preset.name}</span>
                    <span
                      style={{
                        fontSize: "var(--zf-text-2xs)",
                        fontWeight: 400,
                        color: "var(--zf-text-muted)",
                      }}
                    >
                      {preset.subtitle}
                    </span>
                  </div>
                  {active && (
                    <Badge variant="accent">
                      <Check size={11} />
                    </Badge>
                  )}
                </div>
              </button>
            );
          })}
        </div>
      </Field>

      <Field label="信息密度">
        <SegmentedControl<DensityMode>
          fullWidth
          value={density}
          onChange={setDensity}
          options={[
            { value: "comfortable", label: "标准" },
            { value: "compact", label: "紧凑" },
          ]}
        />
      </Field>
    </Modal>
  );
}

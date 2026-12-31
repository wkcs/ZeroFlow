import { Shuffle } from "lucide-react";
import { Button } from "../ui";
import { BOT_AVATAR_PRESETS, BotAvatar } from "./BotAvatar";
import {
  describeGeneratedAvatar,
  formatGeneratedAvatar,
  parseGeneratedAvatarSeed,
  randomAvatarSeed,
} from "./generatedBotAvatar";

interface Props {
  botId: string;
  value?: string | null;
  disabled?: boolean;
  onChange: (avatar: string, label: string) => void;
}

function sameAvatar(a: string | null | undefined, b: string): boolean {
  const left = parseGeneratedAvatarSeed(a);
  const right = parseGeneratedAvatarSeed(b);
  if (left != null || right != null) return left === right;
  return (a ?? "") === b;
}

export function BotAvatarPicker({ botId, value, disabled = false, onChange }: Props) {
  const currentSeed = parseGeneratedAvatarSeed(value);

  const shuffle = () => {
    const seed = randomAvatarSeed(currentSeed ?? undefined);
    const spec = describeGeneratedAvatar(seed);
    onChange(formatGeneratedAvatar(seed), spec.label);
  };

  return (
    <div className="zf-bot-avatar-picker">
      <div className="zf-bot-avatar-block">
        <div className="zf-bot-avatar-block-head">
          <span className="zf-bot-avatar-block-title">内置形象</span>
        </div>
        <div className="zf-bot-avatar-grid" role="group" aria-label="内置形象">
          {BOT_AVATAR_PRESETS.map((preset) => {
            const avatar = `preset:${preset.id}`;
            const selected = sameAvatar(value, avatar);
            return (
              <button
                key={preset.id}
                type="button"
                className={`zf-bot-avatar-option ${selected ? "is-selected" : ""}`.trim()}
                title={preset.label}
                aria-label={preset.label}
                aria-pressed={selected}
                disabled={disabled}
                onClick={() => onChange(avatar, preset.label)}
              >
                <BotAvatar botId={botId || preset.id} avatar={avatar} size={36} />
                <span className="zf-bot-avatar-option-label">{preset.label}</span>
              </button>
            );
          })}
        </div>
      </div>

      <div className="zf-bot-avatar-block-head">
        <span className="zf-bot-avatar-block-title">随机形象</span>
        <Button
          variant="ghost"
          size="sm"
          disabled={disabled}
          title="同一串种子始终画出同一张脸"
          onClick={shuffle}
        >
          <Shuffle size={13} strokeWidth={1.5} />
          换一个
        </Button>
      </div>
    </div>
  );
}

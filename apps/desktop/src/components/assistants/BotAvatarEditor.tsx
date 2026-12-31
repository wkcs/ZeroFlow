import { useEffect, useRef, useState } from "react";
import { Upload } from "lucide-react";
import { Button, Field, Input, toast } from "../ui";
import { BotAvatar, compressImageFileToDataUrl, isImageAvatar } from "./BotAvatar";
import { BotAvatarPicker } from "./BotAvatarPicker";

interface Props {
  botId: string;
  /** 头像位的悬浮说明，一般用助手名称。 */
  title?: string;
  avatar?: string | null;
  disabled?: boolean;
  onChange: (avatar: string | null) => void;
}

/**
 * 助手头像编辑区：大图预览、图片链接、上传，以及内置形象和随机生成。
 * 新建与设置共用，随机结果只更新左侧头像位。
 */
export function BotAvatarEditor({ botId, title, avatar, disabled = false, onChange }: Props) {
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [urlDraft, setUrlDraft] = useState("");

  useEffect(() => {
    setUrlDraft(isImageAvatar(avatar) ? (avatar ?? "").trim() : "");
  }, [avatar]);

  const handleUpload = async (file: File | undefined) => {
    if (!file) return;
    try {
      const dataUrl = await compressImageFileToDataUrl(file);
      onChange(dataUrl);
    } catch (e) {
      toast.err(`上传头像失败：${String(e)}`);
    }
  };

  return (
    <div className="zf-bot-modal-card">
      <div className="zf-asst-section-title">
        <span>助手头像</span>
        <div className="zf-bot-avatar-editor-actions">
          <input
            ref={fileInputRef}
            type="file"
            accept="image/*"
            hidden
            onChange={(e) => {
              const file = e.target.files?.[0];
              void handleUpload(file);
              e.target.value = "";
            }}
          />
          <Button
            variant="secondary"
            size="sm"
            disabled={disabled}
            onClick={() => fileInputRef.current?.click()}
          >
            <Upload size={13} strokeWidth={1.5} /> 上传图片
          </Button>
          <Button variant="ghost" size="sm" disabled={disabled} onClick={() => onChange(null)}>
            恢复默认
          </Button>
        </div>
      </div>
      <div className="zf-bot-avatar-editor-row">
        <BotAvatar botId={botId} avatar={avatar} size={56} title={title || botId} />
        <div className="zf-bot-avatar-editor-url">
          <Field label="自定义图片 URL（可选）" hint="支持 https:// 图片链接或直接上传本地图片">
            <div className="zf-bot-avatar-editor-url-row">
              <Input
                value={urlDraft}
                onChange={(e) => setUrlDraft(e.target.value)}
                placeholder="https://example.com/avatar.png"
              />
              <Button
                variant="secondary"
                size="sm"
                disabled={disabled || !urlDraft.trim()}
                onClick={() => onChange(urlDraft.trim())}
              >
                应用
              </Button>
            </div>
          </Field>
        </div>
      </div>
      <BotAvatarPicker
        botId={botId}
        value={avatar}
        disabled={disabled}
        onChange={(next) => onChange(next)}
      />
    </div>
  );
}

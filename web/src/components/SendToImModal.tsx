import React, { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { useQueryClient } from "@tanstack/react-query";
import {
  CheckCircle2,
  Loader2,
  MessageSquareShare,
  MessagesSquare,
  Plus,
  Send,
  Trash2,
  Webhook,
  X,
} from "lucide-react";
import { rpc } from "../rpc/connection";
import { useAppStore } from "../stores/app";

const IM_TARGETS_STORAGE_KEY = "praxis-im-targets-v1";
const FORUM_TARGET_ID = "__praxis_forum__";

export type ImTargetKind =
  | "feishu"
  | "wecom"
  | "slack"
  | "discord"
  | "telegram"
  | "webhook";

export interface ImWebhookTarget {
  id: string;
  name: string;
  kind: ImTargetKind;
  url: string;
}

export interface SendToImModalProps {
  open: boolean;
  onClose: () => void;
  defaultTitle?: string;
  defaultText: string;
  workspace: string;
  sessionId?: string | null;
}

interface NotifySendResult {
  ok: boolean;
  status: number;
  body: string;
}

const KIND_LABELS: Record<ImTargetKind, string> = {
  feishu: "飞书 / Lark",
  wecom: "企业微信",
  slack: "Slack",
  discord: "Discord",
  telegram: "Telegram Bot",
  webhook: "通用 Webhook",
};

const KIND_URL_PLACEHOLDERS: Record<ImTargetKind, string> = {
  feishu: "https://open.feishu.cn/open-apis/bot/v2/hook/...",
  wecom: "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=...",
  slack: "https://hooks.slack.com/services/...",
  discord: "https://discord.com/api/webhooks/...",
  telegram: "https://api.telegram.org/bot<TOKEN>/sendMessage?chat_id=<CHAT_ID>",
  webhook: "https://example.com/webhook",
};

function inferKindFromUrl(url: string): ImTargetKind {
  try {
    const host = new URL(url.trim()).hostname.toLowerCase();
    if (
      host === "feishu.cn" ||
      host.endsWith(".feishu.cn") ||
      host === "larksuite.com" ||
      host.endsWith(".larksuite.com")
    ) {
      return "feishu";
    }
    if (host === "qyapi.weixin.qq.com") {
      return "wecom";
    }
    if (
      host === "discord.com" ||
      host.endsWith(".discord.com") ||
      host === "discordapp.com" ||
      host.endsWith(".discordapp.com")
    ) {
      return "discord";
    }
    if (host === "hooks.slack.com") {
      return "slack";
    }
    if (host === "api.telegram.org") {
      return "telegram";
    }
  } catch {
    // ignore invalid partial URL while typing
  }
  return "webhook";
}

function loadSavedTargets(): ImWebhookTarget[] {
  try {
    const raw = localStorage.getItem(IM_TARGETS_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (item): item is ImWebhookTarget =>
        Boolean(item) &&
        typeof item === "object" &&
        typeof item.id === "string" &&
        typeof item.name === "string" &&
        typeof item.url === "string" &&
        typeof item.kind === "string",
    );
  } catch {
    return [];
  }
}

function saveTargets(targets: ImWebhookTarget[]): void {
  localStorage.setItem(IM_TARGETS_STORAGE_KEY, JSON.stringify(targets));
}

export const SendToImModal: React.FC<SendToImModalProps> = ({
  open,
  onClose,
  defaultTitle,
  defaultText,
  workspace,
  sessionId,
}) => {
  const pushToast = useAppStore((s) => s.pushToast);
  const queryClient = useQueryClient();

  const [targets, setTargets] = useState<ImWebhookTarget[]>(() => loadSavedTargets());
  const [selectedId, setSelectedId] = useState<string>(FORUM_TARGET_ID);
  const [title, setTitle] = useState("");
  const [text, setText] = useState("");

  const [adding, setAdding] = useState(false);
  const [newName, setNewName] = useState("");
  const [newKind, setNewKind] = useState<ImTargetKind>("feishu");
  const [newUrl, setNewUrl] = useState("");
  const [kindTouched, setKindTouched] = useState(false);

  const [sending, setSending] = useState(false);
  const [feedback, setFeedback] = useState<{
    kind: "ok" | "error";
    message: string;
  } | null>(null);

  useEffect(() => {
    if (!open) return;
    setTargets(loadSavedTargets());
    setTitle(defaultTitle?.trim() || "Praxis 结果分享");
    setText(defaultText);
    setFeedback(null);
    setAdding(false);
  }, [open, defaultTitle, defaultText]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  const handleAddTarget = (e: React.FormEvent) => {
    e.preventDefault();
    const trimmedName = newName.trim();
    const trimmedUrl = newUrl.trim();
    if (!trimmedName) {
      setFeedback({ kind: "error", message: "请输入通道名称" });
      return;
    }
    if (!(trimmedUrl.startsWith("https://") || trimmedUrl.startsWith("http://"))) {
      setFeedback({
        kind: "error",
        message: "Webhook URL 必须以 https:// 或 http:// 开头",
      });
      return;
    }
    const created: ImWebhookTarget = {
      id: `im-${Date.now()}`,
      name: trimmedName,
      kind: newKind,
      url: trimmedUrl,
    };
    const next = [...targets, created];
    setTargets(next);
    saveTargets(next);
    setSelectedId(created.id);
    setAdding(false);
    setNewName("");
    setNewUrl("");
    setNewKind("feishu");
    setKindTouched(false);
    setFeedback(null);
  };

  const handleDeleteTarget = (id: string) => {
    const next = targets.filter((t) => t.id !== id);
    setTargets(next);
    saveTargets(next);
    if (selectedId === id) {
      setSelectedId(FORUM_TARGET_ID);
    }
  };

  const handleSend = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmedText = text.trim();
    const trimmedTitle = title.trim();
    if (!trimmedText) {
      setFeedback({ kind: "error", message: "推送内容不能为空" });
      return;
    }

    setSending(true);
    setFeedback(null);
    try {
      if (selectedId === FORUM_TARGET_ID) {
        const postTitle = trimmedTitle || trimmedText.split(/\r?\n/)[0].slice(0, 60) || "结果分享";
        await rpc.call("forum/post", {
          title: postTitle,
          body: trimmedText,
          workspace: workspace.trim() || undefined,
          category: "share",
          author_kind: "user",
        });
        void queryClient.invalidateQueries({ queryKey: ["forum"] });
        setFeedback({ kind: "ok", message: "已成功发布到 Praxis 论坛（分类：share）" });
        pushToast("ok", "已发布到 Praxis 论坛");
        return;
      }

      const target = targets.find((t) => t.id === selectedId);
      if (!target) {
        setFeedback({ kind: "error", message: "未找到所选推送通道" });
        return;
      }

      const res = await (
        rpc as unknown as {
          call: (
            method: string,
            params: Record<string, unknown>,
          ) => Promise<NotifySendResult>;
        }
      ).call("notify/send", {
        url: target.url,
        title: trimmedTitle || undefined,
        text: trimmedText,
        kind: target.kind,
      });

      if (res.ok) {
        const preview = res.body?.trim() ? `（响应：${res.body.slice(0, 120)}）` : "";
        setFeedback({
          kind: "ok",
          message: `已推送至「${target.name}」[HTTP ${res.status}]${preview}`,
        });
        pushToast("ok", `已推送至「${target.name}」`);
      } else {
        const errMsg = `推送失败 [HTTP ${res.status}]${res.body ? `: ${res.body}` : ""}`;
        setFeedback({ kind: "error", message: errMsg });
        pushToast("error", errMsg);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setFeedback({ kind: "error", message: msg });
      pushToast("error", `推送失败: ${msg}`);
    } finally {
      setSending(false);
    }
  };

  if (!open || typeof document === "undefined") {
    return null;
  }

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label="一键推送至飞书 / IM / 论坛"
      className="fixed inset-0 z-[105] flex items-center justify-center bg-black/70 p-3 backdrop-blur-xs sm:p-6"
      onClick={onClose}
    >
      <div
        className="praxis-animate-in flex max-h-[90dvh] w-full max-w-2xl flex-col overflow-hidden rounded-xl border shadow-2xl"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          color: "var(--text-primary)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div
          className="flex shrink-0 items-center justify-between border-b px-4 py-3"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2">
            <MessageSquareShare size={16} style={{ color: "var(--accent)" }} />
            <span className="text-sm font-semibold">一键推送 · 飞书 / IM / 论坛</span>
            {sessionId && (
              <span
                className="mono rounded px-1.5 py-0.5 text-[10px]"
                style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
              >
                {sessionId.slice(0, 8)}
              </span>
            )}
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded border p-1 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
            title="关闭 (Esc)"
            aria-label="关闭推送弹窗"
          >
            <X size={14} />
          </button>
        </div>

        {/* Body */}
        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4 text-xs">
          {/* Target Selector */}
          <div>
            <div className="mb-2 flex items-center justify-between">
              <span className="text-[11px] font-medium" style={{ color: "var(--text-secondary)" }}>
                选择推送目标
              </span>
              <button
                type="button"
                onClick={() => {
                  setAdding((v) => !v);
                  setFeedback(null);
                }}
                className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--accent)" }}
              >
                <Plus size={12} />
                <span>添加通道</span>
              </button>
            </div>

            <div className="space-y-1.5">
              {/* Built-in Praxis Forum */}
              <button
                type="button"
                onClick={() => {
                  setSelectedId(FORUM_TARGET_ID);
                  setFeedback(null);
                }}
                className="flex w-full items-center justify-between rounded-lg border px-3 py-2 text-left transition-colors"
                style={
                  selectedId === FORUM_TARGET_ID
                    ? {
                        borderColor: "var(--accent-border)",
                        background: "var(--accent-soft)",
                      }
                    : {
                        borderColor: "var(--border-default)",
                        background: "var(--bg-canvas)",
                      }
                }
              >
                <div className="flex items-center gap-2">
                  <MessagesSquare
                    size={14}
                    style={{
                      color:
                        selectedId === FORUM_TARGET_ID
                          ? "var(--accent)"
                          : "var(--text-muted)",
                    }}
                  />
                  <div>
                    <div className="font-medium">发布到 Praxis 论坛</div>
                    <div className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                      同步到团队全局协作论坛（分类：share）
                    </div>
                  </div>
                </div>
                {selectedId === FORUM_TARGET_ID && (
                  <span
                    className="rounded-full px-2 py-0.5 text-[10px] font-medium"
                    style={{ background: "var(--accent)", color: "#fff" }}
                  >
                    已选
                  </span>
                )}
              </button>

              {/* Saved Webhook Targets */}
              {targets.map((target) => {
                const active = selectedId === target.id;
                return (
                  <div
                    key={target.id}
                    className="flex items-center justify-between gap-2 rounded-lg border px-3 py-2 transition-colors"
                    style={
                      active
                        ? {
                            borderColor: "var(--accent-border)",
                            background: "var(--accent-soft)",
                          }
                        : {
                            borderColor: "var(--border-default)",
                            background: "var(--bg-canvas)",
                          }
                    }
                  >
                    <button
                      type="button"
                      onClick={() => {
                        setSelectedId(target.id);
                        setFeedback(null);
                      }}
                      className="flex min-w-0 flex-1 items-center gap-2 text-left"
                    >
                      <Webhook
                        size={14}
                        className="shrink-0"
                        style={{ color: active ? "var(--accent)" : "var(--text-muted)" }}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5">
                          <span className="truncate font-medium">{target.name}</span>
                          <span
                            className="shrink-0 rounded px-1.5 py-0.5 text-[10px]"
                            style={{
                              background: "var(--bg-elevated)",
                              color: "var(--text-secondary)",
                            }}
                          >
                            {KIND_LABELS[target.kind] ?? target.kind}
                          </span>
                        </div>
                        <div
                          className="mono truncate text-[10px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {target.url}
                        </div>
                      </div>
                    </button>
                    <button
                      type="button"
                      onClick={() => handleDeleteTarget(target.id)}
                      className="shrink-0 rounded p-1 opacity-65 hover:bg-[var(--bg-hover)] hover:opacity-100"
                      style={{ color: "var(--danger)" }}
                      title="删除此通道"
                      aria-label={`删除 ${target.name}`}
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                );
              })}
            </div>

            {/* Inline Add Webhook Form */}
            {adding && (
              <form
                onSubmit={handleAddTarget}
                className="mt-2.5 space-y-2.5 rounded-lg border p-3"
                style={{
                  borderColor: "var(--border-default)",
                  background: "var(--bg-canvas)",
                }}
              >
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <div>
                    <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      通道名称 *
                    </label>
                    <input
                      required
                      value={newName}
                      onChange={(e) => setNewName(e.target.value)}
                      placeholder="例如：研发周报群 / 飞书机器人"
                      className="w-full rounded border px-2.5 py-1.5"
                      style={{
                        borderColor: "var(--border-default)",
                        background: "var(--bg-input)",
                      }}
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      通道类型
                    </label>
                    <select
                      value={newKind}
                      onChange={(e) => {
                        setKindTouched(true);
                        setNewKind(e.target.value as ImTargetKind);
                      }}
                      className="w-full rounded border px-2.5 py-1.5"
                      style={{
                        borderColor: "var(--border-default)",
                        background: "var(--bg-input)",
                      }}
                    >
                      <option value="feishu">飞书 / Lark (feishu)</option>
                      <option value="wecom">企业微信 (wecom)</option>
                      <option value="slack">Slack (slack)</option>
                      <option value="discord">Discord (discord)</option>
                      <option value="telegram">Telegram Bot (telegram)</option>
                      <option value="webhook">通用 Webhook (webhook)</option>
                    </select>
                  </div>
                </div>
                <div>
                  <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                    Webhook URL *
                  </label>
                  <input
                    required
                    type="url"
                    value={newUrl}
                    onChange={(e) => {
                      const nextUrl = e.target.value;
                      setNewUrl(nextUrl);
                      if (!kindTouched) {
                        setNewKind(inferKindFromUrl(nextUrl));
                      }
                    }}
                    placeholder={KIND_URL_PLACEHOLDERS[newKind]}
                    className="mono w-full rounded border px-2.5 py-1.5 text-[11px]"
                    style={{
                      borderColor: "var(--border-default)",
                      background: "var(--bg-input)",
                    }}
                  />
                </div>
                <div className="flex justify-end gap-2">
                  <button
                    type="button"
                    onClick={() => setAdding(false)}
                    className="rounded border px-2.5 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    取消
                  </button>
                  <button
                    type="submit"
                    className="rounded px-3 py-1 text-[11px] font-medium text-white"
                    style={{ background: "var(--accent)" }}
                  >
                    保存通道
                  </button>
                </div>
              </form>
            )}
          </div>

          {/* Editable Title & Content */}
          <form onSubmit={handleSend} className="space-y-3">
            <div>
              <label
                htmlFor="send-im-title"
                className="mb-1 block text-[11px] font-medium"
                style={{ color: "var(--text-secondary)" }}
              >
                标题
              </label>
              <input
                id="send-im-title"
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                placeholder="输入消息标题（可选）"
                className="w-full rounded-lg border px-2.5 py-1.5"
                style={{
                  borderColor: "var(--border-default)",
                  background: "var(--bg-input)",
                }}
              />
            </div>

            <div>
              <label
                htmlFor="send-im-text"
                className="mb-1 block text-[11px] font-medium"
                style={{ color: "var(--text-secondary)" }}
              >
                推送正文 *
              </label>
              <textarea
                id="send-im-text"
                rows={7}
                required
                value={text}
                onChange={(e) => setText(e.target.value)}
                placeholder="编辑要推送的内容..."
                className="w-full rounded-lg border px-3 py-2 leading-relaxed"
                style={{
                  borderColor: "var(--border-default)",
                  background: "var(--bg-input)",
                }}
              />
            </div>

            {feedback && (
              <div
                className="flex items-start gap-2 rounded-lg border px-3 py-2 text-[11px]"
                style={
                  feedback.kind === "ok"
                    ? {
                        borderColor: "var(--success, #22c55e)",
                        background: "rgba(34, 197, 94, 0.1)",
                        color: "var(--success, #22c55e)",
                      }
                    : {
                        borderColor: "var(--danger)",
                        background: "rgba(239, 68, 68, 0.1)",
                        color: "var(--danger)",
                      }
                }
              >
                {feedback.kind === "ok" && <CheckCircle2 size={14} className="mt-0.5 shrink-0" />}
                <span className="break-all">{feedback.message}</span>
              </div>
            )}

            <div
              className="flex items-center justify-end gap-2 border-t pt-3"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <button
                type="button"
                onClick={onClose}
                className="rounded-lg border px-3 py-1.5 hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-default)" }}
              >
                关闭
              </button>
              <button
                type="submit"
                disabled={sending || !text.trim()}
                className="inline-flex items-center gap-1.5 rounded-lg px-3.5 py-1.5 font-medium text-white disabled:opacity-50"
                style={{ background: "var(--accent)" }}
              >
                {sending ? (
                  <Loader2 size={13} className="animate-spin" />
                ) : (
                  <Send size={13} />
                )}
                <span>立即推送</span>
              </button>
            </div>
          </form>
        </div>
      </div>
    </div>,
    document.body,
  );
};

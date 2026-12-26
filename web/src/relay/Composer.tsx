import { useRef } from "react";
import { useStore, type StoreApi } from "zustand";
import { ArrowUp, ListPlus, Paperclip, X } from "lucide-react";
import type { RelayRpc } from "./rpc";
import { upload, type Attachment } from "./attachments";

export interface Draft {
  text: string;
  attachment?: Attachment;
  attempt?: { id: string; queued: boolean };
  sending?: string;
  error?: string;
}

interface Props {
  rpc: RelayRpc;
  workspace: string;
  sessionId?: string;
  queue?: boolean;
  enabled: boolean;
  drafts: Drafts;
  onSent: (id: string) => void;
}

export type Drafts = StoreApi<Record<string, Draft>>;

async function sendMessage(
  rpc: RelayRpc,
  workspace: string,
  sessionId: string | undefined,
  text: string,
  attempt: NonNullable<Draft["attempt"]>,
) {
  const common = { workspace, client_msg_id: attempt.id };
  if (attempt.queued && sessionId) {
    await rpc.call("inbox/queue", { ...common, session_id: sessionId, text });
    return sessionId;
  }
  const result = await rpc.call("turn/start", {
    ...common,
    session_id: sessionId,
    turn: { message: text },
  });
  return result.session_id;
}

export async function sendDraft(
  { rpc, workspace, sessionId, queue, drafts }: Omit<Props, "enabled" | "onSent">,
  key: string,
) {
  const draft = drafts.getState()[key];
  if (!draft || draft.sending) return;
  const update = (value: Draft) => drafts.setState({ [key]: value });
  const queued = !!queue;
  // A retry must keep the id and method even if the session changed state.
  const attempt = draft.attempt ?? { id: crypto.randomUUID(), queued };
  const { attachment } = draft;
  let text = draft.text.trim();
  let uploading = !!attachment;
  const sending = (label: string) => update({ ...draft, attempt, sending: label, error: undefined });
  try {
    if (attachment && sessionId) {
      sending("上传中");
      const block = await upload(rpc, sessionId, attachment, (size) =>
        sending(`${Math.round((size * 100) / (attachment.file.size || 1))}%`),
      );
      text = [text, block].filter(Boolean).join("\n\n");
      uploading = false;
    }
    sending("发送中");
    const id = await sendMessage(rpc, workspace, sessionId, text, attempt);
    update({ text: "" });
    return id;
  } catch (err) {
    const error = !rpc.signal.aborted
      ? (err as Error).message
      : uploading
        ? "上传已中断，重试可续传。"
        : "未能确认送达。查看会话后可重试原消息。";
    update({ ...draft, attempt, error });
  }
}

export function Composer({ rpc, workspace, sessionId, queue, enabled, drafts, onSent }: Props) {
  const key = sessionId ?? `new:${workspace}`;
  const input = useRef<HTMLInputElement>(null);
  const draft = useStore(drafts, (state) => state[key]) ?? { text: "" };
  const queued = draft.attempt?.queued ?? !!queue;
  const disabled = !enabled || !!draft.sending || (!draft.text.trim() && !draft.attachment);
  const update = (value: Draft) => drafts.setState({ [key]: value });

  async function submit() {
    if (disabled) return;
    const id = await sendDraft({ rpc, workspace, sessionId, queue, drafts }, key);
    if (id) onSent(id);
  }

  return (
    <form
      className="relay-composer"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      {draft.error && <div role="alert">{draft.error}</div>}
      {draft.attachment && (
        <button
          type="button"
          disabled={!!draft.sending}
          title="移除附件"
          onClick={() => update({ text: draft.text })}
        >
          {draft.attachment.file.name}
          <X size={15} />
        </button>
      )}
      <div className="relay-row">
        {sessionId && (
          <>
            <input
              ref={input}
              type="file"
              hidden
              onChange={(e) => {
                const file = e.target.files?.[0];
                if (file) update({ text: draft.text, attachment: { file, uploadId: crypto.randomUUID() } });
                e.target.value = "";
              }}
            />
            <button
              type="button"
              aria-label="添加附件"
              title="添加附件"
              disabled={!!draft.sending}
              onClick={() => input.current?.click()}
            >
              <Paperclip size={17} />
            </button>
          </>
        )}
        <textarea
          aria-label="消息"
          rows={2}
          readOnly={!!draft.sending}
          value={draft.text}
          onChange={(e) => update({ text: e.target.value, attachment: draft.attachment })}
          placeholder={queued ? "发送消息到队列…" : "输入消息…"}
          onKeyDown={(e) => {
            if (
              e.key === "Enter" &&
              !e.shiftKey &&
              !e.nativeEvent.isComposing &&
              e.keyCode !== 229 &&
              !matchMedia("(pointer: coarse)").matches
            ) {
              e.preventDefault();
              if (!e.repeat) void submit();
            }
          }}
        />
        <button className="relay-primary" disabled={disabled}>
          {queued ? <ListPlus size={17} /> : <ArrowUp size={17} />}
          {draft.sending || (draft.attempt ? "重试" : queued ? "排队" : "发送")}
        </button>
      </div>
    </form>
  );
}

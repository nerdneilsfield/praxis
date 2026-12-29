import { useState } from "react";
import { toast } from "sonner";
import { useConnection } from "../../rpc/connection";
import { copyText } from "../../utils/clipboard";
import {
  connectedSource,
  insertQuote,
  messageId,
  messageReferences,
  quoteMessage,
  readMessage,
} from "./messageReference";

interface CopyProps {
  sessionId: string;
  seq: number;
  className?: string;
  text?: string;
  selection?: boolean;
}

export function CopyMessageId({ sessionId, seq, className, text, selection }: CopyProps) {
  const conn = useConnection();
  if (seq < 1) return null;
  async function copy() {
    try {
      const id = await messageId(conn, sessionId, seq);
      if (!(await copyText(text ? quoteMessage(id, text) : id))) throw new Error("复制失败");
      toast.success(text ? "已复制带来源的引用" : "已复制消息 ID，可粘贴到其他对话或历史搜索", {
        id: "message-copy",
        style: { pointerEvents: "none" },
        duration: 1800,
      });
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    }
  }
  return (
    <button type="button" className={className} onClick={copy}>
      {text ? (selection ? "复制选区引用" : "复制引用") : "复制全局消息 ID"}
    </button>
  );
}

export function DraftReferences({ sessionId, text }: { sessionId: string; text: string }) {
  const conn = useConnection();
  const [loading, setLoading] = useState<number>();
  if (!text.includes("@message:")) return null;
  const refs = messageReferences(text);
  if (!refs.length) return null;

  async function insert(ref: (typeof refs)[number]) {
    setLoading(ref.index);
    try {
      const { text: body } = await readMessage(conn, ref);
      if (!body.trim()) throw new Error("这条消息没有可引用的文字");
      const store = conn.store.getState();
      if (
        store.drafts[sessionId]?.text !== text ||
        store.drafts[sessionId]?.queueEdit ||
        store.submittingSessions.has(sessionId)
      )
        return;
      store.setDraftText(sessionId, insertQuote(text, ref, body));
    } catch (err) {
      conn.store.getState().pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(undefined);
    }
  }
  return (
    <div className="max-h-28 overflow-y-auto px-2 text-xs text-[var(--text-muted)]">
      {refs.map((ref) => (
        <div key={ref.index} className="flex items-center gap-2">
          <span className="min-w-0 flex-1 truncate" title={ref.id}>
            仅 ID · {connectedSource(ref.host)?.label ?? ref.host.slice(0, 8)} · {ref.session_id.slice(0, 8)}{" "}
            #{ref.seq}
          </span>
          <button
            type="button"
            className="min-h-8 shrink-0 text-[var(--accent)]"
            disabled={loading !== undefined}
            onClick={() => void insert(ref)}
          >
            {loading === ref.index ? "读取中…" : "引用原文"}
          </button>
        </div>
      ))}
    </div>
  );
}

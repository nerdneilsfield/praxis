import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Square } from "lucide-react";
import type { SessionEvent, SessionPendingResult, SessionSummary } from "../rpc/types.generated";
import type { PendingDecisionItem } from "../stores/app";
import type { RelayRpc } from "./rpc";
import { Composer, type Drafts } from "./Composer";
import { Messages } from "./Messages";
import { Decision } from "./Decision";

interface Props {
  session: SessionSummary;
  rpc: RelayRpc;
  online: boolean;
  drafts: Drafts;
  decisions: PendingDecisionItem[];
}

export function Conversation({ session, rpc, online, drafts, decisions }: Props) {
  const session_id = session.session_id;
  const [events, setEvents] = useState<SessionEvent[]>([]);
  const [more, setMore] = useState(false);
  const [loading, setLoading] = useState(false);
  const [live, setLive] = useState<RelayRpc>();
  const [busy, setBusy] = useState(session.state === "running");
  const [turn, setTurn] = useState(session.turn_id);
  const [stream, setStream] = useState("");
  const [pending, setPending] = useState<SessionPendingResult>();
  const [reload, retry] = useState(0);
  const [revision, refresh] = useState(0);
  const [error, setError] = useState("");
  const [cancelling, setCancelling] = useState(false);
  const [actionError, setActionError] = useState("");
  const after = useRef<number | undefined>(undefined);
  const scroll = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  const enabled = online && live === rpc;
  const canMessage = rpc.permissions.includes("message");

  useEffect(() => {
    if (!online) return;
    let disposed = false;
    let unsubscribe: (() => void) | undefined;
    let raf = 0;
    let text = "";
    const stale = () => disposed || rpc.signal.aborted;
    setError("");
    setLive(undefined);
    setPending(undefined);
    async function attach() {
      if (after.current === undefined) {
        const page = await rpc.call("session/historyPage", { session_id, limit: 80, timeline: true });
        if (stale()) return;
        setEvents(page.events);
        setMore(page.has_more);
        after.current = page.events.at(-1)?.seq ?? 0;
      }
      const stop = await rpc.subscribe("session/subscribe", { session_id, after: after.current }, (n) => {
        if (stale()) return;
        if (n.type === "event") {
          if (n.seq <= after.current!) return;
          after.current = n.seq;
          if (
            [
              "user_message",
              "model_output",
              "turn_finished",
              "turn_failed",
              "turn_cancelled",
              "execution_finished",
              "result_published",
            ].includes(n.kind)
          )
            setEvents((list) => [...list, n]);
          if (n.kind.startsWith("inbox_") || n.kind === "user_message") refresh((i) => i + 1);
          if (n.kind === "turn_started") {
            setBusy(true);
            setTurn(n.turn_id);
          } else if (["turn_finished", "turn_failed", "turn_cancelled"].includes(n.kind)) {
            setBusy(false);
            setTurn(null);
          } else if (n.kind !== "model_output" && n.kind !== "model_retry") return;
          text = "";
        } else if (n.type === "state") {
          setBusy(n.busy);
          setTurn(n.turn_id);
          if (n.caught_up) setLive(rpc);
          const bytes = new TextEncoder().encode(n.progress?.text ?? "");
          text = new TextDecoder().decode(bytes.subarray(n.committed_text ?? 0));
        } else if (n.type === "delta") {
          text += n.delta;
          if (!raf)
            raf = requestAnimationFrame(() => {
              raf = 0;
              setStream(text);
            });
          return;
        } else return;
        setStream(text);
      });
      if (stale()) stop();
      else unsubscribe = stop;
    }
    void attach().catch((err) => {
      if (!stale()) setError(err.message);
    });
    return () => {
      disposed = true;
      cancelAnimationFrame(raf);
      unsubscribe?.();
    };
  }, [rpc, online, session_id, reload]);

  useEffect(() => {
    if (!online) return;
    let stale = false;
    void rpc.call("session/pending", { session_id }).then(
      (result) => {
        if (!stale) setPending(result);
      },
      (err) => {
        if (!stale && !rpc.signal.aborted) setError(err.message);
      },
    );
    return () => {
      stale = true;
    };
  }, [rpc, online, session_id, revision, reload]);

  useLayoutEffect(() => {
    const el = scroll.current;
    if (el && follow.current) el.scrollTop = el.scrollHeight;
  }, [events, stream, pending, busy]);

  async function earlier() {
    setLoading(true);
    try {
      const page = await rpc.call("session/historyPage", {
        session_id,
        before: events[0].seq,
        limit: 80,
        timeline: true,
      });
      follow.current = false;
      setEvents((list) => [...page.events, ...list]);
      setMore(page.has_more);
    } catch (err) {
      setActionError((err as Error).message);
    } finally {
      setLoading(false);
    }
  }

  async function cancel() {
    if (!turn || !enabled || !canMessage) return;
    setActionError("");
    setCancelling(true);
    try {
      await rpc.call("turn/cancel", { session_id, turn_id: turn });
    } catch (err) {
      setActionError(
        rpc.signal.aborted ? "取消结果未确认，请先查看当前回合状态。" : (err as Error).message,
      );
    } finally {
      setCancelling(false);
    }
  }

  return (
    <>
      <div
        ref={scroll}
        className="relay-scroll"
        onScroll={(e) => {
          const el = e.currentTarget;
          follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 64;
        }}
      >
        <div className="relay-thread">
          {more && (
            <button disabled={loading || !online} onClick={() => void earlier()}>
              {loading ? "加载中…" : "加载更早消息"}
            </button>
          )}
          <Messages events={events} rpc={rpc} sessionId={session_id} workspace={session.workspace} />
          {stream && <div className="relay-stream">{stream}</div>}
          {!events.length && !stream && <p>{enabled ? "暂无消息" : "正在同步会话…"}</p>}
        </div>
      </div>
      <div className="relay-dock">
        {error && (
          <p role="alert">
            {error}
            <button disabled={!online} onClick={() => retry((i) => i + 1)}>
              重新同步
            </button>
          </p>
        )}
        {actionError && (
          <p role="alert">
            {actionError}
            <button onClick={() => setActionError("")}>关闭</button>
          </p>
        )}
        {decisions.map((item) => (
          <Decision key={item.decision_id} item={item} rpc={rpc} enabled={enabled} />
        ))}
        {pending && (pending.paused || pending.pending.length > 0) && (
          <details>
            <summary>
              队列中有 {pending.pending.length} 条消息{pending.paused && "，已暂停"}
            </summary>
            {pending.pending.map((item) => (
              <p key={item.seq}>{item.text || "图片消息"}</p>
            ))}
          </details>
        )}
        {busy && (
          <div className="relay-row">
            <small>{enabled ? "正在运行" : "正在同步状态…"}</small>
            {canMessage && (
              <button disabled={!enabled || !turn || cancelling} onClick={() => void cancel()}>
                <Square size={13} />
                取消回合
              </button>
            )}
          </div>
        )}
        {canMessage && (
          <Composer
            rpc={rpc}
            enabled={enabled && !!pending}
            workspace={session.workspace}
            sessionId={session_id}
            queue={busy || pending?.paused}
            drafts={drafts}
            onSent={() => {
              follow.current = true;
              refresh((n) => n + 1);
            }}
          />
        )}
      </div>
    </>
  );
}

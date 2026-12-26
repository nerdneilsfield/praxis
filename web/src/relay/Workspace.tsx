import { useEffect, useRef, useState } from "react";
import { createStore, useStore } from "zustand";
import {
  ArrowLeft,
  ChevronLeft,
  Info,
  MessageSquareText,
  RefreshCw,
  Search,
  ShieldCheck,
  SquarePen,
} from "lucide-react";
import { HankoMark } from "../components/HankoMark";
import type { SessionSummary } from "../rpc/types.generated";
import type { PendingDecisionItem } from "../stores/app";
import type { Host } from "./transport";
import type { RelayRpc } from "./rpc";
import { Conversation } from "./Conversation";
import { Composer, type Draft } from "./Composer";

interface Props {
  host: Host;
  rpc: RelayRpc;
  online: boolean;
  error: string;
  reconnect: () => void;
}

function title(session: SessionSummary) {
  return session.name || session.title || session.session_id;
}

function status(session: SessionSummary) {
  if (session.waiting) return "待确认";
  if (session.state === "running") return "运行中";
  if (session.failed) return "失败";
  if (session.pending) return `${session.pending} 条待发送`;
  return "";
}

function SessionInfo({ rpc, session }: { rpc: RelayRpc; session: SessionSummary }) {
  const [info, setInfo] = useState("");
  const [visible, show] = useState(false);
  useEffect(() => {
    if (!visible || rpc.signal.aborted) return;
    let stale = false;
    setInfo("正在读取…");
    void rpc.call("session/show", { session_id: session.session_id }).then(
      (value) => {
        if (stale) return;
        const { model, effort, mode, sandbox } = value as Record<string, string>;
        setInfo(
          [model, effort, mode && "模式 " + mode, sandbox && "沙箱 " + sandbox].filter(Boolean).join(" / "),
        );
      },
      (error) => {
        if (!stale) setInfo(error.message);
      },
    );
    return () => {
      stale = true;
    };
  }, [visible, rpc, session.session_id]);
  return (
    <>
      <button
        title="会话详情"
        aria-label="会话详情"
        aria-expanded={visible}
        onClick={() => show((v) => !v)}
      >
        <Info size={17} />
      </button>
      {visible && (
        <small className="relay-info">
          {session.workspace}
          <br />
          {session.session_id}
          <br />
          {info}
        </small>
      )}
    </>
  );
}

export function Workspace({ host, rpc, online, error, reconnect }: Props) {
  const [drafts] = useState(() => createStore<Record<string, Draft>>(() => ({})));
  const [sessions, setSessions] = useState<SessionSummary[]>();
  const [workspaces, setWorkspaces] = useState<string[]>([]);
  const [workspace, setWorkspace] = useState("");
  const newDraftSending = useStore(drafts, (state) => !!state[`new:${workspace}`]?.sending);
  const [selected, select] = useState<string>();
  const [query, setQuery] = useState("");
  const [loadError, setLoadError] = useState("");
  const [workspaceError, setWorkspaceError] = useState("");
  const [watchError, setWatchError] = useState("");
  const [watchReady, setWatchReady] = useState<RelayRpc>();
  const [decisions, setDecisions] = useState<PendingDecisionItem[]>([]);
  const cursor = useRef(0);
  const openDecisions = useRef(new Map<string, PendingDecisionItem>());
  const canMessage = rpc.permissions.includes("message");
  const canDecide = rpc.permissions.includes("decide");
  const active = sessions?.find((s) => s.session_id === selected);
  const creating = selected === "" && canMessage;
  const [revision, refresh] = useState(0);
  const request = useRef(0);
  const lastResult = useRef(0);

  useEffect(() => {
    if (!online) return;
    const sequence = ++request.current;
    void rpc.call("sessions/list", { all: true }).then(
      ({ sessions }) => {
        if (!rpc.signal.aborted && sequence > lastResult.current) {
          lastResult.current = sequence;
          setSessions(sessions);
          setLoadError("");
        }
      },
      (err) => {
        if (!rpc.signal.aborted && sequence > lastResult.current) setLoadError(err.message);
      },
    );
  }, [rpc, online, revision]);

  useEffect(() => {
    setWorkspaceError("");
    if (!online || !canMessage) return;
    void rpc.call("workspace/list", {}).then(
      ({ workspaces }) => {
        if (rpc.signal.aborted) return;
        setWorkspaces(workspaces);
        setWorkspace((prev) => (workspaces.includes(prev) ? prev : (workspaces[0] ?? "")));
      },
      (err) => {
        if (!rpc.signal.aborted) setWorkspaceError(err.message);
      },
    );
  }, [rpc, online, canMessage]);

  useEffect(() => {
    setWatchReady(undefined);
    setWatchError("");
    if (!online) return;
    let caughtUp = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    function scheduleRefresh() {
      if (timer) return;
      timer = setTimeout(() => {
        timer = undefined;
        refresh((n) => n + 1);
      }, 450);
    }
    void rpc
      .subscribe("events/watch", { after: cursor.current }, (event) => {
        if (event.type === "state") {
          caughtUp = event.caught_up;
          setWatchReady(caughtUp ? rpc : undefined);
          setDecisions([...openDecisions.current.values()]);
          scheduleRefresh();
          return;
        }
        if (event.cursor <= cursor.current) return;
        cursor.current = event.cursor;
        if (event.kind === "decision_opened" || event.kind === "decision_resolved") {
          const data = event.payload as PendingDecisionItem;
          if (event.kind === "decision_resolved") openDecisions.current.delete(data.decision_id);
          else openDecisions.current.set(data.decision_id, { ...data, session_id: event.session_id });
          if (caughtUp) setDecisions([...openDecisions.current.values()]);
        }
        if (caughtUp) scheduleRefresh();
      })
      .catch((err) => {
        if (!rpc.signal.aborted) setWatchError(`实时列表不可用，${err.message}`);
      });
    // The global watch has exactly the lifetime of this connection.
    return () => clearTimeout(timer);
  }, [rpc, online]);

  const matches = sessions?.filter((s) =>
    [s.name, s.title, s.workspace, s.session_id]
      .join(" ")
      .toLowerCase()
      .includes(query.trim().toLowerCase()),
  );
  const goBack = () => select(undefined);
  const back = (
    <button className="relay-back" aria-label="返回会话列表" onClick={goBack}>
      <ChevronLeft size={21} />
    </button>
  );
  return (
    <main className="relay relay-workspace" data-open={selected !== undefined}>
      <header className="relay-bar">
        <a href="/" title="切换主机">
          <ArrowLeft size={16} />
          <HankoMark size={22} />
          <strong className="truncate">{host.name}</strong>
        </a>
        {online ? (
          <span>
            <ShieldCheck size={16} />
            已连接{!canMessage && !canDecide && " / 只读"}
            {canMessage && " / 可发送"}
            {canDecide && " / 可审批"}
          </span>
        ) : (
          <button onClick={reconnect}>
            <RefreshCw size={15} />
            重新连接
          </button>
        )}
      </header>
      {(error || loadError || watchError || workspaceError) && (
        <div role="alert" className="relay-error">
          {error || loadError || watchError || workspaceError}{" "}
          {online && <button onClick={reconnect}>重新连接</button>}
        </div>
      )}
      <div className="relay-body">
        <aside>
          <div className="relay-row">
            <h2>会话</h2>
            <button
              aria-label="刷新会话"
              title="刷新会话"
              disabled={!online}
              onClick={() => refresh((n) => n + 1)}
            >
              <RefreshCw size={16} />
            </button>
            {canMessage && (
              <button onClick={() => select("")} disabled={!online}>
                <SquarePen size={16} />
                新会话
              </button>
            )}
          </div>
          <label className="relay-search">
            <Search size={16} />
            <input
              type="search"
              aria-label="搜索会话或项目"
              placeholder="搜索会话或项目"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </label>
          <nav aria-label="会话列表">
            {matches?.map((s) => (
              <button
                key={s.session_id}
                aria-current={s.session_id === selected}
                onClick={() => select(s.session_id)}
              >
                <strong className="truncate">{title(s)}</strong>
                <span className="relay-row">
                  <span className="truncate" title={s.workspace}>
                    {s.workspace.split("/").at(-1) || s.workspace}
                  </span>
                  <small>{status(s)}</small>
                </span>
              </button>
            ))}
            {!matches?.length && (
              <p>{!sessions ? "正在读取会话…" : query ? "没有匹配的会话" : "暂无可见会话"}</p>
            )}
          </nav>
          <small>远程访问不提供终端、端口预览或文件编辑。</small>
        </aside>
        <section className="relay-chat">
          {creating ? (
            <>
              <div className="relay-row relay-heading">
                {back}
                <h2>新会话</h2>
              </div>
              <div className="relay-empty">
                {workspaces.length ? (
                  <label>
                    选择工作区
                    <select
                      disabled={newDraftSending || !online}
                      value={workspace}
                      onChange={(e) => setWorkspace(e.target.value)}
                    >
                      {workspaces.map((w) => (
                        <option key={w}>{w}</option>
                      ))}
                    </select>
                  </label>
                ) : (
                  <p>暂无可用工作区，请在主机上信任项目后重新连接。</p>
                )}
              </div>
              {workspace && (
                <Composer
                  key={workspace}
                  workspace={workspace}
                  rpc={rpc}
                  enabled={online}
                  drafts={drafts}
                  onSent={(id) => {
                    refresh((n) => n + 1);
                    select((prev) => (prev === "" ? id : prev));
                  }}
                />
              )}
            </>
          ) : active ? (
            <>
              <div className="relay-row relay-heading">
                {back}
                <div className="min-w-0">
                  <h2 className="truncate">{title(active)}</h2>
                  <small className="block truncate" title={active.workspace}>
                    {active.workspace}
                  </small>
                </div>
                <SessionInfo key={active.session_id} rpc={rpc} session={active} />
              </div>
              <Conversation
                key={active.session_id}
                session={active}
                rpc={rpc}
                online={online}
                drafts={drafts}
                decisions={
                  online && watchReady === rpc ? decisions.filter((d) => d.session_id === selected) : []
                }
              />
            </>
          ) : (
            <>
              {selected !== undefined && back}
              <div className="relay-empty">
                <MessageSquareText size={36} />
                {selected ? "正在查找会话，请尝试刷新列表。" : "选择会话查看消息"}
              </div>
            </>
          )}
        </section>
      </div>
    </main>
  );
}

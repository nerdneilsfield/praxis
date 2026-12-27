import { createStore, useStore } from "zustand";
import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Copy, RefreshCw, X } from "lucide-react";
import { rpc, useConnection } from "../../rpc/connection";
import { isActiveConnection } from "../../rpc/active";
import type { SessionSummary } from "../../rpc/types.generated";
import { copyText } from "../../utils/clipboard";
import { BotTakeover } from "./BotTakeover";
import { botName } from "./botModel";
import {
  deliveryRequest,
  needsReceiptRefresh,
  operationNames,
  scopeNames,
  targetSnapshot,
  reviewSubject,
  type Action,
  type TaskReceipt,
  type ReviewEvidence,
  type Scope,
  type BoundTarget,
  fingerprint,
  parseSource,
  parseTarget,
  sourceCard,
  deliveryStatus,
  recordDelivery,
  resultLabel,
  oversizedError,
  targetCard,
  type Delivery,
  type Grant,
  type Outbox,
} from "./delivery";

const field =
  "block w-full rounded-md border border-[var(--border-default)] bg-[var(--bg-canvas)] p-2 text-sm";
const button =
  "inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-[var(--border-default)] px-3 text-xs hover:bg-black/5 disabled:opacity-40 dark:hover:bg-white/5";
const primary = `${button} bg-[var(--signal-soft)] text-[var(--signal)]`;
const section = "space-y-3 border-t border-[var(--border-subtle)] pt-4";
const muted = "text-xs leading-5 text-[var(--text-muted)]";

type Props = { bot?: SessionSummary; chats: SessionSummary[]; onClose: () => void };

export function BotDelivery(props: Props) {
  const conn = useConnection();
  return <DeliveryDialog key={`${conn.generation}:${props.bot?.session_id ?? "receive"}`} {...props} />;
}

function DeliveryDialog({ bot, chats, onClose }: Props) {
  const conn = useConnection();
  const generation = conn.generation;
  const dialog = useRef<HTMLDialogElement>(null);
  const botId = bot?.session_id;
  const [identity, setIdentity] = useState("");
  const [grants, setGrants] = useState<Grant[]>([]);
  const [outbox, setOutbox] = useState<Outbox>({ targets: [], deliveries: [] });
  const [raw, setRaw] = useState("");
  const [chatId, setChatId] = useState("");
  const [address, setAddress] = useState("");
  // Keep unfinished work on this connection when the user opens the target Chat.
  const draftKey = ["bot-delivery-draft", botId];
  type Draft = {
    grantId: string;
    drafts: Record<string, string>;
    pending?: ReturnType<typeof deliveryRequest>;
  };
  const { data: store } = useQuery(
    {
      queryKey: draftKey,
      enabled: false,
      initialData: () => createStore<Draft>(() => ({ grantId: "", drafts: {} })),
      gcTime: Infinity, // Cleared with this connection, including any unconfirmed request ID.
    },
    conn.queryClient,
  );
  const { grantId, drafts, pending } = useStore(store);
  const text = drafts[grantId] ?? "";
  function editText(key: string, value: string) {
    store.setState((old) => ({ drafts: { ...old.drafts, [key]: value } }));
  }
  function setGrantId(grantId: string) {
    if (dialog.current?.open && !store.getState().pending) store.setState({ grantId });
  }
  const [scopes, setScopes] = useState<Scope[]>(["send"]);
  const [filter, setFilter] = useState("");
  const [lookup, setLookup] = useState("");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const source = !bot ? parseSource(raw) : null;
  const target = botId ? parseTarget(raw, botId) : null;
  const selected = outbox.targets.find((t) => t.grant_id === grantId);
  const snapshot = selected && targetSnapshot(selected, outbox.deliveries);
  const matches = outbox.targets.filter((t) => {
    if (!filter.trim() || t === selected) return true;
    const { working, scopes } = targetSnapshot(t, outbox.deliveries);
    return [
      t.session_id,
      t.grant_id,
      t.target_key,
      fingerprint(t.target_key),
      working == null ? "状态未知" : working ? "执行中" : "空闲",
      ...(scopes ?? []).map((s) => scopeNames[s]),
    ].some((v) => v.toLowerCase().includes(filter.trim().toLowerCase()));
  });
  const allowed = (scope: Scope) => snapshot?.scopes?.includes(scope);
  const eligible = chats.filter(
    (c) => !c.archived_at && !c.parent && !c.bot_scope && c.bot_instructions == null,
  );
  const chat = eligible.find((c) => c.session_id === chatId);

  async function call<T>(params: Record<string, unknown>): Promise<T> {
    if (!isActiveConnection(conn, generation)) throw new Error("主机已切换");
    return (await rpc.call("bot/delivery", params)) as T;
  }
  async function run(action: () => Promise<void>, failure = "操作未确认，请刷新核对主机连接及授权。") {
    setBusy(true);
    setNotice("");
    setError("");
    try {
      await action();
    } catch {
      setError(failure);
    } finally {
      setBusy(false);
    }
  }
  // A hidden workspace continues following its own Bot. Writes still use call().
  async function readOutbox(id: string) {
    return (await conn.client.call("bot/delivery", { op: "list", bot_id: id })) as Outbox;
  }
  async function refresh() {
    if (botId) {
      const list = await readOutbox(botId);
      if (!dialog.current?.open) return;
      setOutbox(list);
      const { grantId, pending } = store.getState();
      if (!grantId && !pending && list.targets.length === 1) setGrantId(list.targets[0].grant_id);
      if (pending && list.deliveries.some((row) => row.delivery_id === pending.delivery_id)) {
        clearDraft(pending);
      }
    } else setGrants((await call<{ grants: Grant[] }>({ op: "grants" })).grants);
  }
  useEffect(() => {
    dialog.current?.showModal();
    let active = true;
    queueMicrotask(() => {
      if (active) void run(refresh, "无法读取跨机投递，请确认当前主机已开放管理接口。");
    });
    return () => {
      active = false;
    };
  }, []);

  async function copy(value: string) {
    if (await copyText(value)) setNotice("已复制配对信息，请通过可信渠道交给对方并核对指纹。");
    else setError("无法复制，请检查剪贴板权限。");
  }
  function record(row: Delivery) {
    setOutbox((old) => recordDelivery(old, row));
    setLookup(row.delivery_id);
  }
  function textKey(request: ReturnType<typeof deliveryRequest>) {
    return request.op === "review"
      ? JSON.stringify([request.grant_id, request.parent_id, request.review_version])
      : request.grant_id;
  }
  function clearDraft(request: ReturnType<typeof deliveryRequest>) {
    store.setState((old) => {
      if (old.pending?.delivery_id !== request.delivery_id) return old;
      const next = { ...old.drafts };
      if ("text" in request && next[textKey(request)] === request.text) delete next[textKey(request)];
      return { ...old, drafts: next, pending: undefined };
    });
  }
  function submit(destination: BoundTarget, request: ReturnType<typeof deliveryRequest>) {
    const current = store.getState();
    if (busy || destination.grant_id !== request.grant_id || current.grantId !== request.grant_id) return;
    if (
      current.pending
        ? current.pending.delivery_id !== request.delivery_id
        : pending || ("text" in request && current.drafts[textKey(request)] !== request.text)
    )
      return;
    const label = operationNames[request.op];
    const detail = [
      `${label} · Chat ${destination.session_id}`,
      `主机指纹 ${fingerprint(destination.target_key)} · 授权 ${destination.grant_id}`,
      request.op === "create" && "将使用该 Chat 的工作区创建独立 Chat，新 Chat 仅继承发送权限。",
      "turn_id" in request && `回合 ${request.turn_id}`,
      "parent_id" in request && `原投递 ${request.parent_id}`,
      "review_version" in request && `差异版本 ${request.review_version}`,
      "text" in request && request.text,
    ]
      .filter(Boolean)
      .join("\n");
    if (!["discover", "status", "result"].includes(request.op) && !window.confirm(detail)) return;
    store.setState({ pending: request });
    setLookup(request.delivery_id);
    void run(async () => {
      let row: Delivery;
      try {
        row = await call<Delivery>(request);
      } catch (error) {
        if (!oversizedError(error)) throw error;
        store.setState((old) =>
          old.pending?.delivery_id === request.delivery_id ? { ...old, pending: undefined } : old,
        );
        setError("请求超限，已被拒绝。请缩短正文后重新确认。");
        return;
      }
      record(row);
      clearDraft(request);
      setNotice(`${label} · ${deliveryStatus(row)}。刷新查看目标主机的回执。`);
    }, "登记尚未确认。请先查询原 ID，重试会沿用原请求。");
  }
  function send(action: Action) {
    if (!selected || !botId || pending) return;
    submit(selected, deliveryRequest(botId, selected.grant_id, action));
  }
  function get(id: string) {
    void run(async () => {
      const row = await call<Delivery>({ op: "get", bot_id: botId, delivery_id: id });
      record(row);
      if (pending?.delivery_id === row.delivery_id) clearDraft(pending);
    }, "暂未查到投递，请核对主机、Bot 和投递 ID。");
  }
  useEffect(() => {
    if (!botId || busy) return;
    const reconnect = conn.client.onConnected(() => void run(refresh));
    let active = true;
    const timer =
      outbox.deliveries.some(needsReceiptRefresh) && !pending
        ? window.setTimeout(async () => {
            try {
              const list = await readOutbox(botId);
              if (active) setOutbox(list);
            } catch {
              if (active) setError("回执刷新失败，请重新查询。");
            }
          }, 3000)
        : undefined;
    return () => {
      active = false;
      reconnect();
      window.clearTimeout(timer);
    };
  }, [outbox, busy, pending, botId, conn]);
  return (
    <dialog
      ref={dialog}
      onCancel={onClose}
      aria-label="跨机投递"
      className="m-auto w-[min(38rem,94vw)] rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-sm text-[var(--text-primary)] shadow-xl backdrop:bg-black/40"
    >
      <div className="flex max-h-[90dvh] flex-col p-4 [overflow-wrap:anywhere]">
        <header className="flex items-center justify-between gap-2 pb-3">
          <div>
            <h2 className="font-semibold">{bot ? `${botName(bot)} · 直接派发与审阅` : "跨机接收授权"}</h2>
            <p className={muted}>
              当前主机 {conn.key}
              {bot && ` · Bot ${botId}`}
            </p>
          </div>
          <button className={button} disabled={busy} onClick={() => void run(refresh)}>
            <RefreshCw size={14} />
            刷新
          </button>
          <button aria-label="关闭" className={button} onClick={onClose}>
            <X size={16} />
          </button>
        </header>
        {error && (
          <p role="alert" className="pb-2 text-xs text-[var(--danger)]">
            {error}
          </p>
        )}
        {notice && (
          <p role="status" className="pb-2 text-xs text-[var(--signal)]">
            {notice}
          </p>
        )}
        <fieldset disabled={busy} className="min-h-0 min-w-0 space-y-4 overflow-y-auto">
          <details className={section} open={!bot || !outbox.targets.length}>
            <summary className="cursor-pointer">
              {bot ? "添加或更新授权目标" : "授权 Bot 管理本机 Chat"}
            </summary>
            <p className={muted}>
              {bot
                ? "将 Bot 身份交给接收主机。对方在 Bots 列表的“跨机接收”中选择 Chat 授权。"
                : "仅授权可信 Bot。对方可查看目标状态，并按勾选范围管理 Chat。接收主机需开启投递监听。"}
            </p>
            <button
              className={button}
              onClick={() =>
                void run(async () =>
                  setIdentity(
                    (
                      await call<{ public_key: string }>({
                        op: "identity",
                        ...(botId ? { bot_id: botId } : {}),
                      })
                    ).public_key,
                  ),
                )
              }
            >
              读取{bot ? "Bot" : "接收主机"}身份
            </button>
            {identity && (
              <>
                <p className="font-mono text-xs">身份指纹 {fingerprint(identity)}</p>
                {botId && (
                  <button
                    className={button}
                    onClick={() => void run(() => copy(sourceCard(botId, identity)))}
                  >
                    <Copy size={14} />
                    复制 Bot 身份
                  </button>
                )}
              </>
            )}
            <label className="block space-y-1">
              <span>{bot ? "绑定接收主机" : "授权来源 Bot"}</span>
              <input
                className={field}
                type="text"
                autoComplete="off"
                onPaste={(e) => {
                  e.preventDefault();
                  setRaw(e.clipboardData.getData("text"));
                  setAddress("");
                  setChatId("");
                  setScopes(["send"]);
                }}
                placeholder={bot ? "粘贴接收主机的授权信息" : "粘贴发送方的 Bot 身份"}
                onChange={() => setRaw("")}
                value={raw ? "已粘贴配对信息，可重新粘贴替换" : ""}
              />
            </label>
            {raw && !source && !target && (
              <p role="alert" className={muted}>
                配对信息无效或与当前 Bot 不符。
              </p>
            )}
            {source && (
              <>
                <p className={muted}>
                  来源 Bot {source.bot_id}
                  <br />
                  指纹 {fingerprint(source.source_key)}
                </p>
                <select
                  className={field}
                  aria-label="接收 Chat"
                  value={chatId}
                  onChange={(e) => {
                    setChatId(e.target.value);
                    if (eligible.find((c) => c.session_id === e.target.value)?.backend === "acp") {
                      setScopes((current) => current.filter((scope) => scope !== "create"));
                    }
                  }}
                >
                  <option value="">选择当前主机的普通 Chat</option>
                  {eligible.map((c) => (
                    <option key={c.session_id} value={c.session_id}>
                      {c.name || c.title} · {c.session_id}
                    </option>
                  ))}
                </select>
                <fieldset className="space-y-2">
                  <legend>授权范围</legend>
                  <p className={muted}>
                    创建 Chat 或审阅任务须同时允许发送。新 Chat 仅继承发送权限，撤销本授权时一并撤销。
                  </p>
                  {(Object.keys(scopeNames) as Scope[]).map((scope) => (
                    <label key={scope} className="flex items-center gap-2 text-xs">
                      <input
                        type="checkbox"
                        disabled={scope === "create" && chat?.backend === "acp"}
                        checked={scopes.includes(scope)}
                        onChange={(e) =>
                          setScopes(e.target.checked ? [...scopes, scope] : scopes.filter((s) => s !== scope))
                        }
                      />
                      {scopeNames[scope]}
                      {scope === "create" && chat?.backend === "acp" && "（仅原生 Chat 可用）"}
                    </label>
                  ))}
                </fieldset>
                <button
                  className={primary}
                  disabled={
                    !chat ||
                    !scopes.length ||
                    ((scopes.includes("create") || scopes.includes("review")) && !scopes.includes("send"))
                  }
                  onClick={() => {
                    if (
                      !chat ||
                      !window.confirm(
                        `允许 Bot ${source.bot_id} 管理 ${chat.name || chat.title} (${chatId})？\n${scopes.map((s) => scopeNames[s]).join("、")}\n来源指纹 ${fingerprint(source.source_key)}`,
                      )
                    )
                      return;
                    void run(async () => {
                      const grant = await call<{ grant_id: string }>({
                        op: "grant",
                        ...source,
                        scopes,
                        session_id: chatId,
                      });
                      setRaw("");
                      setChatId("");
                      setNotice(`已授权 ${grant.grant_id}。读取主机身份后可复制授权信息。`);
                      await refresh();
                    });
                  }}
                >
                  确认授权
                </button>
              </>
            )}
            {target && (
              <>
                <p className={muted}>
                  接收 Chat {target.session_id}
                  <br />
                  授权 {target.grant_id}
                  <br />
                  主机指纹 {fingerprint(target.target_key)}
                </p>
                <input
                  className={field}
                  aria-label="投递监听地址"
                  placeholder="接收主机的投递监听地址 host:port"
                  value={address}
                  onChange={(e) => setAddress(e.target.value)}
                />
                <button
                  className={primary}
                  disabled={!!pending || !address.trim()}
                  onClick={() => {
                    if (
                      !window.confirm(
                        `绑定 Chat ${target.session_id} 到 ${address.trim()}？\n主机指纹 ${fingerprint(target.target_key)}\n已有绑定将更新地址。`,
                      )
                    )
                      return;
                    void run(async () => {
                      await call({ op: "bind", bot_id: botId, ...target, address: address.trim() });
                      setRaw("");
                      setAddress("");
                      setGrantId(target.grant_id);
                      setNotice("已保存绑定，请查询授权和当前回合。");
                      await refresh();
                    });
                  }}
                >
                  确认绑定
                </button>
              </>
            )}
          </details>
          {!bot ? (
            <section className={section}>
              <h3>本机授权 · {grants.length}</h3>
              {grants.map((g) => (
                <article className="space-y-2 rounded-lg bg-[var(--bg-surface)] p-3" key={g.grant_id}>
                  <p>
                    Bot {g.bot_id} → Chat {g.session_id}
                  </p>
                  <p className={muted}>
                    来源指纹 {fingerprint(g.source_key)}
                    <br />
                    {g.parent_grant && (
                      <>
                        来自授权 {g.parent_grant}
                        <br />
                      </>
                    )}
                    授权 {g.grant_id} · {g.scopes?.map((s) => scopeNames[s]).join("、")}
                  </p>
                  {g.revoked ? (
                    <span className={muted}>已撤销</span>
                  ) : (
                    <div className="flex gap-2">
                      <button
                        className={button}
                        disabled={!identity}
                        title={!identity ? "请先读取接收主机身份" : undefined}
                        onClick={() => void run(() => copy(targetCard(g, identity)))}
                      >
                        复制授权信息
                      </button>
                      <button
                        className={`${button} text-[var(--danger)]`}
                        onClick={() => {
                          if (
                            !window.confirm(
                              `撤销 Bot ${g.bot_id} 对 Chat ${g.session_id} 的授权 ${g.grant_id}？\n子授权也会撤销。新投递、未启动任务和后续回执读取将被阻止。已启动的任务会继续执行。`,
                            )
                          )
                            return;
                          void run(async () => {
                            await call({ op: "revoke", grant_id: g.grant_id });
                            setGrants((old) =>
                              old.map((row) =>
                                row.grant_id === g.grant_id || row.parent_grant === g.grant_id
                                  ? { ...row, revoked: true }
                                  : row,
                              ),
                            );
                            setNotice("已撤销授权。");
                          });
                        }}
                      >
                        撤销
                      </button>
                    </div>
                  )}
                </article>
              ))}
            </section>
          ) : (
            <>
              <section className={section}>
                <h3>管理已授权的 Chat · {outbox.targets.length}</h3>
                {!outbox.targets.length && !busy && (
                  <p className={muted}>尚未绑定目标。展开上方授权设置，或关闭窗口直接与 Bot 对话。</p>
                )}
                {outbox.targets.length > 1 && (
                  <input
                    type="search"
                    className={field}
                    aria-label="筛选授权目标"
                    placeholder="主机指纹、Chat、授权、状态或权限"
                    value={filter}
                    onChange={(e) => setFilter(e.target.value)}
                  />
                )}
                <select
                  disabled={!!pending}
                  aria-label="已绑定目标"
                  className={field}
                  value={grantId}
                  onChange={(e) => setGrantId(e.target.value)}
                >
                  <option value="">选择目标主机和 Chat</option>
                  {matches.map((t) => (
                    <option key={t.grant_id} value={t.grant_id}>
                      {fingerprint(t.target_key)} · Chat {t.session_id} · {t.grant_id}
                    </option>
                  ))}
                </select>
                {selected && snapshot && (
                  <>
                    <p className={muted}>
                      主机 {fingerprint(selected.target_key)} · Chat {selected.session_id} · 已知版本{" "}
                      {selected.target_version}
                      <br />
                      {snapshot.scopes == null
                        ? "授权范围待查询"
                        : snapshot.scopes.map((s) => scopeNames[s]).join("、") || "请重新核对授权"}
                      <br />
                      最近查询 ·{" "}
                      {snapshot.working == null ? "状态未知" : snapshot.working ? "执行中" : "空闲"}
                      {snapshot.turn && ` · 回合 ${snapshot.turn}`}
                    </p>
                    <BotTakeover key={grantId} target={selected} onClose={onClose} />
                    <p className={muted}>
                      确认后直接投递到所选 Chat，不经过 Bot 输入框。登记后可在下方查询结果和审阅差异。
                    </p>
                    <fieldset disabled={!!pending} className="space-y-2">
                      <div className="flex flex-wrap gap-2">
                        <button className={button} onClick={() => send({ op: "discover" })}>
                          查询授权和当前回合
                        </button>
                        {allowed("create") && (
                          <button className={button} onClick={() => send({ op: "create" })}>
                            在同一工作区创建 Chat
                          </button>
                        )}
                        {allowed("stop") && snapshot.turn && (
                          <button
                            className={`${button} text-[var(--danger)]`}
                            onClick={() => send({ op: "stop", turn_id: snapshot.turn! })}
                          >
                            停止此回合
                          </button>
                        )}
                      </div>
                      {(allowed("send") || allowed("steer") || allowed("review")) && (
                        <textarea
                          rows={3}
                          className={field}
                          aria-label="投递内容"
                          placeholder="输入任务、跟进消息或引导"
                          value={text}
                          onChange={(e) => editText(grantId, e.target.value)}
                        />
                      )}
                      <div className="flex flex-wrap gap-2">
                        {allowed("send") && (
                          <>
                            <button
                              className={primary}
                              disabled={!text.trim()}
                              onClick={() => send({ op: "send", text })}
                            >
                              直接派发任务
                            </button>
                            <button
                              className={button}
                              disabled={!text.trim()}
                              onClick={() => send({ op: "followup", text })}
                            >
                              发送跟进消息
                            </button>
                          </>
                        )}
                        {allowed("steer") && snapshot.turn && (
                          <button
                            className={button}
                            disabled={!text.trim()}
                            onClick={() => send({ op: "steer", turn_id: snapshot.turn!, text })}
                          >
                            引导此回合
                          </button>
                        )}
                      </div>
                    </fieldset>
                  </>
                )}
                {pending && selected && (
                  <div className="space-y-1">
                    <p className={muted}>
                      待核实 · {operationNames[pending.op]} · {pending.delivery_id}
                    </p>
                    <button className={button} onClick={() => get(pending.delivery_id)}>
                      核对原请求
                    </button>
                    <button className={button} onClick={() => submit(selected, pending)}>
                      重试原请求
                    </button>
                  </div>
                )}
              </section>
              <section className={section}>
                <h3>投递回执 · {outbox.deliveries.length}</h3>
                <div className="flex gap-2">
                  <input
                    className={field}
                    aria-label="投递 ID"
                    placeholder="输入投递 ID"
                    value={lookup}
                    onChange={(e) => setLookup(e.target.value)}
                  />
                  <button
                    className={`${button} shrink-0`}
                    disabled={!lookup.trim()}
                    onClick={() => get(lookup.trim())}
                  >
                    查询
                  </button>
                </div>
                {outbox.deliveries.map((row) => {
                  const destination = outbox.targets.find((t) => t.grant_id === row.grant_id);
                  const receipt = row.receipt;
                  const op = row.op ?? "send";
                  const review = reviewSubject(row);
                  const reviewKey = review
                    ? JSON.stringify([row.grant_id, review.parent_id, review.review_version])
                    : "";
                  const opinion = drafts[reviewKey] ?? "";
                  const task = op === "send" || op === "followup";
                  return (
                    <article
                      key={row.delivery_id}
                      className="space-y-2 rounded-lg bg-[var(--bg-surface)] p-3"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <strong>
                          {operationNames[op]} · {deliveryStatus(row)}
                        </strong>
                        <button
                          className="text-xs text-[var(--signal)] hover:underline"
                          onClick={() => get(row.delivery_id)}
                        >
                          更新此回执
                        </button>
                      </div>
                      <p className={muted}>
                        {destination && (
                          <>
                            主机 {fingerprint(destination.target_key)} · Chat {destination.session_id}
                            <br />
                          </>
                        )}
                        投递 {row.delivery_id} · 授权 {row.grant_id}
                        {row.turn_id && ` · 指定回合 ${row.turn_id}`}
                        {row.parent_id && (
                          <>
                            <br />
                            原投递 {row.parent_id}
                          </>
                        )}
                        {receipt?.target_version != null && ` · 目标版本 ${receipt.target_version}`}
                        {receipt?.turn_id && ` · 回合 ${receipt.turn_id}`}
                      </p>
                      {receipt?.child_grant_id && (
                        <p>
                          {row.status === "conflict" && "远端已创建，本机绑定冲突，请核对目标。"}
                          新 Chat {receipt.session_id} · 授权 {receipt.child_grant_id}
                        </p>
                      )}
                      {op === "discover" && receipt?.working != null && (
                        <p>
                          {receipt.working ? "执行中" : "空闲"} ·{" "}
                          {receipt.scopes?.map((s) => scopeNames[s]).join("、")}
                        </p>
                      )}
                      {destination && (task || receipt?.delivery) && (
                        <BotTakeover target={destination} onClose={onClose} />
                      )}
                      {receipt && <TaskResult receipt={receipt} />}
                      {receipt?.delivery && (
                        <>
                          <p>
                            原任务 ·{" "}
                            {deliveryStatus({
                              status: receipt.delivery.status ?? "unknown",
                              receipt: receipt.delivery,
                            })}
                            {receipt.delivery.turn_id && ` · 回合 ${receipt.delivery.turn_id}`}
                          </p>
                          <TaskResult receipt={receipt.delivery} />
                          {receipt.evidence && <Evidence evidence={receipt.evidence} />}
                          <p className={muted}>
                            {review ? `可审阅差异版本 ${review.review_version}` : "暂无可审阅差异"}
                          </p>
                        </>
                      )}
                      {receipt?.reviews?.map((review, index) => (
                        <blockquote
                          key={review.delivery_id ?? index}
                          className="border-l-2 border-[var(--border-default)] pl-2"
                        >
                          <p className={muted}>
                            审阅 ·{" "}
                            {review.actor.bot_id
                              ? `Bot ${review.actor.bot_id}`
                              : (review.actor.user ??
                                review.actor.device ??
                                review.actor.session ??
                                review.actor.role)}{" "}
                            · 原投递 {review.parent_id} {review.turn_id && ` · 回合 ${review.turn_id}`}
                            {review.review_version != null && ` · 差异版本 ${review.review_version}`}
                          </p>
                          <p className="whitespace-pre-wrap">{review.text}</p>
                        </blockquote>
                      ))}
                      {row.status === "oversized" && (
                        <p className={muted}>投递已停止，请缩短内容后重新确认。</p>
                      )}
                      <div className="flex flex-wrap gap-2">
                        {destination && grantId !== row.grant_id && (
                          <button
                            disabled={!!pending}
                            className={button}
                            onClick={() => setGrantId(row.grant_id)}
                          >
                            选择此目标
                          </button>
                        )}
                        {row.status === "finished" && receipt?.child_grant_id && (
                          <button
                            disabled={!!pending}
                            className={button}
                            onClick={() => {
                              void run(async () => {
                                await refresh();
                                setGrantId(receipt.child_grant_id!);
                              });
                            }}
                          >
                            管理新 Chat
                          </button>
                        )}
                        {task && selected?.grant_id === row.grant_id && !pending && allowed("send") && (
                          <>
                            <button
                              className={button}
                              onClick={() => send({ op: "status", parent_id: row.delivery_id })}
                            >
                              查询原任务状态
                            </button>
                            <button
                              className={button}
                              onClick={() => send({ op: "result", parent_id: row.delivery_id })}
                            >
                              读取原任务结果
                            </button>
                          </>
                        )}
                        {review &&
                          selected?.grant_id === row.grant_id &&
                          !pending &&
                          allowed("send") &&
                          allowed("review") && (
                            <div className="w-full space-y-2">
                              <textarea
                                className={field}
                                rows={2}
                                aria-label={`审阅 ${review.parent_id} 版本 ${review.review_version}`}
                                placeholder={`对差异版本 ${review.review_version} 提交审阅意见`}
                                value={opinion}
                                onChange={(e) => editText(reviewKey, e.target.value)}
                              />
                              <button
                                className={button}
                                disabled={!opinion.trim()}
                                onClick={() => send({ op: "review", ...review, text: opinion })}
                              >
                                提交对版本 {review.review_version} 的意见
                              </button>
                            </div>
                          )}
                      </div>
                    </article>
                  );
                })}
              </section>
            </>
          )}
        </fieldset>
      </div>
    </dialog>
  );
}

function Evidence({ evidence }: { evidence: ReviewEvidence }) {
  return (
    <section className="min-w-0 space-y-1">
      <p className={muted}>{evidence.files ? `变更文件 ${evidence.files.length}` : "未取得文件差异"}</p>
      {evidence.files?.map((file) => (
        <details key={file.path}>
          <summary className="cursor-pointer break-all">
            {file.path} · {file.binary ? "二进制文件" : `+${file.added ?? 0} −${file.removed ?? 0}`}
          </summary>
          {file.diff && <pre className="max-h-64 overflow-auto text-xs">{file.diff}</pre>}
          {file.truncated && <p className={muted}>差异已截断</p>}
        </details>
      ))}
      <p className={muted}>
        工具结果 {evidence.tool_results.length}
        {evidence.tool_results_truncated && " · 仅显示最近 16 条"}
      </p>
      {evidence.tool_results.map((call) => (
        <details key={call.seq}>
          <summary className="cursor-pointer break-all">
            {call.call_id ?? `调用 #${call.seq}`}
            {call.exit_code != null && ` · 退出码 ${call.exit_code}`}
            {call.timed_out && " · 超时"}
            {call.error && " · 出错"}
          </summary>
          <pre className="max-h-64 overflow-auto whitespace-pre-wrap text-xs">
            {[call.output, call.error].filter(Boolean).join("\n")}
          </pre>
          {call.truncated && <p className={muted}>工具输出已截断</p>}
        </details>
      ))}
    </section>
  );
}

function TaskResult({ receipt }: { receipt: TaskReceipt }) {
  if (receipt.review_required)
    return (
      <p className="text-xs text-[var(--warn)]">
        任务已保留，请核对目标 Chat 的最新指令。更新回执不会重新执行任务。
      </p>
    );
  if (!receipt.result && !receipt.result_truncated) return null;
  return (
    <details>
      <summary>{resultLabel(receipt)}</summary>
      <p className="whitespace-pre-wrap">{receipt.result}</p>
    </details>
  );
}

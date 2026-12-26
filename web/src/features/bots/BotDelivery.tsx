import { useEffect, useRef, useState } from "react";
import { Copy, RefreshCw, X } from "lucide-react";
import { rpc, useConnection } from "../../rpc/connection";
import { isActiveConnection } from "../../rpc/active";
import type { SessionSummary } from "../../rpc/types.generated";
import { copyText } from "../../utils/clipboard";
import { botName } from "./botModel";
import {
  sendRequest,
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
  const [grantId, setGrantId] = useState("");
  const [text, setText] = useState("");
  const [lookup, setLookup] = useState("");
  const [pending, setPending] = useState<ReturnType<typeof sendRequest>>();
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const source = !bot ? parseSource(raw) : null;
  const target = botId ? parseTarget(raw, botId) : null;
  const selected = outbox.targets.find((t) => t.grant_id === grantId);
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
  async function refresh() {
    if (botId) {
      const list = await call<Outbox>({ op: "list", bot_id: botId });
      setOutbox(list);
      if (pending && list.deliveries.some((row) => row.delivery_id === pending.delivery_id)) {
        setPending(undefined);
        setText("");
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
    if (pending?.delivery_id === row.delivery_id) {
      setPending(undefined);
      setText("");
    }
  }
  function send() {
    if (!selected || !text.trim() || !botId) return;
    if (
      !window.confirm(
        `确认向 Chat ${selected.session_id} 投递以下内容？\n目标指纹 ${fingerprint(selected.target_key)} · 已知版本 ${selected.target_version}\n授权 ${grantId}\n\n${text}`,
      )
    )
      return;
    const request = sendRequest(botId, grantId, text, pending);
    setPending(request);
    setLookup(request.delivery_id);
    void run(async () => {
      let row: Delivery;
      try {
        row = await call<Delivery>(request);
      } catch (error) {
        if (!oversizedError(error)) throw error;
        setPending(undefined);
        setError("投递内容超限，本次请求已被拒绝。请缩短正文后手动确认发送。");
        return;
      }
      record(row);
      setText("");
      setPending(undefined);
      setNotice(`已登记 ${row.delivery_id} · ${deliveryStatus(row)}`);
    }, "投递是否登记尚未确认。请查询原 ID，重试会沿用相同 ID 和内容。");
  }
  function get(id: string) {
    void run(
      async () => record(await call<Delivery>({ op: "get", bot_id: botId, delivery_id: id })),
      "暂未查到投递，请核对主机、Bot 和投递 ID。",
    );
  }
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
            <h2 className="font-semibold">{bot ? `${botName(bot)} · 跨机投递` : "跨机接收授权"}</h2>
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
          <section className={section}>
            <p className={muted}>
              {bot
                ? "将 Bot 身份交给接收主机。对方在 Bots 列表的“跨机接收”中选择 Chat 授权。"
                : "仅授权可信 Bot。对方可以向选定的 Chat 投递任务并读取该任务的回执。接收主机需开启投递监听。"}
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
          </section>
          <section className={section}>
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
                  onChange={(e) => setChatId(e.target.value)}
                >
                  <option value="">选择当前主机的普通 Chat</option>
                  {eligible.map((c) => (
                    <option key={c.session_id} value={c.session_id}>
                      {c.name || c.title} · {c.session_id}
                    </option>
                  ))}
                </select>
                <button
                  className={primary}
                  disabled={!chat}
                  onClick={() => {
                    if (
                      !chat ||
                      !window.confirm(
                        `允许 Bot ${source.bot_id} 向 ${chat.name || chat.title} (${chatId}) 投递并读取回执？\n来源指纹 ${fingerprint(source.source_key)}`,
                      )
                    )
                      return;
                    void run(async () => {
                      const grant = await call<{ grant_id: string }>({
                        op: "grant",
                        ...source,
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
                  disabled={!address.trim()}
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
                      setNotice("已保存绑定。请选择目标后手动发送。");
                      await refresh();
                    });
                  }}
                >
                  确认绑定
                </button>
              </>
            )}
          </section>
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
                    授权 {g.grant_id}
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
                              `撤销 Bot ${g.bot_id} 对 Chat ${g.session_id} 的授权 ${g.grant_id}？\n新投递、未启动任务和后续回执读取将被阻止。已启动的任务会继续执行。`,
                            )
                          )
                            return;
                          void run(async () => {
                            await call({ op: "revoke", grant_id: g.grant_id });
                            setGrants((old) =>
                              old.map((row) =>
                                row.grant_id === g.grant_id ? { ...row, revoked: true } : row,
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
                <h3>发送任务</h3>
                <select
                  disabled={!!pending}
                  aria-label="已绑定目标"
                  className={field}
                  value={grantId}
                  onChange={(e) => setGrantId(e.target.value)}
                >
                  <option value="">选择已绑定的目标</option>
                  {outbox.targets.map((t) => (
                    <option key={t.grant_id} value={t.grant_id}>
                      Chat {t.session_id} · {t.grant_id}
                    </option>
                  ))}
                </select>
                {selected && (
                  <p className={muted}>
                    目标主机指纹 {fingerprint(selected.target_key)} · 已知版本 {selected.target_version}
                  </p>
                )}
                <textarea
                  disabled={!!pending}
                  rows={3}
                  className={field}
                  aria-label="投递内容"
                  placeholder="输入要交给目标 Chat 的任务"
                  value={text}
                  onChange={(e) => setText(e.target.value)}
                />
                {pending && <p className={muted}>待核实投递 {pending.delivery_id}</p>}
                <button className={primary} disabled={!selected || !text.trim()} onClick={send}>
                  {pending ? "重试原投递" : "确认发送"}
                </button>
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
                {outbox.deliveries.map((row) => (
                  <article key={row.delivery_id} className="space-y-1 rounded-lg bg-[var(--bg-surface)] p-3">
                    <button
                      className="text-left text-xs text-[var(--signal)] hover:underline"
                      onClick={() => get(row.delivery_id)}
                    >
                      {deliveryStatus(row)} · 更新此回执
                    </button>
                    <p className={muted}>
                      投递 {row.delivery_id}
                      <br />
                      授权 {row.grant_id}
                      {row.receipt?.target_version != null && ` · 回执目标版本 ${row.receipt.target_version}`}
                      {row.receipt?.turn_id && ` · 回合 ${row.receipt.turn_id}`}
                    </p>
                    {row.receipt?.review_required && (
                      <p className="text-xs text-[var(--warn)]">
                        任务已保留。请与接收方核对 Chat 的最新指令，更新回执不会重新执行任务。
                      </p>
                    )}
                    {row.status === "oversized" && (
                      <p className={muted}>此投递已停止。若仍需发送，请缩短内容后重新确认。</p>
                    )}
                    {row.receipt && (row.receipt.result || row.receipt.result_truncated) && (
                      <details>
                        <summary>{resultLabel(row.receipt)}</summary>
                        <p className="whitespace-pre-wrap">{row.receipt.result}</p>
                      </details>
                    )}
                  </article>
                ))}
              </section>
            </>
          )}
        </fieldset>
      </div>
    </dialog>
  );
}

import { useEffect, useRef, useState } from "react";
import { Copy, Fingerprint, RefreshCw, X } from "lucide-react";
import { useConnection } from "../rpc/connection";
import type { RelayManageResult, RelaySite } from "../rpc/types.generated";
import { useSuspendNativeBrowser } from "../stores/app";
import { copyText } from "../utils/clipboard";

type Offer = Extract<RelayManageResult, { state: "invitation" }>;
type Link = Pick<Offer, "url" | "qr" | "ttl_secs"> & { invitation?: string };
const button = "inline-flex items-center justify-center gap-1.5 rounded-md border border-[var(--border-default)] px-3 py-2 hover:bg-[var(--bg-hover)] disabled:opacity-50";
const primary = `${button} bg-[var(--signal-soft)] font-medium text-[var(--signal)]`;
const field = "block w-full min-w-0 rounded-md border border-[var(--border-default)] bg-[var(--bg-canvas)] p-2";
const muted = "text-xs leading-5 text-[var(--text-muted)]";

async function gatewayLink(): Promise<Link> {
  const response = await fetch("/api/auth/pair-code", { method: "POST", credentials: "same-origin", cache: "no-store" });
  if (!response.ok) throw new Error(`无法生成登录链接 (${response.status})`);
  const { code, ttl_secs, qr } = await response.json();
  if (!code) throw new Error("此网关未启用登录验证。");
  return { url: `${location.origin}/?pair=${encodeURIComponent(code)}`, ttl_secs, qr };
}

export function PairDevices({ host, gateway, onClose }: { host: string; gateway: boolean; onClose(): void }) {
  const { client, relayDeviceId } = useConnection();
  const dialog = useRef<HTMLDialogElement>(null);
  const [sites, setSites] = useState<RelaySite[]>([]);
  const [site, setSite] = useState("");
  const [app, setApp] = useState("");
  const [link, setLink] = useState<Link>();
  const [device, setDevice] = useState("");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [warnings, setWarnings] = useState<string[]>([]);
  const [remaining, setRemaining] = useState(0);
  const alive = useRef(false);
  const active = useRef("");
  const selected = sites.find(s => s.site === site) ?? sites[0];
  const local = ["127.0.0.1", "localhost", "[::1]"].includes(location.hostname);
  useSuspendNativeBrowser(true);

  async function refresh() {
    const res = await client.call("relay/manage", { op: "list" });
    if (res.state === "sites") {
      setSites(res.sites);
      setWarnings(res.errors);
    }
  }
  function cancel() {
    const invitation = active.current;
    active.current = "";
    if (invitation && client.getState() === "connected") {
      void client.call("relay/manage", { op: "cancel", invitation }).catch(() => {});
    }
  }
  useEffect(() => {
    alive.current = true;
    dialog.current?.showModal();
    void refresh().catch(e => setError(String(e)));
    return () => { alive.current = false; cancel(); };
  }, [client]);

  useEffect(() => {
    if (!link) return;
    const expires = Date.now() + link.ttl_secs * 1000;
    const timer = window.setInterval(() => {
      const left = Math.ceil((expires - Date.now()) / 1000);
      setRemaining(left);
      if (left <= 0) {
        cancel(); setLink(undefined); setDevice(""); setNotice("链接已过期，请重新生成。");
      }
    }, 1000);
    return () => clearInterval(timer);
  }, [link]);

  useEffect(() => {
    const invitation = link?.invitation;
    if (!invitation || busy) return;
    let stopped = false;
    let timer: number;
    async function poll(id: string) {
      try {
        const result = await client.call("relay/manage", { op: "poll", invitation: id });
        if (stopped) return;
        if (result.state === "confirm") setDevice(result.device);
        timer = window.setTimeout(() => void poll(id), 1200);
      } catch (e) {
        if (stopped) return;
        cancel(); setLink(undefined); setDevice(""); setError(String(e));
      }
    }
    void poll(invitation);
    return () => { stopped = true; clearTimeout(timer); };
  }, [link, client, busy]);

  async function run(action: () => Promise<void>) {
    setError(""); setNotice(""); setBusy(true);
    try { await action(); } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }
  async function generate(relay: boolean) {
    const next = relay
      ? await client.call("relay/manage", { op: "pair", site: selected.site, app: app.trim() || undefined })
      : await gatewayLink();
    if (!("url" in next)) throw new Error("未收到邀请");
    active.current = next.invitation ?? "";
    if (!alive.current) { cancel(); return; }
    setRemaining(next.ttl_secs); setLink(next);
  }
  async function approve() {
    const invitation = active.current;
    try {
      const reply = await client.call("relay/manage", { op: "confirm", invitation, device });
      if (reply.state === "paired") setNotice(`已配对设备 ${reply.device}`);
    } finally {
      active.current = ""; setDevice(""); setLink(undefined);
      await refresh();
    }
  }
  const devices = [...new Set(sites.flatMap(s => s.devices))];
  return <dialog ref={dialog} aria-label="配对与设备" onCancel={onClose}
    className="m-auto max-h-[90dvh] w-[min(94vw,35rem)] overflow-auto rounded-xl border border-[var(--border-default)] bg-[var(--bg-surface)] text-sm text-[var(--text-primary)] shadow-xl backdrop:bg-black/35">
    <header className="sticky top-0 flex items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-3">
      <Fingerprint size={18} /><h2 className="font-semibold">配对与设备</h2><bdi className="min-w-0 flex-1 truncate text-xs text-[var(--text-muted)]">{host}</bdi>
      <button aria-label="关闭配对" className="p-1.5" onClick={onClose}><X size={18}/></button>
    </header>
    <div className="space-y-4 p-4">
      <p className={muted}>配对后，新设备拥有这台主机的完整 Owner 权限，包括编辑文件和运行命令。只向可信设备分享链接。</p>
      {error && <p role="alert" className="break-words text-[var(--danger)]">{error}</p>}
      {warnings.map(w => <p key={w} className="break-all text-[var(--warn)]">{w}</p>)}
      {notice && <p role="status" className="break-all text-[var(--signal)]">{notice}</p>}
      {link ? <section className="space-y-3">
        <h3 className="font-medium">{link.invitation ? `Relay · ${selected?.name}` : "Web 登录链接"} · {remaining} 秒后失效</h3>
        {device ? <>
          <p>请与新设备逐字核对指纹。确认后立即授予完整访问权限。</p>
          <code className="block select-all break-all rounded-lg bg-[var(--bg-canvas)] p-3 text-center text-base font-semibold">{device}</code>
          <button disabled={busy} className={primary} onClick={() => void run(approve)}>指纹一致，确认配对</button>
        </> : <>
          {link.qr && <img className="mx-auto w-64 max-w-full" src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(link.qr)}`} alt="配对二维码"/>}
          <p className={muted}>{link.invitation ? "在新设备扫码或打开一次性链接，然后在此核对设备指纹。" : "在有效期内可重复登录。关闭面板不会撤销链接。"}</p>
          <input readOnly aria-label="配对链接" className={field} value={link.url} onFocus={e => e.target.select()} />
          <button className={primary} onClick={async () => setNotice(await copyText(link.url) ? "已复制链接" : "请手动复制链接")}><Copy size={14}/>复制链接</button>
        </>}
        <button className={`${button} ml-2`} disabled={busy} onClick={() => { cancel(); setLink(undefined); setDevice(""); setNotice(""); }}>{device ? "拒绝" : link.invitation ? "取消邀请" : "返回"}</button>
      </section> : <>
        <section className="space-y-2">
          <h3 className="font-semibold">Relay 跨网络配对</h3>
          {selected ? <>
            <select className={field} aria-label="Relay 站点" value={selected.site} onChange={e => { setSite(e.target.value); setApp(""); }}>
              {sites.map(s => <option key={s.site} value={s.site}>{s.name} · {s.site} · {s.relay}</option>)}
            </select>
            <label className="block text-xs">可信 App Server
              <input type="url" className={`${field} mt-1`} placeholder={selected.app || "https://…"} value={app} onChange={e => setApp(e.target.value)}/>
            </label>
            <button className={primary} disabled={busy || !(app.trim() || selected.app)} onClick={() => void run(() => generate(true))}>生成一次性邀请</button>
            <p className={muted}>有效期 3 分钟。生成新邀请会替换该站点尚未使用的邀请。</p>
          </> : <p className={muted}>尚未发现 Relay 站点。可在主机上运行 <code>praxis relay enable --help</code> 查看注册方式。</p>}
        </section>
        {gateway && <section className="space-y-2 border-t border-[var(--border-subtle)] pt-3">
          <h3 className="font-semibold">Web 直连</h3>
          <p className={muted}>{location.origin} · {local ? "此地址仅限本机浏览器。其他设备请使用 Relay 或从可访问的网关地址进入。" : "新设备需能访问此地址。"} 链接在有效期内可重复登录，无需再次确认。</p>
          <button disabled={busy} className={button} onClick={() => void run(() => generate(false))}>生成 Web 登录链接</button>
        </section>}
        <section className="space-y-2 border-t border-[var(--border-subtle)] pt-3">
          <h3 className="flex items-center justify-between font-semibold">已配对的 Relay 设备 · {devices.length}
            <button aria-label="刷新设备列表" className="p-2" disabled={busy} onClick={() => void run(refresh)}><RefreshCw size={14}/></button>
          </h3>
          {devices.map(id => <div key={id} className="flex items-center gap-3">
            <div className="min-w-0 flex-1"><code className="break-all text-xs">{id}</code>{id === relayDeviceId && <strong className="ml-2 text-xs">当前设备</strong>}<p className={muted}>{sites.filter(s => s.devices.includes(id)).map(s => s.site).join(" · ")}</p></div>
            <button className={`${button} shrink-0 text-[var(--danger)]`} disabled={busy} onClick={() => {
              if (confirm(`${id === relayDeviceId ? "这是当前设备，连接会立即中断，恢复访问需重新配对。" : ""}从所有 Relay 站点撤销设备 ${id}？该设备会立即断开，本地书签仍保留。`)) void run(async () => {
                if (id === relayDeviceId) {
                  setNotice("正在撤销当前设备，连接断开后请在另一台已授权设备核对结果。");
                  await client.call("relay/manage", { op: "revoke", device: id });
                  setNotice("当前设备已撤销");
                  return;
                }
                try { await client.call("relay/manage", { op: "revoke", device: id }); setNotice("设备已撤销"); }
                finally { await refresh(); }
              });
            }}>撤销设备</button>
          </div>)}
        </section>
      </>}
    </div>
  </dialog>;
}

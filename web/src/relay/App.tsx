import { useEffect, useState } from "react";
import { ChevronRight, Copy, Fingerprint, Laptop, Trash2 } from "lucide-react";
import { HankoMark } from "../components/HankoMark";
import { copyText } from "../utils/clipboard";
import { forgetHost, getHost, listHosts, parseOffer, saveHost } from "./hosts";
import { connect, createHost, deviceId, type Host } from "./transport";
import { HostDesk } from "./HostDesk";
import { openWorkspace } from "./workspace";
import "./relay.css";

function PairGuide() {
  const [copied, setCopied] = useState(false);
  const command = "praxis relay pair";
  return (
    <section className="relay-guide">
      <h2>配对新主机</h2>
      <p>在已启用 Relay 的电脑终端运行</p>
      <button onClick={async () => setCopied(await copyText(command))}>
        <code>{command}</code>
        <Copy size={16} />
        {copied ? "已复制" : "复制"}
      </button>
      <p>用此浏览器打开邀请链接，核对设备指纹后在电脑上确认。</p>
    </section>
  );
}

function Hosts({ missing }: { missing: boolean }) {
  const [hosts, setHosts] = useState<Host[]>();
  const [error, setError] = useState("");
  useEffect(() => {
    const load = () =>
      void listHosts().then(setHosts, () => setError("无法读取主机，请允许浏览器保存网站数据。"));
    load();
    window.addEventListener("pageshow", load);
    return () => window.removeEventListener("pageshow", load);
  }, []);

  async function forget(host: Host) {
    if (!confirm(`从此浏览器移除「${host.name}」？下次连接需要重新配对。要撤销授权，请在主机上操作。`))
      return;
    try {
      await forgetHost(host.alias);
      setHosts((list) => list?.filter((item) => item.alias !== host.alias));
    } catch {
      setError("无法移除主机，请检查浏览器存储权限。");
    }
  }

  return (
    <main className="relay relay-home">
      <a href="/" className="relay-brand">
        <HankoMark size={28} />
        Praxis Relay
      </a>
      <h1>我的主机</h1>
      {missing && <p role="alert">此浏览器没有该主机的配对记录。请重新配对。</p>}
      {error && <p role="alert">{error}</p>}
      {!hosts && !error && <p>正在读取配对记录…</p>}
      {hosts && (
        <p>{hosts.length ? "选择主机以连接。配对记录仅保存在此浏览器。" : "此浏览器尚未配对主机。"}</p>
      )}
      <ul>
        {hosts?.map((host) => (
          <li key={host.alias}>
            <a href={`/d/${host.alias}`}>
              <Laptop size={22} />
              <span className="truncate">
                {host.name}
                <small className="truncate" title={host.relay}>
                  {host.alias.slice(0, 8)} · {host.relay}
                </small>
              </span>
              <ChevronRight size={18} />
            </a>
            <button aria-label={`移除 ${host.name}`} title="移除配对记录" onClick={() => void forget(host)}>
              <Trash2 size={16} />
            </button>
          </li>
        ))}
      </ul>
      <PairGuide />
    </main>
  );
}

function Remote({ initial, invitation, mountWorkbench }: { initial: Host; invitation?: string; mountWorkbench: () => Promise<void> }) {
  const [fingerprint, setFingerprint] = useState("");
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    async function open() {
      switch (invitation) {
      case undefined:
        await openWorkspace(initial, (message) => {
          sessionStorage.setItem(`denied:${initial.alias}`, message);
          location.reload();
        });
        await mountWorkbench();
        return;
      }
      setFingerprint(await deviceId(initial));
      await connect(initial, invitation, signal, () => {}, (e) => controller.abort(e));
      signal.throwIfAborted();
      await saveHost(initial);
      location.replace(`/d/${initial.alias}`);
    }
    const denied = sessionStorage.getItem(`denied:${initial.alias}`);
    sessionStorage.removeItem(`denied:${initial.alias}`);
    denied ? setError(denied) : void open().catch((reason) => {
      !signal.aborted && setError(reason.message);
    });
    return () => controller.abort();
  }, [initial, invitation, mountWorkbench]);

  return (
    <main className="relay relay-home">
      <a href="/" target="_top" className="relay-brand">
        <HankoMark size={28} />
        返回主机列表
      </a>
      <h1>{initial.name}</h1>
      {error ? (
        <p role="alert">{error}</p>
      ) : invitation ? (
        <>
          <p>中继服务器 <bdi>{initial.relay}</bdi></p>
          {initial.down && <p>下载地址 <bdi>{initial.down}</bdi></p>}
          <p>配对后此浏览器拥有主机的完整控制权。请在电脑终端核对设备指纹并确认。</p>
          <div className="relay-fingerprint">
            <Fingerprint size={28} />
            <code>{fingerprint || "正在生成指纹…"}</code>
          </div>
          <p role="status">等待主机批准…</p>
        </>
      ) : (
        <p role="status">正在连接主机…</p>
      )}
      {error && (!invitation ? <button onClick={() => location.reload()}>重新连接</button> : <PairGuide />)}
    </main>
  );
}

export default function RelayApp({ offer, mountWorkbench }: { offer: string | null; mountWorkbench: () => Promise<void> }) {
  const alias = location.pathname.match(/^\/d\/([^/]+)\/?$/)?.[1];
  const [target, setTarget] = useState<{ host: Host; invite?: string } | null>();
  const [error, setError] = useState("");

  useEffect(() => {
    if (offer === null && !alias) return;
    let disposed = false;
    async function load() {
      if (offer !== null) {
        const parsed = parseOffer(offer);
        const host = await createHost(parsed);
        if (!disposed) setTarget({ host, invite: parsed.invite });
      } else {
        const host = await getHost(alias!);
        if (!disposed) setTarget(host ? { host } : null);
      }
    }
    void load().catch(() =>
      setError(
        offer === null
          ? "无法读取配对记录，请检查浏览器存储权限。"
          : "无法打开邀请，请使用安全连接和有效的配对链接。",
      ),
    );
    return () => {
      disposed = true;
    };
  }, [offer, alias]);

  if (target && !target.invite && window.parent === window) return <HostDesk initial={target.host} />;
  if (target) return <Remote mountWorkbench={mountWorkbench} initial={target.host} invitation={target.invite} />;
  if (target === null || (offer === null && !alias)) return <Hosts missing={target === null} />;
  return (
    <main className="relay relay-home">
      <a className="relay-brand" href="/">
        <HankoMark size={28} />
        Praxis Relay
      </a>
      {error ? (
        <>
          <p role="alert">{error}</p>
          <PairGuide />
        </>
      ) : (
        <p>正在准备连接…</p>
      )}
    </main>
  );
}

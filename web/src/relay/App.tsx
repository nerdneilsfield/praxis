import { useEffect, useRef, useState } from "react";
import { ChevronRight, Copy, Fingerprint, Laptop, Trash2 } from "lucide-react";
import { HankoMark } from "../components/HankoMark";
import { copyText } from "../utils/clipboard";
import { forgetHost, getHost, listHosts, parseOffer, saveHost } from "./hosts";
import { ProtocolMismatch, RelayRpc } from "./rpc";
import { AccessDenied, HostAuthenticationError, connect, createHost, deviceId, type Host } from "./transport";
import { Workspace } from "./Workspace";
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

function Remote({ initial, invitation }: { initial: Host; invitation?: string }) {
  const [fingerprint, setFingerprint] = useState("");
  const [error, setError] = useState("");
  const [rpc, setRpc] = useState<RelayRpc>();
  const [online, setOnline] = useState(false);
  const [retry, setRetry] = useState(0);
  const pendingInvite = useRef(invitation);
  const [paired, setPaired] = useState(!invitation);

  useEffect(() => {
    const usesHttp = initial.relay.startsWith("http:") || initial.down?.startsWith("http:");
    let invite = pendingInvite.current;
    let timer: ReturnType<typeof setTimeout>;
    let active: AbortController;
    let current: RelayRpc | undefined;
    let delay = 1000;
    let stopped = false;
    let probing = false;

    async function open() {
      clearTimeout(timer);
      const controller = new AbortController();
      active = controller;
      const { signal } = controller;
      function close(reason: Error) {
        if (signal.aborted) return;
        clearTimeout(timer);
        controller.abort();
        current = undefined;
        setOnline(false);
        if (usesHttp && reason instanceof TypeError) {
          setError("无法连接 HTTP 中继。请检查中继地址和浏览器的本地网络访问权限，或为中继配置 HTTPS。");
        } else {
          setError(invite ? "配对未完成，请在主机上重新生成邀请。" : reason.message || "与主机的连接已断开。");
        }
        if (
          invite ||
          reason instanceof ProtocolMismatch ||
          reason instanceof AccessDenied ||
          reason instanceof HostAuthenticationError
        ) {
          if (reason instanceof HostAuthenticationError) setError(reason.message);
          setRpc(undefined);
          if (reason instanceof AccessDenied) setError("此设备未获授权，请在主机上重新配对。");
          stopped = true;
          return;
        }
        if (document.hidden) return;
        timer = setTimeout(open, delay);
        delay = Math.min(15000, delay * 2);
      }
      try {
        if (invite) {
          const id = await deviceId(initial);
          if (signal.aborted) return;
          setFingerprint(id);
        }
        let client: RelayRpc | undefined;
        timer = setTimeout(() => close(new Error("连接主机超时")), invite ? 180000 : 30000);
        const stream = await connect(initial, invite, signal, (json: string) => client?.receive(json), close);
        if (signal.aborted) return;
        clearTimeout(timer);
        client = new RelayRpc(stream.send, stream.permissions, signal, close);
        if (invite) {
          try {
            await saveHost(initial);
          } catch {
            if (signal.aborted) return;
            close(new Error());
            setError("主机已批准，但无法保存密钥。请允许网站存储并重新配对。");
            return;
          }
          if (signal.aborted) return;
          history.replaceState(null, "", `/d/${initial.alias}`);
          invite = undefined;
          pendingInvite.current = undefined;
          setPaired(true);
        }
        await client.initialize();
        if (signal.aborted) return;
        current = client;
        delay = 1000;
        setRpc(client);
        setError("");
        setOnline(true);
      } catch (cause) {
        close(cause as Error);
      }
    }

    function resume() {
      if (document.hidden || stopped || probing) return;
      if (current?.permissions.includes("read")) {
        probing = true;
        void current
          .call("daemon/status", {}, 8000)
          .catch(() => {})
          .finally(() => {
            probing = false;
          });
      } else if (active.signal.aborted) void open();
    }
    void open();
    window.addEventListener("online", resume);
    window.addEventListener("pageshow", resume);
    document.addEventListener("visibilitychange", resume);
    return () => {
      clearTimeout(timer);
      active.abort();
      window.removeEventListener("online", resume);
      window.removeEventListener("pageshow", resume);
      document.removeEventListener("visibilitychange", resume);
    };
  }, [initial, retry]);

  function reconnect() {
    setError("");
    setOnline(false);
    setRetry((n) => n + 1);
  }

  if (rpc?.permissions.includes("read"))
    return <Workspace host={initial} rpc={rpc} online={online} error={error} reconnect={reconnect} />;
  return (
    <main className="relay relay-home">
      <a href="/" className="relay-brand">
        <HankoMark size={28} />
        返回主机列表
      </a>
      <h1>{initial.name}</h1>
      {error ? (
        <p role="alert">{error}</p>
      ) : !paired ? (
        <>
          <p>中继服务器 <bdi>{initial.relay}</bdi></p>
          {initial.down && <p>下载地址 <bdi>{initial.down}</bdi></p>}
          <p>请核对下方设备指纹。与电脑终端显示的内容一致时，在电脑上确认配对。</p>
          <div className="relay-fingerprint">
            <Fingerprint size={28} />
            <code>{fingerprint || "正在生成指纹…"}</code>
          </div>
          <p role="status">等待主机批准…</p>
        </>
      ) : (
        <p role="status">{online ? "此设备未获读取权限，请在主机上检查授权。" : "正在连接主机…"}</p>
      )}
      {error && (paired ? <button onClick={reconnect}>重新连接</button> : <PairGuide />)}
    </main>
  );
}

export default function RelayApp({ offer = null }: { offer?: string | null }) {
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

  if (target) return <Remote initial={target.host} invitation={target.invite} />;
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

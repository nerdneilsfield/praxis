import { useEffect, useState } from "react";
import { ChevronRight, Pencil, Laptop, Trash2 } from "lucide-react";
import { HankoMark } from "../components/HankoMark";
import { PairGuide, Pairing } from "./PairGuide";
import { forgetHost, getHost, listHosts, editHostName } from "./hosts";
import { type Host } from "./transport";
import { HostDesk } from "./HostDesk";
import { openWorkspace } from "./workspace";
import "./relay.css";

function enter(host: Host) {
  location.replace(`/d/${host.alias}`);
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
    if (!confirm(`从此浏览器忘记书签「${host.name}」？下次连接需要重新配对。此操作不会撤销设备授权。请在目标主机撤销设备。`))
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
            <button aria-label={`编辑 ${host.name} 显示名`} title="编辑显示名" onClick={async () => {
              const name = await editHostName(host);
              if (name) setHosts(list => list?.map(h => h.alias === host.alias ? { ...h, name } : h));
            }}><Pencil size={16}/></button>
            <button aria-label={`忘记书签 ${host.name}`} title="忘记本机书签" onClick={() => void forget(host)}>
              <Trash2 size={16} />
            </button>
          </li>
        ))}
      </ul>
      <PairGuide onPaired={enter} />
    </main>
  );
}

function Remote({ initial, mountWorkbench }: { initial: Host; mountWorkbench: () => Promise<void> }) {
  const [error, setError] = useState("");
  useEffect(() => {
    const key = `denied:${initial.alias}`;
    const denied = sessionStorage.getItem(key);
    sessionStorage.removeItem(key);
    if (denied) setError(denied);
    else void openWorkspace(initial, message => {
      sessionStorage.setItem(key, message);
      location.reload();
    }).then(mountWorkbench).catch(reason => setError(reason.message));
  }, [initial, mountWorkbench]);
  return <main className="relay relay-home">
    <h1>{initial.name}</h1>
    {error ? <><p role="alert">{error}</p><button onClick={() => location.reload()}>重新连接</button></>
      : <p role="status">正在连接主机…</p>}
  </main>;
}

export default function RelayApp({ offer, mountWorkbench }: { offer: string | null; mountWorkbench: () => Promise<void> }) {
  const alias = location.pathname.match(/^\/d\/([^/]+)\/?$/)?.[1];
  const [target, setTarget] = useState<Host | null>();
  const [error, setError] = useState("");
  useEffect(() => {
    if (offer !== null || !alias) return;
    void getHost(alias).then(host => setTarget(host ?? null), () => setError("无法读取配对记录，请检查浏览器存储权限。"));
  }, [offer, alias]);

  // A child document belongs to one alias. Only the enclosing desk can add hosts.
  if (window.parent !== window) {
    if (target) return <Remote mountWorkbench={mountWorkbench} initial={target} />;
    if (offer !== null || !alias || target === null || error) return <main className="relay relay-home">
      <p role="alert">{error || "此工作台无法打开配对记录。请在顶部「主机与待办」中重新导入邀请。"}</p>
    </main>;
    return <p role="status">正在读取配对记录…</p>;
  }
  if (offer !== null) return <main className="relay relay-home">
    <Pairing offer={offer} onPaired={enter} cancel={() => location.replace("/")} />
  </main>;
  if (target) return <HostDesk initial={target} />;
  if (target === null || !alias) return <Hosts missing={target === null} />;
  return (
    <main className="relay relay-home">
      <a className="relay-brand" href="/">
        <HankoMark size={28} />
        Praxis Relay
      </a>
      {error ? (
        <>
          <p role="alert">{error}</p>
          <PairGuide onPaired={enter} />
        </>
      ) : (
        <p>正在准备连接…</p>
      )}
    </main>
  );
}

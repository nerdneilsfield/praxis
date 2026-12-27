import { useEffect, useState } from "react";
import { Copy, Fingerprint } from "lucide-react";
import { copyText } from "../utils/clipboard";
import { parseOffer, saveHost } from "./hosts";
import { connect, createHost, deviceId, type Host } from "./transport";

export function PairGuide({ onPaired }: { onPaired(host: Host): void }) {
  const [copied, setCopied] = useState(false);
  const [offer, setOffer] = useState("");
  const [error, setError] = useState("");
  const command = "praxis relay pair";
  if (offer) return <Pairing offer={offer} onPaired={onPaired} cancel={() => setOffer("")} />;
  return <section className="relay relay-guide">
    <h2>配对新主机</h2>
    <p>在目标主机已登录的工作台顶部点击「配对」，生成邀请链接。请只导入可信主机的邀请，批准后此浏览器将拥有完整的 Owner 权限。</p>
    <form onSubmit={event => {
      event.preventDefault();
      try {
        const url = new URL(String(new FormData(event.currentTarget).get("link")).trim());
        const value = new URLSearchParams(url.hash.slice(1)).get("offer");
        if (!value || !["https:", "http:"].includes(url.protocol)) throw new Error();
        setError("");
        setOffer(value);
      } catch { setError("请粘贴包含邀请信息的完整链接。"); }
    }}>
      <input name="link" required autoComplete="off" aria-label="邀请链接" placeholder="粘贴邀请链接" className="mt-2 w-full rounded border border-[var(--border-default)] p-2" />
      <button type="submit">导入邀请</button>
      {error && <p role="alert">{error}</p>}
    </form>
    <details><summary>也可在目标主机终端生成邀请</summary>
      <button onClick={async () => setCopied(await copyText(command))}>
        <code>{command}</code><Copy size={16} />{copied ? "已复制" : "复制"}
      </button>
    </details>
  </section>;
}

export function Pairing({ offer, onPaired, cancel }: {
  offer: string; onPaired(host: Host): void; cancel(): void;
}) {
  const [host, setHost] = useState<Host>();
  const [fingerprint, setFingerprint] = useState("");
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    async function pair() {
      const parsed = parseOffer(offer);
      const target = await createHost(parsed);
      signal.throwIfAborted();
      setHost(target);
      setFingerprint(await deviceId(target));
      await connect(target, parsed.invite, signal, () => {}, () => {});
      signal.throwIfAborted();
      await saveHost(target);
      if (!signal.aborted) onPaired(target);
    }
    void pair().catch(reason => {
      if (!signal.aborted) setError(reason instanceof SyntaxError ? "邀请格式无效" : reason.message);
    }).finally(() => controller.abort());
    return () => controller.abort();
  }, [offer, onPaired]);
  return <section className="relay relay-guide">
    {host && <><h2><bdi>{host.name}</bdi></h2>
      <p>中继服务器 <bdi>{host.relay}</bdi></p>
      {host.down && <p>下载地址 <bdi>{host.down}</bdi></p>}
    </>}
    {error ? <p role="alert">{error}</p> : <>
      <p>配对后此浏览器拥有主机的完整 Owner 权限。请在目标工作台或终端核对设备指纹后确认。</p>
      <div className="relay-fingerprint"><Fingerprint size={28}/><code>{fingerprint || "正在生成指纹…"}</code></div>
      <p role="status">等待主机批准…</p>
    </>}
    <button onClick={cancel}>{error ? "返回" : "取消配对"}</button>
  </section>;
}

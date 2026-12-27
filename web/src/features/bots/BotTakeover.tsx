import { useRef, useState } from "react";
import { isActiveConnection } from "../../rpc/active";
import { showConnectedSession, useConnection, useConnections } from "../../rpc/connection";
import type { Target } from "./delivery";

export function BotTakeover({ target, onClose }: { target: Target; onClose: () => void }) {
  const root = useRef<HTMLDivElement>(null);
  const source = useConnection();
  const generation = source.generation;
  const online = useConnections().filter((c) => c.client.getState() === "connected");
  const [key, setKey] = useState(() => online.find((c) => c.instanceKey === target.target_key)?.key ?? "");
  const [message, setMessage] = useState("");
  const [checking, setChecking] = useState(false);
  const conn = online.find((c) => c.key === key);
  async function open() {
    if (!conn) return;
    const auth = conn.client.getInitInfo();
    setChecking(true);
    setMessage("");
    try {
      // Owner identity on the chosen connection, never the Bot's delegation.
      const identity = (await conn.client.call("bot/delivery", {
        op: "identity",
      })) as { public_key: string };
      if (!root.current || !isActiveConnection(source, generation) || conn.client.getInitInfo() !== auth)
        return;
      if (identity.public_key !== target.target_key) {
        setMessage("主机指纹不符，请选择目标 Chat 所在的连接。");
        return;
      }
      const resolved = await conn.client.call("session/resolve", {
        reference: target.session_id,
      });
      if (!root.current || !isActiveConnection(source, generation)) return;
      if (
        !auth ||
        conn.client.getInitInfo() !== auth ||
        resolved.session_id !== target.session_id ||
        !showConnectedSession(conn, target.session_id)
      ) {
        setMessage("连接或 Chat 已变化，请重新核对。");
        return;
      }
      onClose();
    } catch {
      setMessage("无法通过本人连接核对主机和 Chat，请检查连接及访问权限。");
    } finally {
      setChecking(false);
    }
  }
  return (
    <div ref={root} className="space-y-1">
      <div className="flex flex-wrap gap-2">
        <select
          aria-label="本人接手连接"
          value={key}
          disabled={checking}
          className="min-w-0 flex-1 rounded-md border border-[var(--border-default)] bg-[var(--bg-canvas)] p-2 text-xs"
          onChange={(e) => {
            setKey(e.target.value);
            setMessage("");
          }}
        >
          <option value="">选择本人已连接的目标主机</option>
          {online.map((c) => (
            <option key={c.key} value={c.key}>
              {c.label} · {c.key}
            </option>
          ))}
        </select>
        <button
          className="px-2 text-xs text-[var(--signal)] disabled:opacity-40"
          disabled={!conn || checking}
          onClick={() => void open()}
        >
          {checking ? "核对中…" : "打开原聊天并接手"}
        </button>
      </div>
      <p role="status" className="text-xs text-[var(--text-muted)]">
        {message || "目标主机未列出时，请先用本人身份连接。"}
      </p>
    </div>
  );
}

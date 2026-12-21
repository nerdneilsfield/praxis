import React, { useEffect, useRef, useState } from "react";
import { KeyRound, Loader2, Terminal } from "lucide-react";
import { loginWithToken, pairWithCode } from "../rpc/auth";

export const LoginView: React.FC<{
  version?: string;
  remote?: string | null;
  onAuthenticated: () => void;
}> = ({ version, remote, onAuthenticated }) => {
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (window.matchMedia("(pointer: fine)").matches && window.innerWidth >= 768) {
      inputRef.current?.focus();
    }
  }, []);

  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    const code = params.get("pair");
    if (!code) return;
    // Strip one-time code from browser address bar immediately.
    params.delete("pair");
    const nextUrl =
      window.location.pathname +
      (params.toString() ? `?${params.toString()}` : "") +
      window.location.hash;
    window.history.replaceState({}, "", nextUrl);

    setBusy(true);
    setError(null);
    void pairWithCode(code)
      .then(() => onAuthenticated())
      .catch((err) => {
        setError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => setBusy(false));
  }, [onAuthenticated]);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!token.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await loginWithToken(token.trim());
      onAuthenticated();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className="flex min-h-full items-center justify-center p-4 pt-[max(1rem,env(safe-area-inset-top))] pr-[max(1rem,env(safe-area-inset-right))] pb-[max(1rem,env(safe-area-inset-bottom))] pl-[max(1rem,env(safe-area-inset-left))]"
      style={{ background: "var(--bg-canvas)" }}
    >
      <div
        className="w-full max-w-md rounded-lg border p-6"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-default)",
        }}
      >
        <div className="mb-5 flex items-center gap-2.5">
          <div
            className="flex h-9 w-9 items-center justify-center rounded-md border"
            style={{
              background: "var(--bg-elevated)",
              borderColor: "var(--border-default)",
              color: "var(--accent)",
            }}
          >
            <Terminal size={18} />
          </div>
          <div>
            <h1 className="m-0 text-base font-semibold">Praxis Web</h1>
            <div className="text-xs" style={{ color: "var(--text-secondary)" }}>
              {version ? `v${version}` : "owner workbench"}
              {remote ? ` · remote ${remote}` : ""}
            </div>
          </div>
        </div>

        <p className="mb-2 text-sm" style={{ color: "var(--text-secondary)" }}>
          输入启动终端中显示的访问口令，或直接点击终端打印的一次性配对链接登录。
        </p>
        <p className="mb-4 text-xs" style={{ color: "var(--text-muted)" }}>
          若在 iOS 主屏幕 PWA 打开，可直接输入终端打印的访问 token 登录。
        </p>

        <form onSubmit={(e) => void submit(e)} className="space-y-3">
          <div>
            <label
              htmlFor="praxis-token"
              className="mb-1.5 block text-xs font-medium"
              style={{ color: "var(--text-secondary)" }}
            >
              访问口令 (Token)
            </label>
            <div className="relative">
              <KeyRound
                size={15}
                className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2"
                style={{ color: "var(--text-muted)" }}
              />
              <input
                ref={inputRef}
                id="praxis-token"
                type="password"
                autoComplete="current-password"
                value={token}
                onChange={(e) => setToken(e.target.value)}
                placeholder="粘贴终端显示的 token"
                className="mono w-full rounded-md border py-2 pl-9 pr-3 text-sm"
                style={{
                  background: "var(--bg-input)",
                  borderColor: "var(--border-default)",
                }}
              />
            </div>
          </div>

          {error && (
            <div
              className="rounded-md border px-3 py-2 text-xs"
              style={{
                background: "var(--danger-soft)",
                borderColor: "var(--danger)",
                color: "var(--danger)",
              }}
            >
              {error}
            </div>
          )}

          <button
            type="submit"
            disabled={busy || !token.trim()}
            className="flex min-h-10 w-full items-center justify-center gap-2 rounded-md px-4 py-2 text-sm font-medium disabled:opacity-50"
            style={{
              background: "var(--accent)",
              color: "var(--text-inverse)",
            }}
          >
            {busy && <Loader2 size={15} className="animate-spin" />}
            <span>{busy ? "验证中..." : "连接工作台"}</span>
          </button>
        </form>
      </div>
    </div>
  );
};

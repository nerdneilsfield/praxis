import { memo, useEffect, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { ImageIcon } from "lucide-react";
import { extractAssistantFromModelOutput } from "../features/chat/chatMarkdown";
import type { ArtifactInfo, ImageRef, SessionEvent } from "../rpc/types.generated";
import { base64ToBytes } from "../utils/base64";
import { formatFullDateTime } from "../utils/time";
import { isExternalWorkspacePath, parseWorkspaceLinkTarget } from "../utils/workspacePath";
import type { RelayRpc } from "./rpc";

function Image({ rpc, sessionId, image }: { rpc: RelayRpc; sessionId: string; image: ImageRef }) {
  const [load, setLoad] = useState(false);
  const [url, setUrl] = useState("");
  const [error, setError] = useState("");
  useEffect(() => {
    if (!load) return;
    let disposed = false;
    let src = "";
    void rpc
      .call("session/blob", { session_id: sessionId, sha256: image.sha256 })
      .then(({ mime, data }) => {
        if (disposed) return;
        if (!/^image\/(png|jpeg|gif|webp)$/.test(mime)) throw new Error("不支持的图片格式");
        src = URL.createObjectURL(new Blob([new Uint8Array(base64ToBytes(data))], { type: mime }));
        setUrl(src);
      })
      .catch((err) => {
        if (!disposed) {
          setError(err.message);
          setLoad(false);
        }
      });
    return () => {
      disposed = true;
      if (src) URL.revokeObjectURL(src);
    };
  }, [load, rpc, sessionId, image.sha256]);
  return url && load ? (
    <img alt={image.name ?? "会话图片"} src={url} />
  ) : (
    <button disabled={rpc.signal.aborted || load} onClick={() => setLoad(true)}>
      <ImageIcon size={16} />
      {error || image.name || "查看图片"}
    </button>
  );
}

interface Source {
  rpc: RelayRpc;
  sessionId: string;
  workspace: string;
}

function Preview({
  rpc,
  sessionId,
  workspace,
  path,
  artifact = false,
  children,
}: Source & { path: string; artifact?: boolean; children: React.ReactNode }) {
  const [preview, show] = useState<string>();
  const [loading, setLoading] = useState(false);
  async function read() {
    if (preview !== undefined) return show(undefined);
    setLoading(true);
    try {
      const limit = 64 * 1024;
      const chunk = artifact
        ? await rpc.call("artifacts/read", { session_id: sessionId, ref: path, limit })
        : await rpc.call("workspace/fileReadChunk", { workspace: workspace, path, limit });
      const bytes = base64ToBytes(chunk.data);
      if (bytes.includes(0)) throw new Error("无法预览二进制内容");
      const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes, { stream: !chunk.eof });
      show((text || "空文件") + (chunk.eof ? "" : "\n…仅显示首段内容"));
    } catch (err) {
      show(err instanceof TypeError ? "无法预览非 UTF-8 内容" : (err as Error).message);
    } finally {
      setLoading(false);
    }
  }
  return (
    <>
      <button
        className="relay-file"
        type="button"
        title={path}
        aria-expanded={preview !== undefined}
        disabled={loading || rpc.signal.aborted}
        onClick={() => void read()}
      >
        {children}
      </button>
      {preview !== undefined && <span className="relay-preview">{preview}</span>}
    </>
  );
}

// The local markdown renderer resolves paths through /api. Never fetch URLs from remote content.
const Answer = memo(function Answer({ text, rpc, sessionId, workspace }: Source & { text: string }) {
  return (
    <div className="praxis-prose">
      <Markdown
        remarkPlugins={[remarkGfm]}
        components={{
          img: ({ alt }) => <span>[{alt || "图片"}]</span>,
          a: ({ href, children }) => {
            if (!href || href.startsWith("#")) return <span>{children}</span>;
            if (/^https?:\/\//i.test(href))
              return (
                <a href={href} target="_blank" rel="noreferrer">
                  {children}
                </a>
              );
            const { path } = parseWorkspaceLinkTarget(href, workspace, "", true);
            if (!path || isExternalWorkspacePath(path)) return <span>{children}</span>;
            return (
              <Preview rpc={rpc} sessionId={sessionId} workspace={workspace} path={path}>
                {children}
              </Preview>
            );
          },
        }}
      >
        {text}
      </Markdown>
    </div>
  );
});

export const Messages = memo(function Messages({
  events,
  rpc,
  sessionId,
  workspace,
}: Source & { events: SessionEvent[] }) {
  let previous: { turn: string; text: string } | undefined;
  return events.map((event) => {
    const { seq, kind, turn_id, at } = event;
    const data = (event.payload ?? {}) as Record<string, unknown>;
    const time = <time dateTime={at}>{formatFullDateTime(at)}</time>;
    if (kind === "user_message") {
      previous = undefined;
      const images = Array.isArray(data.images) ? (data.images as ImageRef[]) : [];
      return (
        <article key={seq} className="relay-user">
          <header>用户{time}</header>
          <p>{String(data.content ?? data.text ?? "")}</p>
          {images.map((image, i) => (
            <Image key={i} rpc={rpc} sessionId={sessionId} image={image} />
          ))}
        </article>
      );
    }
    if (kind === "turn_finished" || kind === "model_output") {
      const text =
        kind === "turn_finished"
          ? String(data.text ?? "")
          : extractAssistantFromModelOutput(event.payload).text;
      if (
        !text.trim() ||
        (kind === "turn_finished" && previous?.turn === turn_id && previous.text === text.trim())
      )
        return null;
      previous = { turn: turn_id, text: text.trim() };
      return (
        <article key={seq}>
          <header>Praxis{time}</header>
          <Answer text={text} rpc={rpc} sessionId={sessionId} workspace={workspace} />
        </article>
      );
    }
    if (kind === "result_published") {
      const artifacts = Array.isArray(data.artifacts) ? (data.artifacts as ArtifactInfo[]) : [];
      return (
        <article key={seq}>
          <header>
            {String(data.title ?? "发布结果")}
            {time}
          </header>
          <Answer text={String(data.text ?? "")} rpc={rpc} sessionId={sessionId} workspace={workspace} />
          {artifacts.map(({ id, name }) => (
            <Preview key={id} artifact rpc={rpc} sessionId={sessionId} workspace={workspace} path={id}>
              查看产物 {name || id.slice(0, 8)}
            </Preview>
          ))}
        </article>
      );
    }
    if (kind === "execution_finished") {
      const output = data.output ?? data.result ?? data.error;
      return (
        <details key={seq}>
          <summary>
            {data.ok === false || data.error ? "执行失败" : "执行记录"}　{String(data.tool ?? "")} {time}
          </summary>
          <pre>
            {String(data.command ?? data.code ?? "")}
            {"\n"}
            {typeof output === "string" ? output : JSON.stringify(output, null, 2)}
          </pre>
        </details>
      );
    }
    if (kind === "turn_failed" || kind === "turn_cancelled") {
      return (
        <p key={seq} className="relay-notice">
          {kind === "turn_failed" ? "回合失败" : "已取消回合"}　
          {String(data.reason ?? data.error ?? data.message ?? "")}
        </p>
      );
    }
    return null;
  });
});

import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Copy, Sparkles, Square } from "lucide-react";
import { useConnection } from "../../rpc/connection";
import { newClientMsgId } from "../../rpc/client";
import { copyText } from "../../utils/clipboard";
import {
  finishRewrite,
  missingVariables,
  modes,
  rewriteInstructions,
  writingRules,
  type EnhancerMode,
} from "./enhancer";

const customKey = "praxis-prompt-enhancer-custom";
const modelKey = "praxis-prompt-enhancer-model";
const inputClass =
  "w-full min-w-0 rounded-lg border border-[var(--border-default)] bg-[var(--bg-input)] p-2 text-base sm:text-sm";
const buttonClass =
  "inline-flex min-h-9 items-center justify-center gap-1.5 rounded-lg border border-[var(--border-default)] px-3 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-50";

interface Props {
  sessionId: string;
  workspace: string;
  initialText?: string;
  onClose: () => void;
  onSaveTemplate: (text: string) => void;
}

export function PromptEnhancer({ sessionId, workspace, initialText, onClose, onSaveTemplate }: Props) {
  const { client, storage, store } = useConnection();
  const [source, setSource] = useState(() => initialText ?? store.getState().drafts[sessionId]?.text ?? "");
  const [result, setResult] = useState("");
  const [mode, setMode] = useState<EnhancerMode>("深度优化");
  const [custom, setCustom] = useState(() => storage.getItem(customKey) ?? "");
  const [actual, setActual] = useState("");
  const [expected, setExpected] = useState("");
  const [lastSource, setLastSource] = useState("");
  const [resultModel, setResultModel] = useState("");
  const missing = result ? missingVariables(lastSource, result) : [];
  const diagnosis = mode === "失败案例修订";
  const instructions = rewriteInstructions(mode, custom);
  const [rules, setRules] = useState(true);
  const [choice, setChoice] = useState(() => storage.getItem(modelKey) ?? "");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const request = useRef<string | null>(null);
  const output = useRef<HTMLTextAreaElement>(null);
  const catalog = useQuery({
    queryKey: ["models", workspace],
    queryFn: () => client.call("models/list", { workspace }),
    staleTime: 60_000,
  });
  const data = catalog.data as { current?: string; models?: { key: string; usable?: boolean }[] } | undefined;
  const options = data?.models?.filter((m) => m.usable !== false).map((m) => m.key) ?? [];
  const model = choice || data?.current || "";
  const available = options.includes(model);

  useEffect(
    () => () => {
      if (request.current) {
        void client
          .call("session/btwCancel", { session_id: sessionId, workspace, request_id: request.current })
          .catch(() => {});
        request.current = null;
      }
    },
    [client, sessionId, workspace],
  );

  function savePreference(key: string, value: string) {
    try {
      if (value.trim()) storage.setItem(key, value);
      else storage.removeItem(key);
      return true;
    } catch {
      store.getState().pushToast("warn", "浏览器未保存设置，本次仍可使用。");
      return false;
    }
  }

  async function optimize() {
    const id = newClientMsgId();
    request.current = id;
    setBusy(true);
    setError("");
    try {
      const response = await client.call(
        "session/rewrite",
        {
          session_id: sessionId,
          workspace,
          request_id: id,
          model,
          instructions,
          text: diagnosis ? JSON.stringify({ originalPrompt: source, actual, expected }) : source,
        },
        { timeoutMs: 0 },
      );
      if (request.current !== id) return;
      setLastSource(source);
      setResultModel(model);
      setResult(finishRewrite(response.text, rules));
      requestAnimationFrame(() => output.current?.focus());
    } catch (e) {
      if (request.current === id) setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (request.current === id) {
        request.current = null;
        setBusy(false);
      }
    }
  }
  async function stop() {
    const id = request.current;
    if (!id) return;
    request.current = null;
    setBusy(false);
    try {
      await client.call("session/btwCancel", { session_id: sessionId, workspace, request_id: id });
    } catch (e) {
      setError(`停止请求失败，模型可能仍在运行。${String(e)}`);
    }
  }

  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-3 py-4 text-sm sm:p-5">
      <fieldset disabled={busy} className="grid min-w-0 gap-3 md:grid-cols-[minmax(0,1fr)_12rem]">
        <label className="grid min-w-0 gap-1 text-xs">
          优化模型
          <select
            aria-label="优化模型"
            className={inputClass}
            value={choice}
            onChange={(e) => {
              const key = e.target.value;
              setChoice(key);
              savePreference(modelKey, key);
            }}
          >
            <option value="">{data?.current ? `主机默认 · ${data.current}` : "选择优化模型"}</option>
            {choice && !available && (
              <option disabled value={choice}>
                {choice} · 不可用
              </option>
            )}
            {options.map((key) => (
              <option key={key} value={key}>
                {key}
              </option>
            ))}
          </select>
        </label>
        <label className="grid min-w-0 gap-1 text-xs">
          优化方式
          <select
            className={inputClass}
            aria-label="优化方式"
            value={mode}
            onChange={(e) => {
              const next = e.target.value as EnhancerMode;
              setMode(next);
              setRules(next === "深度优化");
            }}
          >
            {Object.keys(modes).map((name) => (
              <option key={name}>{name}</option>
            ))}
          </select>
        </label>
      </fieldset>
      <p className="my-2 text-xs leading-5 text-[var(--text-muted)]">
        按主机记住模型。只发送面板内的规则和材料，不带会话历史。优化使用所选模型的额度，不改变会话模型。
      </p>
      {mode === "自定义" && (
        <div className="mb-3 space-y-1">
          <label htmlFor="enhance-custom" className="text-xs">
            自定义元提示词
          </label>
          <textarea
            id="enhance-custom"
            className={inputClass}
            disabled={busy}
            rows={4}
            placeholder="粘贴改写规则。原文在下方单独填写。"
            value={custom}
            onChange={(e) => setCustom(e.target.value)}
          />
          <button
            type="button"
            className={buttonClass}
            disabled={busy}
            onClick={() => {
              if (!savePreference(customKey, custom)) return;
              store.getState().pushToast("ok", custom.trim() ? "已保存本机优化规则" : "已清除本机优化规则");
            }}
          >
            {custom.trim() ? "保存优化规则" : "清除已保存规则"}
          </button>
        </div>
      )}
      {catalog.error ? (
        <p role="alert">{catalog.error.message}</p>
      ) : (
        !catalog.isLoading &&
        !available && (
          <p role="status" className="text-[var(--warn)]">
            {!options.length
              ? "当前主机没有可用模型，请先配置模型。"
              : choice
                ? "已保存的模型不可用，请重新选择。"
                : "请选择可用模型。"}
          </p>
        )
      )}
      <div className="mb-3 flex flex-wrap items-center justify-between gap-2 text-xs">
        <label className="flex items-center gap-1">
          <input
            type="checkbox"
            checked={rules}
            disabled={busy}
            onChange={(e) => setRules(e.target.checked)}
          />
          附加 Writing rules
        </label>
        <details className="group min-w-0 open:w-full">
          <summary className="cursor-pointer text-[var(--accent)]">查看优化规则</summary>
          <pre className="mt-2 max-h-48 overflow-y-auto whitespace-pre-wrap break-words rounded-md bg-[var(--bg-code)] p-3 leading-5">
            {instructions}
            {rules && `\n\n${writingRules}`}
          </pre>
        </details>
      </div>
      <div className="grid gap-4 md:grid-cols-2">
        <div className="min-w-0 space-y-2">
          <label className="flex items-center justify-between text-xs font-medium" htmlFor="enhance-source">
            原始提示词<span>{source.length} 字符</span>
          </label>
          <textarea
            autoFocus
            id="enhance-source"
            aria-label="原始提示词"
            className={`${inputClass} h-36 leading-6 md:h-[min(40dvh,320px)]`}
            value={source}
            disabled={busy}
            onChange={(e) => setSource(e.target.value)}
            placeholder="粘贴或输入要优化的提示词…"
          />
          {diagnosis && (
            <fieldset disabled={busy} className="grid gap-2 text-xs">
              <label>
                实际输出
                <textarea
                  className={inputClass}
                  value={actual}
                  onChange={(e) => setActual(e.target.value)}
                  rows={3}
                />
              </label>
              <label>
                期望输出
                <textarea
                  className={inputClass}
                  value={expected}
                  onChange={(e) => setExpected(e.target.value)}
                  rows={3}
                />
              </label>
            </fieldset>
          )}
          {busy ? (
            <button className={buttonClass} onClick={stop}>
              <Square size={14} />
              停止优化
            </button>
          ) : (
            <button
              className="inline-flex min-h-9 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-4 text-xs font-medium text-[var(--text-inverse)] disabled:opacity-50"
              disabled={
                !available ||
                !source.trim() ||
                (mode === "自定义" && !custom.trim()) ||
                (diagnosis && (!actual.trim() || !expected.trim()))
              }
              onClick={optimize}
            >
              <Sparkles size={14} />
              {result ? "重新优化" : "开始优化"}
            </button>
          )}
          {error && (
            <p role="alert" className="break-words text-xs text-[var(--danger)]">
              {error}
            </p>
          )}
        </div>
        <div className="min-w-0 space-y-2">
          <label className="flex items-center justify-between text-xs font-medium" htmlFor="enhance-result">
            <span className="truncate">优化结果{resultModel && ` · ${resultModel}`}</span>
            <span className="shrink-0">{result.length} 字符</span>
          </label>
          <textarea
            id="enhance-result"
            ref={output}
            aria-label="优化结果"
            className={`${inputClass} h-48 leading-6 md:h-[min(40dvh,320px)]`}
            value={result}
            disabled={busy}
            onChange={(e) => setResult(e.target.value)}
            placeholder={busy ? "正在优化…" : "可以先编辑结果，再放入草稿。"}
          />
          {result && source !== lastSource && (
            <p role="status" className="text-xs text-[var(--warn)]">
              原文已变更，当前结果来自上一次优化。
            </p>
          )}
          {missing.length > 0 && (
            <p role="status" className="break-all text-xs text-[var(--warn)]">
              结果缺少原文变量，建议核对后使用。{missing.join("、")}
            </p>
          )}
          <fieldset disabled={busy || !result.trim()} className="flex flex-wrap gap-2">
            <button
              className={buttonClass}
              onClick={async () => {
                const ok = await copyText(result);
                store.getState().pushToast(ok ? "ok" : "warn", ok ? "已复制优化结果" : "复制失败");
              }}
            >
              <Copy size={13} />
              复制
            </button>
            <button className={buttonClass} onClick={() => onSaveTemplate(result)}>
              存为模板
            </button>
            <button
              className={`${buttonClass} bg-[var(--accent-soft)] text-[var(--accent)]`}
              onClick={() => {
                store.getState().setDraftText(sessionId, result);
                onClose();
              }}
            >
              替换草稿
            </button>
          </fieldset>
        </div>
      </div>
    </div>
  );
}

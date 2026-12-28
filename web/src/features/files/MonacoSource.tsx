import { useLayoutEffect, useRef, type RefObject } from "react";
import { editor, Range, Uri } from "monaco-editor/editor.js";
import "monaco-editor/editor/browser/coreCommands.js";
import "monaco-editor/features/clipboard/register.js";
import "monaco-editor/features/wordOperations/register.js";
import "monaco-editor/features/linesOperations/register.js";
import "monaco-editor/features/contextmenu/register.js";
import "monaco-editor/features/bracketMatching/register.js";
import "monaco-editor/features/folding/register.js";
import "monaco-editor/features/tokenization/register.js";
import "monaco-editor/features/codicon/register.js";
import "monaco-editor/languages/definitions/rust/register.js";
import "monaco-editor/languages/definitions/typescript/register.js";
import "monaco-editor/languages/definitions/javascript/register.js";
import "monaco-editor/languages/definitions/python/register.js";
import "monaco-editor/languages/definitions/markdown/register.js";
import "monaco-editor/languages/definitions/css/register.js";
import "monaco-editor/languages/definitions/html/register.js";
import "monaco-editor/languages/definitions/xml/register.js";
import "monaco-editor/languages/definitions/shell/register.js";
import "monaco-editor/languages/definitions/go/register.js";
import "monaco-editor/languages/definitions/cpp/register.js";
import "monaco-editor/languages/definitions/yaml/register.js";
import "monaco-editor/languages/features/json/register.js";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";
import JsonWorker from "monaco-editor/languages/features/json/json.worker.js?worker";
import { useAppStore } from "../../stores/app";

globalThis.MonacoEnvironment = {
  getWorker: (_, label) => label === "json" ? new JsonWorker() : new EditorWorker(),
};

function applyTheme(node: HTMLElement) {
  const style = getComputedStyle(node);
  const color = (name: string) => style.getPropertyValue(`--${name}`).trim();
  const dark = style.colorScheme === "dark";
  const accent = color("accent");
  const signal = color("signal");
  const foreground = color("text-primary");
  const background = color("bg-canvas");
  editor.defineTheme("praxis", {
    base: dark ? "vs-dark" : "vs",
    inherit: true,
    rules: [
      { token: "", foreground, background },
      { token: "keyword", foreground: signal },
      { token: "type", foreground: color("user-bar") },
      { token: "number", foreground: accent },
      { token: "string", foreground: color("ok") },
      { token: "comment", foreground: color("text-muted"), fontStyle: "italic" },
    ],
    colors: {
      "editor.background": background,
      "editor.foreground": foreground,
      "editorLineNumber.foreground": color("text-muted"),
      "editorLineNumber.activeForeground": foreground,
      "editorCursor.foreground": signal,
      "editor.lineHighlightBackground": `${accent}12`,
      "editor.selectionBackground": `${accent}50`,
      "editor.inactiveSelectionBackground": `${accent}38`,
      "scrollbarSlider.background": `${accent}58`,
      "scrollbarSlider.hoverBackground": `${accent}88`,
      "focusBorder": accent,
    },
  });
  editor.setTheme("praxis");
}

export type SourceBuffer = {
  model: editor.ITextModel;
  view: editor.ICodeEditorViewState | null;
};

// Drawer and full-screen panels remount independently. Keep only their last view, never a live model.
const views = new Map<string, editor.ICodeEditorViewState>();
let modelId = 0;

type Props = {
  cacheKey: string;
  editorRef: RefObject<editor.IStandaloneCodeEditor | null>;
  buffers: Map<string, SourceBuffer>;
  path: string;
  text: string;
  filtered: boolean;
  readOnly: boolean;
  wrap: boolean;
  pendingLine: number | null;
  onJump: () => void;
  onChange: (text: string) => void;
  matches: { from: number; to: number }[];
  matchIndex: number;
  query: string;
  caseSensitive: boolean;
};

export default function MonacoSource(props: Props) {
  const { editorRef, buffers, path, text, filtered, readOnly, wrap, pendingLine, matches, matchIndex } = props;
  const node = useRef<HTMLDivElement>(null);
  const latest = useRef(props);
  latest.current = props;
  const palette = useAppStore((s) => s.palette);
  const density = useAppStore((s) => s.density);

  useLayoutEffect(() => {
    const el = node.current!;
    const view = editor.create(el, {
      model: null,
      automaticLayout: true,
      minimap: { enabled: false },
      stickyScroll: { enabled: false },
      scrollBeyondLastLine: false,
      lineNumbersMinChars: 3,
      lineDecorationsWidth: 12,
      padding: { top: 6, bottom: 6 },
      scrollbar: { verticalScrollbarSize: 12, horizontalScrollbarSize: 12 },
      fixedOverflowWidgets: true,
      ariaLabel: "文件源码",
    });
    editorRef.current = view;
  }, [editorRef]);

  useLayoutEffect(() => {
    const style = getComputedStyle(node.current!);
    const fontSize = parseFloat(style.fontSize);
    applyTheme(node.current!);
    editorRef.current!.updateOptions({
      fontSize, lineHeight: Math.round(fontSize * 1.65), fontFamily: style.fontFamily,
    });
  }, [editorRef, palette, density]);

  useLayoutEffect(() => {
    editorRef.current!.updateOptions({ readOnly, wordWrap: wrap ? "on" : "off" });
  }, [editorRef, readOnly, wrap]);

  useLayoutEffect(() => {
    const view = editorRef.current!;
    const key = `${props.cacheKey}\0${path}`;
    let buffer = filtered ? undefined : buffers.get(path);
    if (!buffer) {
      // Every panel owns its models. A fresh URI isolates identical paths across hosts and panes.
      const uri = Uri.from({ scheme: "praxis", authority: `editor-${++modelId}`, path: `/${path}` });
      const language = /\.mdx$/i.test(path) ? "markdown" : /\.svg$/i.test(path) ? "xml" : undefined;
      buffer = { model: editor.createModel(latest.current.text, language, uri), view: filtered ? null : views.get(key) ?? null };
      if (!filtered) buffers.set(path, buffer);
    }
    const { model } = buffer;
    view.setModel(model);
    view.restoreViewState(buffer.view);
    const subscription = model.onDidChangeContent(() => {
      if (!latest.current.readOnly) latest.current.onChange(model.getValue());
    });
    return () => {
      subscription.dispose();
      buffer.view = view.saveViewState();
      if (!filtered && buffer.view) {
        views.delete(key);
        views.set(key, buffer.view);
        if (views.size > 128) views.delete(views.keys().next().value!);
      }
      view.setModel(null);
      if (filtered) model.dispose();
    };
  }, [editorRef, buffers, props.cacheKey, path, filtered]);

  useLayoutEffect(() => {
    const model = editorRef.current!.getModel()!;
    if (model.getValue() !== text) model.setValue(text);
  }, [editorRef, path, filtered, text]);

  useLayoutEffect(() => {
    if (pendingLine == null) return;
    const view = editorRef.current!;
    const lineNumber = Math.max(1, Math.min(pendingLine, view.getModel()!.getLineCount()));
    view.setPosition({ lineNumber, column: 1 });
    view.revealLineInCenter(lineNumber);
    latest.current.onJump();
  }, [editorRef, path, pendingLine]);

  useLayoutEffect(() => {
    if (!matches.length) return;
    const view = editorRef.current!;
    const model = view.getModel()!;
    const ranges = matches.map(({ from, to }) => Range.fromPositions(model.getPositionAt(from), model.getPositionAt(to)));
    const marks = view.createDecorationsCollection(ranges.map((range) => ({
      range, options: { className: "praxis-source-match" },
    })));
    return () => marks.clear();
  }, [editorRef, path, filtered, matches]);

  // Editing while the find bar is open updates highlights without moving the caret.
  useLayoutEffect(() => {
    const match = latest.current.matches[matchIndex] ?? latest.current.matches[0];
    if (!match) return;
    const view = editorRef.current!;
    const model = view.getModel()!;
    const range = Range.fromPositions(model.getPositionAt(match.from), model.getPositionAt(match.to));
    view.setSelection(range);
    view.revealRangeInCenter(range);
  }, [editorRef, path, filtered, props.query, props.caseSensitive, matchIndex]);

  useLayoutEffect(() => () => {
    editorRef.current?.dispose();
    editorRef.current = null;
  }, [editorRef]);

  return <div ref={node} className="absolute inset-0 touch-none overflow-hidden"
    style={{ fontFamily: "var(--font-mono)", fontSize: "var(--code-size)" }} />;
}

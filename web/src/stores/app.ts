import type { PinnedPort } from "../features/ports/presets";
import { changePhase } from "../utils/activity";
import { type BtwState, type BtwTurn, type Topic, emptyBtw, newTopic, restoreDiscussion, topicOf } from "../features/chat/discussion";
import { useEffect } from "react";
import { useStore } from "zustand";
import type { StoreApi } from "zustand";
import { createStore } from "zustand/vanilla";
import { moveInGroup, sortByTabOrder } from "../utils/tabOrder";
import { toast } from "sonner";
import type {
  GoalBlockInfo as GoalBlock,
  ImageInput,
  InboxEntry,
  InitializeResult,
  SessionEvent,
  TurnProgress,
  UiPanelInfo,
} from "../rpc/types.generated";
import { newClientMsgId, type ConnectionState } from "../rpc/client";
import { getActiveConnection, subscribeActiveConnection } from "../rpc/active";
import { UploadTable } from "../rpc/auth";
import type { DraftComment } from "../components/SelectionCommentBar";
import type { DesktopBrowserState } from "../types/desktop";

/** Storage of one connection instance: the keys below are namespaced by the caller. */
export interface KeyValueStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export function memoryStorage(): KeyValueStorage {
  const items = new Map<string, string>();
  return {
    getItem: (key) => items.get(key) ?? null,
    setItem: (key, value) => {
      items.set(key, value);
    },
    removeItem: (key) => {
      items.delete(key);
    },
  };
}

export type ThemeMode = "dark" | "light";
export type JapanesePaletteId = "kinari" | "seiji" | "rikyu" | "sumi" | "kachi" | "kintsugi" | "yuki" | "sakura" | "kohaku" | "ruri" | "fuji" | "matsu";
export type DensityMode = "compact" | "comfortable" | "spacious";
export const FONT_SCALES = [
  ["xs", "特小"], ["sm", "小"], ["md", "普通"], ["lg", "大"], ["xl", "超大"],
] as const;
export type FontScale = (typeof FONT_SCALES)[number][0];
export type StatusModalTab = "daemon" | "doctor" | "mcp" | "skills" | "config" | "auth" | "logs";
export type DetailLevel = 0 | 1 | 2 | 3; // kept for backward compat
export type DetailPresetId = "text-only" | "compact" | "folded" | "light" | "full" | "custom";
export type ViewMode = "chat" | "forum" | "files" | "git" | "board" | "terminal";
export type RightDrawerTab =
  | "overview"
  | "decisions"
  | "files"
  | "diff"
  | "jobs"
  | "web"
  | "memory"
  | "ports"
  | "browser"
  | "trace"
  | "scripts";

export interface SplitSecondaryState {
  kind: "session" | "terminal" | "port" | "files";
  targetId?: string;
  url?: string;
  title?: string;
}

export interface PinnedApp {
  id: string;
  title: string;
  kind: "port" | "html";
  portTarget?: PinnedPort;
  url?: string;
  html?: string;
  createdAt: number;
}
export type ActiveModal = null | "palette" | "search" | "status" | "help" | "new-acp" | "external" | "outline" | "fingerprint" | "toolbox";
export type SidebarSessionFilter = "all" | "active" | "pinned" | "archived";
export type TabKey = `session:${string}` | `terminal:${string}`;

// Open tabs identify views. Only the UUID before '#' is sent to the daemon.
export function tabSession(view: string): string {
  return view.split("#", 1)[0];
}

export function activeChatTab(s: Pick<AppStore, "activeSessionId" | "tabMru" | "openTabs">): string | null {
  const sid = s.activeSessionId;
  if (!sid) return null;
  const last = s.tabMru.find(k => k.startsWith("session:") && tabSession(k.slice(8)) === sid && s.openTabs.includes(k.slice(8)));
  return last?.slice(8) ?? s.openTabs.find(view => tabSession(view) === sid) ?? sid;
}

export function sessionTabKey(sessionId: string): TabKey {
  return `session:${sessionId}`;
}

export function terminalTabKey(terminalId: string): TabKey {
  return `terminal:${terminalId}`;
}

export function parseTabKey(
  key: string,
): { kind: "session"; id: string } | { kind: "terminal"; id: string } | null {
  if (key.startsWith("session:")) {
    const id = key.slice("session:".length);
    return id ? { kind: "session", id } : null;
  }
  if (key.startsWith("terminal:")) {
    const id = key.slice("terminal:".length);
    return id ? { kind: "terminal", id } : null;
  }
  return null;
}

export interface StandaloneTerminalTab {
  id: string;
  title: string;
  workspace: string;
}

export interface JapanesePaletteMeta {
  id: JapanesePaletteId;
  mode: ThemeMode;
  name: string;
  pair?: JapanesePaletteId;
  jp: string;
  desc: string;
  swatches: [string, string, string];
}

export const JAPANESE_PALETTES: JapanesePaletteMeta[] = [
  {
    id: "kinari",
    mode: "light",
    name: "生成 · 藍朱",
    jp: "Kinari",
    desc: "和纸生成底，日本蓝架构与朱色信号",
    swatches: ["#fbfaf5", "#165e83", "#a34300"],
  },
  {
    id: "seiji",
    mode: "light",
    name: "青磁 · 月白",
    jp: "Seiji",
    desc: "月白瓷器感，青磁深绿与茜红点缀",
    swatches: ["#f3f6f4", "#1d6b62", "#a33523"],
  },
  {
    id: "rikyu",
    mode: "light",
    name: "利休 · 和紙",
    jp: "Rikyu",
    desc: "砂色茶室和纸，利休茶绿与柿渋暖调",
    swatches: ["#f5f1e8", "#4a6242", "#98391d"],
  },
  {
    id: "sumi",
    mode: "dark",
    name: "墨夜 · 藍朱",
    jp: "Sumi",
    desc: "漆墨深夜，浅缥蓝与东云朱高对比",
    swatches: ["#131519", "#6fb3d2", "#f08354"],
  },
  {
    id: "kachi",
    mode: "dark",
    name: "濃藍 · 銀鼠",
    jp: "Kachi-iro",
    desc: "褐返深蓝武士夜色，勿忘草与银朱",
    swatches: ["#0d121c", "#7cc0eb", "#f48660"],
  },
  {
    id: "kintsugi",
    mode: "dark",
    name: "黒曜 · 金継ぎ",
    jp: "Kintsugi",
    desc: "黑漆曜石基底，温润金继与青竹绿",
    swatches: ["#11100f", "#dfa84c", "#ff956f"],
  },
  {"id": "yuki", "mode": "light", "name": "雪白 · 紺青", "jp": "Yuki", "desc": "高对比 · 雪白纸面、深靛蓝与朱印", "swatches": ["#fbfdff", "#00366d", "#912115"], "pair": "ruri"},
  {"id": "sakura", "mode": "light", "name": "桜白 · 臙脂", "jp": "Sakura", "desc": "高对比 · 樱白纸面、胭脂与松叶绿", "swatches": ["#fff8fa", "#7a123f", "#004a3e"], "pair": "fuji"},
  {"id": "kohaku", "mode": "light", "name": "琥珀 · 焦茶", "jp": "Kohaku", "desc": "高对比 · 暖米黄、焦茶与深青", "swatches": ["#fffbef", "#653600", "#004854"], "pair": "matsu"},
  {"id": "ruri", "mode": "dark", "name": "瑠璃 · 山吹", "jp": "Ruri", "desc": "高对比 · 深瑠璃、浅蓝与山吹黄", "swatches": ["#050e22", "#96d9ff", "#ffcf54"], "pair": "yuki"},
  {"id": "fuji", "mode": "dark", "name": "藤夜 · 桃花", "jp": "Fuji", "desc": "高对比 · 深紫墨、浅藤与桃花粉", "swatches": ["#130b1c", "#d5c2ff", "#ffaccb"], "pair": "sakura"},
  {"id": "matsu", "mode": "dark", "name": "松葉 · 金茶", "jp": "Matsu", "desc": "高对比 · 松林深绿、青竹与金茶", "swatches": ["#021712", "#78f5c3", "#ffd188"], "pair": "kohaku"},
];

export const PALETTE_MODE_MAP: Record<JapanesePaletteId, ThemeMode> = {
  kinari: "light",
  seiji: "light",
  rikyu: "light",
  sumi: "dark",
  kachi: "dark",
  kintsugi: "dark",
  yuki: "light",
  sakura: "light",
  kohaku: "light",
  ruri: "dark",
  fuji: "dark",
  matsu: "dark",
};

export const PALETTE_THEME_COLOR: Record<JapanesePaletteId, string> = {
  kinari: "#fbfaf5",
  seiji: "#f3f6f4",
  rikyu: "#f5f1e8",
  sumi: "#131519",
  kachi: "#0d121c",
  kintsugi: "#11100f",
  yuki: "#fbfdff",
  sakura: "#fff8fa",
  kohaku: "#fffbef",
  ruri: "#050e22",
  fuji: "#130b1c",
  matsu: "#021712",
};

export function docksRightPanel(state: Pick<AppStore, "viewMode" | "activeTerminalTabId">, width: number) {
  return width >= 1024 && state.viewMode === "chat" && !state.activeTerminalTabId;
}

export interface TimelineDetailConfig {
  preset: DetailPresetId;
  showThinking: boolean;
  expandThinking: boolean;
  showTools: boolean;
  groupSuccessTools: boolean;
  expandToolDetails: boolean;
  showNotices: boolean;
  showInlineDiff: boolean;
}

export const DETAIL_PRESETS: Record<Exclude<DetailPresetId, "custom">, TimelineDetailConfig> = {
  "text-only": {
    preset: "text-only",
    showThinking: false,
    expandThinking: false,
    showTools: false,
    groupSuccessTools: true,
    expandToolDetails: false,
    showNotices: false,
    showInlineDiff: false,
  },
  compact: {
    preset: "compact",
    showThinking: false,
    expandThinking: false,
    showTools: true,
    groupSuccessTools: true,
    expandToolDetails: false,
    showNotices: true,
    showInlineDiff: false,
  },
  folded: {
    preset: "folded",
    showThinking: true,
    expandThinking: false,
    showTools: true,
    groupSuccessTools: false,
    expandToolDetails: false,
    showNotices: true,
    showInlineDiff: false,
  },
  light: {
    preset: "light",
    showThinking: true,
    expandThinking: true,
    showTools: true,
    groupSuccessTools: false,
    expandToolDetails: true,
    showNotices: true,
    showInlineDiff: true,
  },
  full: {
    preset: "full",
    showThinking: true,
    expandThinking: true,
    showTools: true,
    groupSuccessTools: false,
    expandToolDetails: true,
    showNotices: true,
    showInlineDiff: true,
  },
};

export const DETAIL_PRESET_ORDER: Array<Exclude<DetailPresetId, "custom">> = [
  "text-only",
  "compact",
  "folded",
  "light",
  "full",
];

export const DETAIL_PRESET_META: Record<
  Exclude<DetailPresetId, "custom">,
  { label: string; desc: string }
> = {
  "text-only": { label: "纯对话", desc: "仅显示提问与答复，隐藏工具与思考" },
  compact: { label: "精简", desc: "合并连续成功调用，隐藏思考，保留失败详情" },
  folded: { label: "折叠", desc: "逐条列出工具与思考摘要，按需点击展开" },
  light: { label: "轻度", desc: "默认展开思考、执行结果与文件改动摘要" },
  full: { label: "全量", desc: "完整展示所有思考、代码、输出与内联 Diff" },
};

export interface PendingDecisionItem {
  decision_id: string;
  session_id: string;
  turn_id?: string | null;
  workspace?: string;
  kind: string;
  summary: string;
  paths?: string[];
  diff?: string | null;
  program?: string | null;
  questions?: Array<{
    id?: string;
    header?: string;
    question: string;
    type?: string;
    multi_select?: boolean;
    options?: Array<{ label: string; description?: string; executes_plan?: boolean }>;
    fields?: Array<{
      name: string;
      label?: string;
      type: string;
      required?: boolean;
      default?: unknown;
      placeholder?: string;
      options?: string[];
    }>;
  }>;
  expires_at?: number | null;
  on_timeout?: string | null;
  seq: number;
  at?: string;
  raw: Record<string, unknown>;
}

export interface DraftFile {
  id: string;
  name: string;
  size: number;
  mime: string;
  lastModified?: number;
  path?: string;
  uploading?: boolean;
  uploadId?: string;
  progress?: number;
  paused?: boolean;
  error?: string;
  fileRef?: File;
}

export interface SessionDraft {
  queueEdit?: { seq: number; original: string; text: string };
  source?: { sessionId: string; seq: number; title: string };
  text: string;
  images: Array<ImageInput & { previewUrl: string }>;
  files?: DraftFile[];
  comments?: DraftComment[];
}

export interface SubmittedDraftSnapshot {
  text?: string;
  images?: Array<ImageInput & { previewUrl: string }>;
  fileIds?: Set<string>;
  commentIds?: Set<string>;
}

export interface TodoEntryState {
  id?: number | string;
  text: string;
  status: string;
  phase?: string | null;
  notes?: string;
}

export interface LiveSessionState {
  sessionId: string;
  loaded: boolean;
  loadError?: string | null;
  loadingMore: boolean;
  hasMore: boolean;
  events: SessionEvent[];
  detachedWindow: boolean;
  lastSeq: number;
  busy: boolean;
  turnId: string | null;
  model: string | null;
  effort: string | null;
  progress: TurnProgress | null;
  streamText: string;
  streamReasoning: string;
  turnText: string;
  turnReasoning: string;
  committedTextBytes: number;
  committedReasoningBytes: number;
  streamToolStarted: boolean;
  pending: InboxEntry[];
  paused: boolean;
  panels: UiPanelInfo[];
  todos: TodoEntryState[];
  blocked: GoalBlock | null | undefined;
  expandedCalls: Record<string, boolean>;
  unreadNewWhileScrolled: number;
  highlightSeq: number | null;
  btw: BtwState;
}

export interface OpenFileTarget {
  sessionId?: string | null;
  workspace: string;
  path: string;
  mode?: "preview" | "source" | "table";
  line?: number | null;
  nonce: number;
}

export interface DiffTurnTarget {
  sessionId?: string;
  turnId: string;
  nonce: number;
}

/** Decisions belong to one session: two sessions may reuse the same decision id. */
export function decisionKey(sessionId: string, decisionId: string): string {
  return JSON.stringify([sessionId, decisionId]);
}

function cleanupSessionDraft(
  uploads: UploadTable,
  drafts: Record<string, SessionDraft>,
  sessionIds: string | string[],
): Record<string, SessionDraft> {
  const ids = Array.isArray(sessionIds) ? sessionIds : [sessionIds];
  let next: Record<string, SessionDraft> | null = null;
  for (const sid of ids) {
    uploads.abortSession(sid);
    const draft = drafts[sid];
    if (!draft) continue;
    for (const img of draft.images) {
      try {
        URL.revokeObjectURL(img.previewUrl);
      } catch {
        // ignore
      }
    }
    if (!next) next = { ...drafts };
    delete next[sid];
  }
  return next ?? drafts;
}

export interface ToastNotice {
  id: number;
  kind: "info" | "ok" | "warn" | "error";
  text: string;
}

export interface PendingComposerAttach {
  id: string;
  sessionId?: string;
  text?: string;
  imageDataUrl?: string;
  imageName?: string;
  autoSend?: boolean;
}

export interface AppNotificationItem {
  id: string;
  kind: "done" | "decision" | "error" | "forum" | "info";
  title: string;
  body: string;
  sessionId?: string;
  postId?: string;
  createdAt: number;
  read: boolean;
}

export function createEmptyLiveSession(sessionId: string): LiveSessionState {
  return {
    sessionId,
    loaded: false,
    loadError: null,
    loadingMore: false,
    hasMore: false,
    events: [],
    detachedWindow: false,
    lastSeq: 0,
    busy: false,
    turnId: null,
    model: null,
    effort: null,
    progress: null,
    streamText: "",
    streamReasoning: "",
    turnText: "",
    turnReasoning: "",
    committedTextBytes: 0,
    committedReasoningBytes: 0,
    streamToolStarted: false,
    pending: [],
    paused: false,
    panels: [],
    todos: [],
    blocked: undefined,
    expandedCalls: {},
    unreadNewWhileScrolled: 0,
    highlightSeq: null,
    btw: emptyBtw,
  };
}

function loadInitialPalette(): JapanesePaletteId {
  try {
    const saved = localStorage.getItem("praxis-palette") as JapanesePaletteId | null;
    if (saved && saved in PALETTE_MODE_MAP) return saved;
  } catch {
    // ignore
  }
  if (typeof document !== "undefined") {
    const ds = document.documentElement?.dataset?.palette as JapanesePaletteId | undefined;
    if (ds && ds in PALETTE_MODE_MAP) return ds;
  }
  return loadInitialTheme() === "light" ? "kinari" : "sumi";
}

function loadInitialDensity(): DensityMode {
  try {
    const v = localStorage.getItem("praxis-density");
    if (v === "compact" || v === "comfortable" || v === "spacious") return v;
  } catch {
    // ignore
  }
  return "comfortable";
}

function loadInitialSidebarFilter(): SidebarSessionFilter {
  try {
    const v = localStorage.getItem("praxis-sidebar-filter");
    if (v === "all" || v === "active" || v === "pinned" || v === "archived") return v;
  } catch {
    // ignore
  }
  return "all";
}

function loadInitialFontScale(): FontScale {
  try {
    const v = localStorage.getItem("praxis-font-scale");
    return FONT_SCALES.find(([id]) => id === v)?.[0] ?? "md";
  } catch {
    // ignore
  }
  return "md";
}

export function loadStringArray(storage: KeyValueStorage, key: string): string[] {
  try {
    const raw = storage.getItem(key);
    if (raw) {
      const arr = JSON.parse(raw);
      if (Array.isArray(arr)) return arr.filter((x): x is string => typeof x === "string");
    }
  } catch {
    // ignore
  }
  return [];
}

function loadSessionTags(storage: KeyValueStorage): Record<string, string[]> {
  try {
    const raw = storage.getItem("praxis-session-tags");
    if (raw) {
      const obj = JSON.parse(raw);
      if (obj && typeof obj === "object") return obj as Record<string, string[]>;
    }
  } catch {
    // ignore
  }
  return {};
}

function loadInitialTheme(): ThemeMode {
  try {
    const saved = localStorage.getItem("praxis-theme");
    if (saved === "light" || saved === "dark") return saved;
  } catch {
    // ignore
  }
  if (typeof document !== "undefined" && document.documentElement?.dataset?.theme === "light") {
    return "light";
  }
  return "dark";
}

function loadSavedTabs(storage: KeyValueStorage): string[] {
  try {
    const raw = storage.getItem("praxis-open-tabs");
    if (raw) {
      const arr = JSON.parse(raw);
      if (Array.isArray(arr)) return arr.filter((x): x is string => typeof x === "string");
    }
  } catch {
    // ignore
  }
  return [];
}

function loadNumberPref(key: string, fallback: number, min: number, max: number): number {
  try {
    const v = Number(localStorage.getItem(key));
    if (!Number.isNaN(v) && v >= min && v <= max) return v;
  } catch {
    // ignore
  }
  return fallback;
}

function loadBoolPref(key: string, fallback: boolean): boolean {
  try {
    const v = localStorage.getItem(key);
    if (v === "1") return true;
    if (v === "0") return false;
  } catch {
    // ignore
  }
  return fallback;
}

function loadDetailConfig(): TimelineDetailConfig {
  try {
    const raw = localStorage.getItem("praxis-detail-config");
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<TimelineDetailConfig>;
      if (parsed && typeof parsed === "object") {
        return { ...DETAIL_PRESETS.compact, ...parsed };
      }
    }
  } catch {
    // ignore
  }
  return { ...DETAIL_PRESETS.compact };
}

function saveDetailConfig(cfg: TimelineDetailConfig): void {
  try {
    localStorage.setItem("praxis-detail-config", JSON.stringify(cfg));
  } catch {
    // ignore
  }
}

const PINNED_TABS_KEY = "praxis-pinned-tabs";
const PINNED_APPS_KEY = "praxis-pinned-apps-v1";
const WORKSPACE_SCOPED_TABS_KEY = "praxis-workspace-scoped-tabs";

function loadPinnedApps(storage: KeyValueStorage): PinnedApp[] {
  try {
    const raw = storage.getItem(PINNED_APPS_KEY);
    if (raw) {
      const arr = JSON.parse(raw);
      if (Array.isArray(arr)) {
        return arr.filter(
          (x): x is PinnedApp =>
            Boolean(x) &&
            typeof x === "object" &&
            typeof x.id === "string" &&
            typeof x.title === "string" &&
            (x.kind === "port" || x.kind === "html") &&
            typeof x.createdAt === "number",
        );
      }
    }
  } catch {
    // ignore
  }
  return [];
}

function savePinnedApps(storage: KeyValueStorage, apps: PinnedApp[]): void {
  try {
    storage.setItem(PINNED_APPS_KEY, JSON.stringify(apps));
  } catch {
    // ignore
  }
}
const TAB_ORDER_KEY = "praxis-tab-order";
const TAB_MRU_KEY = "praxis-tab-mru";
const MAX_TAB_MRU = 100;

function isTabKeyString(value: string): value is TabKey {
  return parseTabKey(value) !== null;
}

function loadSavedTabKeys(storage: KeyValueStorage, storageKey: string, maxItems?: number): string[] {
  const arr = loadStringArray(storage, storageKey).filter(isTabKeyString);
  const deduped = Array.from(new Set(arr));
  return maxItems ? deduped.slice(0, maxItems) : deduped;
}

export function saveStringArrayPref(
  storage: KeyValueStorage,
  storageKey: string,
  values: string[],
  maxItems?: number,
): void {
  try {
    const slice = maxItems ? values.slice(0, maxItems) : values;
    storage.setItem(storageKey, JSON.stringify(slice));
  } catch {
    // ignore
  }
}

function moveTabMruFront(storage: KeyValueStorage, mru: string[], key: TabKey): string[] {
  const next = [key, ...mru.filter((k) => k !== key)].slice(0, MAX_TAB_MRU);
  saveStringArrayPref(storage, TAB_MRU_KEY, next, MAX_TAB_MRU);
  return next;
}

function removeTabKeys(
  storage: KeyValueStorage,
  list: string[],
  removeKeys: Set<string>,
  storageKey: string,
  maxItems?: number,
): string[] {
  if (removeKeys.size === 0) return list;
  const next = list.filter((k) => !removeKeys.has(k));
  if (next.length !== list.length) {
    saveStringArrayPref(storage, storageKey, next, maxItems);
  }
  return next;
}

function replaceTabKey(
  storage: KeyValueStorage,
  list: string[],
  oldKey: TabKey,
  newKey: TabKey,
  storageKey: string,
  maxItems?: number,
): string[] {
  if (!list.includes(oldKey)) return list;
  const next = Array.from(new Set(list.map((k) => (k === oldKey ? newKey : k))));
  saveStringArrayPref(storage, storageKey, next, maxItems);
  return next;
}

export function selectVisibleChatId(s: AppStore): string | null {
  if (s.botRoute !== undefined) return s.botRoute;
  return s.viewMode === "chat" && !s.activeTerminalTabId ? s.activeSessionId : null;
}

export function resolveInitialActiveTabs(
  openTabs: string[],
  openTerminalTabs: StandaloneTerminalTab[],
  tabMru: string[],
): { activeSessionId: string | null; activeTerminalTabId: string | null } {
  const openSessionSet = new Set(openTabs);
  const openTerminalSet = new Set(openTerminalTabs.map((t) => t.id));
  const parsedMru = tabMru.map(parseTabKey);

  const mruSession = parsedMru.find(
    (p): p is { kind: "session"; id: string } =>
      p?.kind === "session" && openSessionSet.has(p.id),
  );
  const fallbackView = mruSession?.id ?? openTabs.at(-1);
  const fallbackSessionId = fallbackView ? tabSession(fallbackView) : null;

  const topMru = parsedMru.find(
    (p) =>
      (p?.kind === "session" && openSessionSet.has(p.id)) ||
      (p?.kind === "terminal" && openTerminalSet.has(p.id)),
  );
  if (topMru?.kind === "terminal") {
    return {
      activeSessionId: fallbackSessionId,
      activeTerminalTabId: topMru.id,
    };
  }
  if (topMru?.kind === "session") {
    return {
      activeSessionId: tabSession(topMru.id),
      activeTerminalTabId: null,
    };
  }
  return {
    activeSessionId: fallbackSessionId,
    activeTerminalTabId:
      fallbackSessionId === null && openTerminalTabs.length > 0
        ? openTerminalTabs[openTerminalTabs.length - 1].id
        : null,
  };
}

function saveTabs(storage: KeyValueStorage, tabs: string[]): void {
  try {
    storage.setItem("praxis-open-tabs", JSON.stringify(tabs.slice(0, MAX_TAB_MRU)));
  } catch {
    // ignore
  }
}

function loadSavedTerminalTabs(storage: KeyValueStorage): StandaloneTerminalTab[] {
  try {
    const raw = storage.getItem("praxis-open-terminal-tabs");
    if (raw) {
      const arr = JSON.parse(raw);
      if (Array.isArray(arr)) {
        return arr.filter(
          (x): x is StandaloneTerminalTab =>
            Boolean(x) &&
            typeof x === "object" &&
            typeof x.id === "string" &&
            x.id.length > 0 &&
            typeof x.title === "string" &&
            typeof x.workspace === "string",
        );
      }
    }
  } catch {
    // ignore
  }
  return [];
}

function saveTerminalTabs(storage: KeyValueStorage, tabs: StandaloneTerminalTab[]): void {
  try {
    storage.setItem("praxis-open-terminal-tabs", JSON.stringify(tabs.slice(0, MAX_TAB_MRU)));
  } catch {
    // ignore
  }
}

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

function utf8ByteLength(input: string): number {
  return textEncoder.encode(input).length;
}

function sliceUtf8FromBytes(input: string, startBytes: number): string {
  if (startBytes <= 0) return input;
  const bytes = textEncoder.encode(input);
  if (startBytes >= bytes.length) return "";
  let pos = startBytes;
  while (pos < bytes.length && (bytes[pos] & 0xc0) === 0x80) {
    pos += 1;
  }
  return textDecoder.decode(bytes.subarray(pos));
}

function truncateUtf8Bytes(input: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  const bytes = textEncoder.encode(input);
  if (bytes.length <= maxBytes) return input;
  let cut = maxBytes;
  while (cut > 0 && (bytes[cut] & 0xc0) === 0x80) {
    cut -= 1;
  }
  return textDecoder.decode(bytes.subarray(0, cut));
}

export function computeCommittedBytesForTurn(
  events: SessionEvent[],
  turnId: string | null,
): { textBytes: number; reasoningBytes: number } {
  if (!turnId) return { textBytes: 0, reasoningBytes: 0 };
  let text = "";
  let reasoning = "";
  for (const ev of events) {
    if (ev.turn_id !== turnId || ev.kind !== "model_output") continue;
    const payload = ev.payload;
    const items = Array.isArray(payload)
      ? payload
      : payload &&
          typeof payload === "object" &&
          Array.isArray((payload as Record<string, unknown>).output)
        ? ((payload as Record<string, unknown>).output as unknown[])
        : null;
    if (items) {
      for (const item of items) {
        if (!item || typeof item !== "object") continue;
        const obj = item as Record<string, unknown>;
        if (Array.isArray(obj.content)) {
          for (const part of obj.content) {
            if (part && typeof part === "object") {
              const p = part as Record<string, unknown>;
              if (p.type === "output_text" && typeof p.text === "string") {
                text += p.text;
              }
            }
          }
        }
        if (Array.isArray(obj.reasoning_content)) {
          for (const part of obj.reasoning_content) {
            if (typeof part === "string") {
              reasoning += part;
            }
          }
        } else if (typeof obj.reasoning_content === "string") {
          reasoning += obj.reasoning_content;
        } else if (obj.type !== "reasoning" && typeof obj.reasoning === "string") {
          reasoning += obj.reasoning;
        }
        if (obj.type === "reasoning") {
          if (typeof obj.text === "string") {
            reasoning += obj.text;
          }
          if (Array.isArray(obj.summary)) {
            for (const s of obj.summary) {
              if (
                s &&
                typeof s === "object" &&
                typeof (s as Record<string, unknown>).text === "string"
              ) {
                reasoning += String((s as Record<string, unknown>).text);
              }
            }
          }
        }
      }
    } else if (payload && typeof payload === "object") {
      const obj = payload as Record<string, unknown>;
      if (typeof obj.text === "string") text += obj.text;
      if (typeof obj.reasoning === "string") reasoning += obj.reasoning;
    }
  }
  return {
    textBytes: utf8ByteLength(text),
    reasoningBytes: utf8ByteLength(reasoning),
  };
}

function parseTodoPayload(payload: Record<string, unknown>): TodoEntryState[] {
  const raw = payload.items;
  if (!Array.isArray(raw)) return [];
  const out: TodoEntryState[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const o = item as Record<string, unknown>;
    const text = String(o.text ?? o.content ?? "");
    if (!text) continue;
    out.push({
      id: typeof o.id === "number" || typeof o.id === "string" ? o.id : undefined,
      text,
      status: String(o.status ?? "pending"),
      phase: typeof o.phase === "string" && o.phase ? o.phase : null,
      notes: typeof o.notes === "string" ? o.notes : undefined,
    });
  }
  return out;
}

function parseGoalBlockPayload(payload: Record<string, unknown>): GoalBlock {
  return {
    reason: String(payload.reason ?? "目标已阻塞"),
    category: typeof payload.category === "string" && payload.category ? payload.category : null,
  };
}

function isHumanUserMessagePayload(payload: Record<string, unknown>): boolean {
  return !payload.from;
}

function deriveBlockedFromEvents(events: SessionEvent[]): GoalBlock | null {
  let blocked: GoalBlock | null = null;
  for (const ev of events) {
    const p = ev.payload && typeof ev.payload === "object" ? (ev.payload as Record<string, unknown>) : {};
    if (ev.kind === "goal_blocked") {
      blocked = parseGoalBlockPayload(p);
    } else if (
      ev.kind === "goal_set" ||
      ev.kind === "goal_done" ||
      ev.kind === "goal_cleared" ||
      (ev.kind === "user_message" && isHumanUserMessagePayload(p))
    ) {
      blocked = null;
    }
  }
  return blocked;
}

function deriveTodosFromEvents(events: SessionEvent[]): TodoEntryState[] {
  let todos: TodoEntryState[] = [];
  for (const ev of events) {
    if (ev.kind === "goal_set") {
      todos = [];
    } else if (ev.kind === "todo_updated" && ev.payload && typeof ev.payload === "object") {
      todos = parseTodoPayload(ev.payload as Record<string, unknown>);
    }
  }
  return todos;
}

function mergeEvents(existing: SessionEvent[], incoming: SessionEvent[]): SessionEvent[] {
  if (incoming.length === 0) return existing;
  const map = new Map<number, SessionEvent>();
  for (const e of existing) map.set(e.seq, e);
  for (const e of incoming) map.set(e.seq, e);
  return Array.from(map.values()).sort((a, b) => a.seq - b.seq);
}

export interface AppStore {
  theme: ThemeMode;
  palette: JapanesePaletteId;
  density: DensityMode;
  fontScale: FontScale;
  chatWide: boolean;
  notificationsEnabled: boolean;
  soundEnabled: boolean;
  soundVolume: number;
  activeForumPostId: string | null;
  pendingForumTarget: { postId: string; replyId?: string } | null;
  forumDraft: { body: string; workspace: string } | null;
  dismissedSuggestions: Record<string, number>;
  forumUnreadCount: number;
  appNotifications: AppNotificationItem[];
  connectionState: ConnectionState;
  initInfo: InitializeResult | null;
  defaultWorkspace: string | null;
  remoteHost: string | null;
  allowDaemonStop: boolean;

  panelOverlay: "left" | "right" | null;
  sidebarOpen: boolean;
  sidebarWidth: number;
  rightDrawerOpen: boolean;
  rightDrawerWidth: number;
  rightDrawerTab: RightDrawerTab;
  terminalDockOpen: boolean;
  terminalDockHeight: number;
  splitSecondary: SplitSecondaryState | null;
  sidebarTaskView: boolean;
  stageNavExpanded: boolean;
  viewMode: ViewMode;
  activeModal: ActiveModal;
  searchRequest: { target: "sidebar" | "all" | "session"; query: string } | null;
  openSearch: (target: "sidebar" | "all" | "session", query?: string) => void;
  newAcpWorkspace: string | null;
  statusModalTab: StatusModalTab;
  detailLevel: DetailLevel;
  detailConfig: TimelineDetailConfig;

  selectedWorkspace: string | null; // null means All workspaces
  sessionWorkspaces: Record<string, string>;
  sidebarFilter: SidebarSessionFilter;
  openTabs: string[];
  // Undefined outside Bots, null on its directory page.
  botRoute?: string | null;
  activeSessionId: string | null;
  openTerminalTabs: StandaloneTerminalTab[];
  activeTerminalTabId: string | null;
  tabOrder: TabKey[];
  pinnedTabs: string[];
  workspaceScopedTabs: boolean;
  tabMru: string[];
  lastGlobalCursor: number;
  pinnedSessions: string[];
  sessionTags: Record<string, string[]>;
  composerHistory: string[];

  sessions: Record<string, LiveSessionState>;
  drafts: Record<string, SessionDraft>;
  submittingSessions: Set<string>;
  setComposerSubmitting: (sessionId: string, submitting: boolean) => void;
  pendingImageAddsBySession: Record<string, number>;
  decisions: Record<string, PendingDecisionItem>;
  openFileTarget: OpenFileTarget | null;
  diffTurnTarget: DiffTurnTarget | null;
  toasts: ToastNotice[];
  pinnedApps: PinnedApp[];
  nativeBrowserSuspendCount: number;
  nativeBrowserState: DesktopBrowserState | null;
  pendingComposerAttaches: PendingComposerAttach[];

  setTheme: (theme: ThemeMode) => void;
  toggleTheme: () => void;
  setPalette: (palette: JapanesePaletteId) => void;
  setDensity: (density: DensityMode) => void;
  setFontScale: (fontScale: FontScale) => void;
  setChatWide: (wide: boolean) => void;
  toggleChatWide: () => void;
  setNotificationsEnabled: (enabled: boolean) => void;
  setSoundEnabled: (enabled: boolean) => void;
  setSoundVolume: (volume: number) => void;
  setActiveForumPostId: (postId: string | null) => void;
  openForumPost: (postId: string, replyId?: string) => void;
  clearPendingForumTarget: () => void;
  setForumUnreadCount: (count: number) => void;
  pushAppNotification: (item: Omit<AppNotificationItem, "id" | "createdAt" | "read">) => void;
  markNotificationRead: (id: string) => void;
  markAllNotificationsRead: () => void;
  clearAppNotifications: () => void;
  setStatusModalTab: (tab: StatusModalTab) => void;
  openStatusTab: (tab: StatusModalTab) => void;
  togglePinnedSession: (sessionId: string) => void;
  setSessionTagsFor: (sessionId: string, tags: string[]) => void;
  pushComposerHistory: (text: string) => void;
  setConnection: (state: ConnectionState, info: InitializeResult | null) => void;
  setGatewayMeta: (meta: {
    defaultWorkspace: string | null;
    remoteHost: string | null;
    allowDaemonStop: boolean;
  }) => void;
  setSidebarOpen: (open: boolean) => void;
  setSidebarWidth: (width: number) => void;
  setRightDrawerOpen: (open: boolean) => void;
  setRightDrawerWidth: (width: number) => void;
  setRightDrawerTab: (tab: RightDrawerTab) => void;
  openRightTab: (tab: RightDrawerTab) => void;
  toggleTerminalDock: () => void;
  setTerminalDockOpen: (open: boolean) => void;
  setTerminalDockHeight: (height: number) => void;
  setSplitSecondary: (next: SplitSecondaryState | null) => void;
  setSidebarTaskView: (enabled: boolean) => void;
  setStageNavExpanded: (expanded: boolean) => void;
  setViewMode: (mode: ViewMode) => void;
  toggleStudioFullscreen: (target: "files" | "git" | "terminal") => void;
  setActiveModal: (modal: ActiveModal) => void;
  openNewAcpModal: (workspace?: string | null) => void;
  cycleDetailLevel: () => void;
  setDetailLevel: (level: DetailLevel) => void;
  setDetailPreset: (preset: Exclude<DetailPresetId, "custom">) => void;
  patchDetailConfig: (patch: Partial<Omit<TimelineDetailConfig, "preset">>) => void;
  setSelectedWorkspace: (ws: string | null) => void;
  setSessionWorkspace: (sessionId: string, workspace?: string | null) => void;
  setSessionWorkspaces: (entries: Array<{ sessionId: string; workspace?: string | null }>) => void;
  setSidebarFilter: (filter: SidebarSessionFilter) => void;

  selectSession: (sessionId: string, opts?: { workspace?: string | null; view?: string; after?: TabKey }) => void;
  duplicateTab: (view: string) => void;
  closeChatView: (view: string) => void;
  closeTab: (sessionId: string) => void;
  pruneDeletedSessions: (validSessionIds: Set<string>) => void;
  removeSessionUiState: (sessionId: string, opts?: { purge?: boolean }) => void;
  replaceSessionWorkspacePath: (oldWorkspace: string, newWorkspace: string) => void;
  openTerminalTab: (tab: StandaloneTerminalTab, after?: TabKey) => void;
  selectTerminalTab: (terminalId: string) => void;
  updateTerminalTabTitle: (terminalId: string, title: string) => void;
  closeTerminalTab: (terminalId: string) => void;
  replaceTerminalTab: (oldId: string, nextTab: StandaloneTerminalTab) => boolean;
  pruneTerminalTabs: (liveIds: Set<string>, eligibleIds?: Set<string>) => void;
  togglePinTab: (key: TabKey) => void;
  setWorkspaceScopedTabs: (scoped: boolean) => void;
  moveTab: (visible: TabKey[], from: TabKey, to: TabKey) => void;
  closeUnpinnedTabs: (keys: TabKey[], keepKey?: TabKey) => { closedTerminalIds: string[] };
  closeIdleSessionTabs: (busyOrWaitingIds: Set<string>, visible: Set<TabKey>) => void;
  switchMruTab: (visibleKeys: TabKey[]) => void;
  setLastGlobalCursor: (cursor: number) => void;

  // Session state mutators
  ensureSession: (sessionId: string) => void;
  setSessionLoadError: (sessionId: string, error: string | null) => void;
  prependHistoryPage: (sessionId: string, events: SessionEvent[], hasMore: boolean) => void;
  applyHistoryWindow: (
    sessionId: string,
    events: SessionEvent[],
    hasBefore: boolean,
    hasAfter: boolean,
  ) => void;
  replaceWithLatestPage: (sessionId: string, events: SessionEvent[], hasMore: boolean) => void;
  setLoadingMore: (sessionId: string, loading: boolean) => void;
  applySessionEvent: (sessionId: string, event: SessionEvent) => void;
  applySessionState: (
    sessionId: string,
    st: {
      busy: boolean;
      turn_id?: string | null;
      model?: string | null;
      effort?: string | null;
      progress?: TurnProgress | null;
      committed_text?: number | null;
      committed_reasoning?: number | null;
    },
  ) => void;
  appendStreamDelta: (sessionId: string, textDelta: string, reasoningDelta: string) => void;
  markToolCallStarted: (sessionId: string) => void;
  setPendingQueue: (sessionId: string, pending: InboxEntry[], paused: boolean) => void;
  setPanels: (sessionId: string, panels: UiPanelInfo[]) => void;
  setSessionBlocked: (sessionId: string, blocked: GoalBlock | null) => void;
  toggleCallExpanded: (sessionId: string, key: string, defaultExpanded?: boolean) => void;
  setHighlightSeq: (sessionId: string, seq: number | null) => void;
  clearUnreadNew: (sessionId: string) => void;
  bumpUnreadNew: (sessionId: string) => void;

  setBtwOpen: (sid: string, open: boolean, mode?: Topic["mode"], source?: string) => void;
  setBtwDraft: (sid: string, draft: string) => void;
  editTopic: (sid: string, patch: Partial<Topic>) => void;
  switchTopic: (sid: string, id?: string, remove?: boolean) => void;
  startBtwRequest: (sid: string, question: string, requestId: string, grill?: boolean) => void;
  appendBtwDelta: (sid: string, text: string) => void;
  resetBtwStream: (sid: string) => void;
  finishBtwRequest: (sid: string, result: Omit<BtwTurn,"question">) => void;
  failBtwRequest: (sid: string, error: string | null) => void;
  failAllRunningBtw: (error: string) => void;
  clearBtw: (sid: string) => void;

  // Drafts
  setQueueEdit: (sessionId: string, edit: SessionDraft["queueEdit"]) => void;
  setDraftText: (sessionId: string, text: string) => void;
  appendToDraft: (sessionId: string, snippet: string, source?: SessionDraft["source"]) => void;
  addDraftImage: (sessionId: string, img: ImageInput & { previewUrl: string }) => void;
  removeDraftImage: (sessionId: string, index: number) => void;
  addDraftFile: (sessionId: string, file: DraftFile) => void;
  updateDraftFile: (sessionId: string, id: string, patch: Partial<DraftFile>) => void;
  removeDraftFile: (sessionId: string, id: string) => void;
  addDraftComment: (sessionId: string, comment: DraftComment) => void;
  removeDraftComment: (sessionId: string, id: string) => void;
  consumeSubmittedDraft: (sessionId: string, snapshot: SubmittedDraftSnapshot) => void;
  clearDraft: (sessionId: string, opts?: { sentFileIds?: Set<string> }) => void;
  beginPendingImageAdd: (sessionId: string) => void;
  endPendingImageAdd: (sessionId: string) => void;

  pinApp: (app: Omit<PinnedApp, "id" | "createdAt">) => void;
  unpinApp: (id: string) => void;

  // Decisions
  upsertDecision: (item: PendingDecisionItem) => void;
  removeDecision: (sessionId: string, decisionId: string) => void;

  // Files & Toasts
  openWorkspaceFile: (target: Omit<OpenFileTarget, "nonce">) => void;
  clearOpenFileTarget: () => void;
  openTurnDiff: (turnId: string, sessionId?: string) => void;
  clearDiffTurnTarget: () => void;
  pushToast: (kind: ToastNotice["kind"], text: string) => void;
  dismissToast: (id: number) => void;

  // Native Browser & Pending Composer Attaches
  suspendNativeBrowser: () => void;
  resumeNativeBrowser: () => void;
  setNativeBrowserState: (state: DesktopBrowserState | null) => void;
  enqueueComposerAttach: (item: Omit<PendingComposerAttach, "id">) => void;
  consumeComposerAttachesFor: (sessionId: string) => PendingComposerAttach[];
}

let nextToastId = 1;
let nextOpenFileNonce = 1;
let nextDiffTurnNonce = 1;
let nextNotificationSeq = 1;
let nextComposerAttachSeq = 1;
const MAX_PENDING_COMPOSER_ATTACHES = 10;

export interface AppStoreOptions {
  /** Where this instance keeps its tabs, pins, tags, composer history and pinned apps. */
  storage: KeyValueStorage;
  uploads: UploadTable;
}

/** A store owned by one connection instance: sessions, drafts and tabs never cross instances. */
export function createAppStore({ storage, uploads }: AppStoreOptions): StoreApi<AppStore> {
  return createStore<AppStore>()((set, get) => {
  // Track only explicit appends during a send. A typed revision may share the same prefix.
  const appended = new Map<string, { base: string; offset: number; source?: SessionDraft["source"] }>();
  function discussion(
    sid: string,
    change: (state: BtwState, topic: Topic) => Partial<BtwState> & { patch?: Partial<Topic> },
  ) {
    set((s) => {
      const live = s.sessions[sid] ?? createEmptyLiveSession(sid);
      const prev = live.btw.current ? live.btw : restoreDiscussion(storage, sid);
      const current = topicOf(prev)!;
      const { patch, ...changes } = change(prev, current);
      const btw = { ...prev, ...changes };
      if (patch) btw.topics = prev.topics.map((t) => (t === current ? { ...t, ...patch } : t));
      if (btw.topics !== prev.topics || btw.current !== prev.current) {
        try {
          storage.setItem(
            `praxis-discussion:${sid}`,
            JSON.stringify({ current: btw.current, topics: btw.topics }),
          );
        } catch {
          btw.error = "本机空间不足，话题改动尚未保存";
        }
      }
      return { sessions: { ...s.sessions, [sid]: { ...live, btw } } };
    });
  }

  const initialOpenTabs = loadSavedTabs(storage);
  const initialOpenTerminalTabs = loadSavedTerminalTabs(storage);
  const initialTabMru = loadSavedTabKeys(storage, TAB_MRU_KEY, MAX_TAB_MRU);
  const initialActive = resolveInitialActiveTabs(
    initialOpenTabs,
    initialOpenTerminalTabs,
    initialTabMru,
  );

  function saveOrder(tabOrder: TabKey[]) {
    saveStringArrayPref(storage, TAB_ORDER_KEY, tabOrder);
    return tabOrder;
  }

  function insertTab(s: AppStore, key: TabKey, after?: TabKey) {
    const order = s.tabOrder.slice();
    const index = after ? order.indexOf(after) : -1;
    order.splice(index < 0 ? order.length : index + 1, 0, key);
    return saveOrder(order);
  }

  function focusAfterRemoval(
    s: AppStore,
    openTabs: string[],
    openTerminalTabs: StandaloneTerminalTab[],
    tabMru: string[],
    keepKey?: TabKey,
  ) {
    const kept = new Set([...openTabs.map(sessionTabKey), ...openTerminalTabs.map(t => terminalTabKey(t.id))]);
    const tabOrder = kept.size === s.tabOrder.length ? s.tabOrder : saveOrder(s.tabOrder.filter(key => kept.has(key)));
    const currentView = activeChatTab(s);
    const lostSession = currentView !== null && !openTabs.includes(currentView);
    const lostTerminal = s.activeTerminalTabId !== null &&
      !openTerminalTabs.some((t) => t.id === s.activeTerminalTabId);
    if (!lostSession && !lostTerminal) return { tabMru, tabOrder };

    // A session can be the background context for a terminal or another view.
    if (!lostTerminal && (s.activeTerminalTabId !== null || s.viewMode !== "chat")) {
      return { tabMru, tabOrder, activeSessionId: resolveInitialActiveTabs(openTabs, openTerminalTabs, tabMru).activeSessionId };
    }
    const next = resolveInitialActiveTabs(openTabs, openTerminalTabs, keepKey ? [keepKey, ...tabMru] : tabMru);
    const key = next.activeTerminalTabId
      ? terminalTabKey(next.activeTerminalTabId)
      : next.activeSessionId ? sessionTabKey(activeChatTab({ ...next, openTabs, tabMru: keepKey ? [keepKey, ...tabMru] : tabMru })!) : null;
    return {
      ...next,
      tabOrder,
      tabMru: key && tabMru[0] !== key ? moveTabMruFront(storage, tabMru, key) : tabMru,
    };
  }

  const closeTabsMatching = (
    shouldClose: (key: TabKey, s: AppStore) => boolean,
    fallbackKeepKey?: TabKey,
  ): { closedTerminalIds: string[] } => {
    const s = get();
    const closedKeys = new Set<string>();
    const closedSessionIds: string[] = [];
    const closedTerminalIds: string[] = [];

    const openTabs = s.openTabs.filter((id) => {
      const key = sessionTabKey(id);
      if (shouldClose(key, s)) {
        closedKeys.add(key);
        closedSessionIds.push(tabSession(id));
        return false;
      }
      return true;
    });

    const openTerminalTabs = s.openTerminalTabs.filter((t) => {
      const key = terminalTabKey(t.id);
      if (shouldClose(key, s)) {
        closedKeys.add(key);
        closedTerminalIds.push(t.id);
        return false;
      }
      return true;
    });

    if (closedKeys.size === 0) {
      return { closedTerminalIds: [] };
    }

    saveTabs(storage, openTabs);
    saveTerminalTabs(storage, openTerminalTabs);
    const tabMru = removeTabKeys(storage, s.tabMru, closedKeys, TAB_MRU_KEY, MAX_TAB_MRU);

    const closedSessionSet = new Set(closedSessionIds);
    for (const view of openTabs) closedSessionSet.delete(tabSession(view));
    const drafts = cleanupSessionDraft(uploads, s.drafts, [...closedSessionSet]);
    const pendingComposerAttaches =
      closedSessionSet.size > 0
        ? s.pendingComposerAttaches.filter(
            (item) => !item.sessionId || !closedSessionSet.has(item.sessionId),
          )
        : s.pendingComposerAttaches;

    set({
      openTabs,
      openTerminalTabs,
      ...focusAfterRemoval(s, openTabs, openTerminalTabs, tabMru, fallbackKeepKey),
      ...(drafts !== s.drafts ? { drafts } : {}),
      ...(pendingComposerAttaches.length !== s.pendingComposerAttaches.length
        ? { pendingComposerAttaches }
        : {}),
    });

    return { closedTerminalIds };
  };

  const buildCloseSessionTabPatch = (s: AppStore, sessionId: string, view?: string): Partial<AppStore> => {
    const matches = (v: string) => view ? v === view : tabSession(v) === sessionId;
    const openTabs = s.openTabs.filter(v => !matches(v));
    saveTabs(storage, openTabs);
    const removeSet = new Set(s.openTabs.filter(matches).map(sessionTabKey));
    if (!view) removeSet.add(sessionTabKey(sessionId));
    const tabMru = removeTabKeys(storage, s.tabMru, removeSet, TAB_MRU_KEY, MAX_TAB_MRU);
    const pinnedTabs = removeTabKeys(storage, s.pinnedTabs, removeSet, PINNED_TABS_KEY);
    if (openTabs.some(v => tabSession(v) === sessionId)) {
      return { openTabs, pinnedTabs, ...focusAfterRemoval(s, openTabs, s.openTerminalTabs, tabMru) };
    }
    const drafts = cleanupSessionDraft(uploads, s.drafts, sessionId);
    const pendingComposerAttaches = s.pendingComposerAttaches.filter(
      (item) => item.sessionId !== sessionId,
    );
    return {
      openTabs,
      pinnedTabs,
      ...focusAfterRemoval(s, openTabs, s.openTerminalTabs, tabMru),
      ...(drafts !== s.drafts ? { drafts } : {}),
      ...(pendingComposerAttaches.length !== s.pendingComposerAttaches.length
        ? { pendingComposerAttaches }
        : {}),
    };
  };

  return {
  theme: PALETTE_MODE_MAP[loadInitialPalette()],
  palette: loadInitialPalette(),
  density: loadInitialDensity(),
  fontScale: loadInitialFontScale(),
  chatWide: loadBoolPref("praxis-chat-wide", false),
  notificationsEnabled: loadBoolPref("praxis-notify", false),
  soundEnabled: loadBoolPref("praxis-sound-enabled", true),
  soundVolume: loadNumberPref("praxis-sound-volume", 0.55, 0.05, 1.0),
  activeForumPostId: null,
  pendingForumTarget: null,
  forumDraft: null,
  dismissedSuggestions: {},
  forumUnreadCount: 0,
  appNotifications: [],
  connectionState: "disconnected",
  initInfo: null,
  defaultWorkspace: null,
  remoteHost: null,
  allowDaemonStop: false,

  panelOverlay: null,
  sidebarOpen: loadBoolPref("praxis-sidebar-open", typeof window === "undefined" || window.innerWidth >= 960),
  sidebarWidth: loadNumberPref("praxis-sidebar-width", 272, 210, 440),
  rightDrawerOpen: loadBoolPref("praxis-right-open", false),
  rightDrawerWidth: loadNumberPref("praxis-right-width", 420, 320, 760),
  rightDrawerTab: "overview",
  terminalDockOpen: loadBoolPref("praxis-terminal-dock-open", false),
  terminalDockHeight: loadNumberPref("praxis-terminal-dock-height", 260, 140, 520),
  splitSecondary: null,
  sidebarTaskView: loadBoolPref("praxis-sidebar-task-view", false),
  stageNavExpanded: loadBoolPref("praxis-stage-nav-expanded", true),
  viewMode: "chat",
  activeModal: null,
  searchRequest: null,
  newAcpWorkspace: null,
  statusModalTab: "daemon",
  detailLevel: 0,
  detailConfig: loadDetailConfig(),

  selectedWorkspace: null,
  sessionWorkspaces: {},
  sidebarFilter: loadInitialSidebarFilter(),
  openTabs: initialOpenTabs,
  activeSessionId: initialActive.activeSessionId,
  openTerminalTabs: initialOpenTerminalTabs,
  activeTerminalTabId: initialActive.activeTerminalTabId,
  tabOrder: sortByTabOrder([
    ...initialOpenTabs.map(sessionTabKey), ...initialOpenTerminalTabs.map(t => terminalTabKey(t.id)),
  ], loadSavedTabKeys(storage, TAB_ORDER_KEY), key => key),
  pinnedTabs: loadSavedTabKeys(storage, PINNED_TABS_KEY),
  workspaceScopedTabs: loadBoolPref(WORKSPACE_SCOPED_TABS_KEY, false),
  tabMru: initialTabMru,
  lastGlobalCursor: 0,
  pinnedSessions: loadStringArray(storage, "praxis-pinned-sessions"),
  sessionTags: loadSessionTags(storage),
  composerHistory: loadStringArray(storage, "praxis-composer-history"),

  sessions: {},
  drafts: {},
  submittingSessions: new Set(),
  setComposerSubmitting: (sessionId, submitting) =>
    set((s) => {
      const submittingSessions = new Set(s.submittingSessions);
      if (submitting) submittingSessions.add(sessionId);
      else {
        submittingSessions.delete(sessionId);
        appended.delete(sessionId);
      }
      return { submittingSessions };
    }),
  pendingImageAddsBySession: {},
  decisions: {},
  openFileTarget: null,
  diffTurnTarget: null,
  toasts: [],
  pinnedApps: loadPinnedApps(storage),
  nativeBrowserSuspendCount: 0,
  nativeBrowserState: null,
  pendingComposerAttaches: [],

  setTheme: (theme) => {
    const pair = JAPANESE_PALETTES.find(p => p.id === get().palette)?.pair;
    const nextPalette: JapanesePaletteId =
      theme === "light"
        ? PALETTE_MODE_MAP[get().palette] === "light"
          ? get().palette
          : pair ?? "kinari"
        : PALETTE_MODE_MAP[get().palette] === "dark"
          ? get().palette
          : pair ?? "sumi";
    get().setPalette(nextPalette);
  },
  toggleTheme: () => {
    const next: ThemeMode = get().theme === "dark" ? "light" : "dark";
    get().setTheme(next);
  },
  setPalette: (palette) => {
    const theme = PALETTE_MODE_MAP[palette];
    if (typeof document !== "undefined") {
      document.documentElement.dataset.theme = theme;
      document.documentElement.dataset.palette = palette;
      const metaTheme = document.querySelector('meta[name="theme-color"]');
      if (metaTheme) {
        metaTheme.setAttribute("content", PALETTE_THEME_COLOR[palette]);
      }
    }
    try {
      localStorage.setItem("praxis-theme", theme);
      localStorage.setItem("praxis-palette", palette);
    } catch {
      // ignore
    }
    set({ palette, theme });
  },
  setDensity: (density) => {
    if (typeof document !== "undefined") {
      document.documentElement.dataset.density = density;
    }
    try {
      localStorage.setItem("praxis-density", density);
    } catch {
      // ignore
    }
    set({ density });
  },
  setFontScale: (fontScale) => {
    if (typeof document !== "undefined") {
      document.documentElement.dataset.fontScale = fontScale;
    }
    try {
      localStorage.setItem("praxis-font-scale", fontScale);
    } catch {
      // ignore
    }
    set({ fontScale });
  },
  setChatWide: (chatWide) => {
    try {
      localStorage.setItem("praxis-chat-wide", chatWide ? "1" : "0");
    } catch {
      // ignore
    }
    set({ chatWide });
  },
  toggleChatWide: () => {
    get().setChatWide(!get().chatWide);
  },
  setNotificationsEnabled: (notificationsEnabled) => {
    try {
      localStorage.setItem("praxis-notify", notificationsEnabled ? "1" : "0");
    } catch {
      // ignore
    }
    set({ notificationsEnabled });
  },
  setSoundEnabled: (soundEnabled) => {
    try {
      localStorage.setItem("praxis-sound-enabled", soundEnabled ? "1" : "0");
    } catch {
      // ignore
    }
    set({ soundEnabled });
  },
  setSoundVolume: (volume) => {
    const clamped = Number.isNaN(volume) ? 0.55 : Math.max(0.05, Math.min(1.0, volume));
    try {
      localStorage.setItem("praxis-sound-volume", String(clamped));
    } catch {
      // ignore
    }
    set({ soundVolume: clamped });
  },
  setActiveForumPostId: (activeForumPostId) => set({ activeForumPostId }),
  openForumPost: (postId, replyId) =>
    set({
      pendingForumTarget: { postId, replyId },
      activeForumPostId: postId,
      viewMode: "forum",
      panelOverlay: null,
      activeTerminalTabId: null,
    }),
  clearPendingForumTarget: () => set({ pendingForumTarget: null }),
  setForumUnreadCount: (count) => set({ forumUnreadCount: Math.max(0, Math.floor(count)) }),
  pushAppNotification: (item) =>
    set((s) => {
      const next: AppNotificationItem = {
        ...item,
        id: `notif-${Date.now()}-${nextNotificationSeq++}`,
        createdAt: Date.now(),
        read: false,
      };
      return { appNotifications: [next, ...s.appNotifications].slice(0, 50) };
    }),
  markNotificationRead: (id) =>
    set((s) => {
      let changed = false;
      const next = s.appNotifications.map((n) => {
        if (n.id === id && !n.read) {
          changed = true;
          return { ...n, read: true };
        }
        return n;
      });
      return changed ? { appNotifications: next } : s;
    }),
  markAllNotificationsRead: () =>
    set((s) => {
      if (!s.appNotifications.some((n) => !n.read)) return s;
      return {
        appNotifications: s.appNotifications.map((n) => (n.read ? n : { ...n, read: true })),
      };
    }),
  clearAppNotifications: () => set({ appNotifications: [] }),
  setStatusModalTab: (statusModalTab) => set({ statusModalTab }),
  openStatusTab: (statusModalTab) => set({ statusModalTab, activeModal: "status" }),
  togglePinnedSession: (sessionId) =>
    set((s) => {
      const next = s.pinnedSessions.includes(sessionId)
        ? s.pinnedSessions.filter((id) => id !== sessionId)
        : [sessionId, ...s.pinnedSessions];
      try {
        storage.setItem("praxis-pinned-sessions", JSON.stringify(next));
      } catch {
        // ignore
      }
      return { pinnedSessions: next };
    }),
  setSessionTagsFor: (sessionId, tags) =>
    set((s) => {
      const clean = Array.from(new Set(tags.map((t) => t.trim()).filter(Boolean)));
      const next = { ...s.sessionTags };
      if (clean.length === 0) delete next[sessionId];
      else next[sessionId] = clean;
      try {
        storage.setItem("praxis-session-tags", JSON.stringify(next));
      } catch {
        // ignore
      }
      return { sessionTags: next };
    }),
  pushComposerHistory: (text) =>
    set((s) => {
      const trimmed = text.trim();
      if (!trimmed) return s;
      const filtered = s.composerHistory.filter((h) => h !== trimmed);
      const next = [...filtered, trimmed].slice(-80);
      try {
        storage.setItem("praxis-composer-history", JSON.stringify(next));
      } catch {
        // ignore
      }
      return { composerHistory: next };
    }),
  setConnection: (connectionState, initInfo) => set({ connectionState, initInfo }),
  setGatewayMeta: (meta) => set(meta),
  setSidebarOpen: (sidebarOpen) => {
    if (typeof window !== "undefined" && window.innerWidth < 768) {
      set({ panelOverlay: sidebarOpen ? "left" : null });
      return;
    }
    try {
      localStorage.setItem("praxis-sidebar-open", sidebarOpen ? "1" : "0");
    } catch {
      // ignore
    }
    set({ sidebarOpen });
  },
  setSidebarWidth: (sidebarWidth) => {
    try {
      localStorage.setItem("praxis-sidebar-width", String(sidebarWidth));
    } catch {
      // ignore
    }
    set({ sidebarWidth });
  },
  setRightDrawerOpen: (rightDrawerOpen) => {
    if (!docksRightPanel(get(), typeof window === "undefined" ? 1024 : window.innerWidth)) {
      set({ panelOverlay: rightDrawerOpen ? "right" : null });
      return;
    }
    try {
      localStorage.setItem("praxis-right-open", rightDrawerOpen ? "1" : "0");
    } catch {
      // ignore
    }
    set({ rightDrawerOpen });
  },
  setRightDrawerWidth: (rightDrawerWidth) => {
    try {
      localStorage.setItem("praxis-right-width", String(rightDrawerWidth));
    } catch {
      // ignore
    }
    set({ rightDrawerWidth });
  },
  setRightDrawerTab: (rightDrawerTab) => set({ rightDrawerTab }),
  openRightTab: (rightDrawerTab) => {
    set({ rightDrawerTab });
    get().setRightDrawerOpen(true);
  },
  setTerminalDockOpen: (terminalDockOpen) => {
    try {
      localStorage.setItem("praxis-terminal-dock-open", terminalDockOpen ? "1" : "0");
    } catch {
      // ignore
    }
    set({ terminalDockOpen });
  },
  toggleTerminalDock: () => {
    const next = !get().terminalDockOpen;
    get().setTerminalDockOpen(next);
  },
  setTerminalDockHeight: (height) => {
    const clamped = Math.max(140, Math.min(520, Math.round(height)));
    try {
      localStorage.setItem("praxis-terminal-dock-height", String(clamped));
    } catch {
      // ignore
    }
    set({ terminalDockHeight: clamped });
  },
  setSplitSecondary: (splitSecondary) => set({ splitSecondary }),
  setSidebarTaskView: (sidebarTaskView) => {
    try {
      localStorage.setItem("praxis-sidebar-task-view", sidebarTaskView ? "1" : "0");
    } catch { /* The current window can still switch views. */ }
    set({ sidebarTaskView });
  },
  setStageNavExpanded: (stageNavExpanded) => {
    try {
      localStorage.setItem("praxis-stage-nav-expanded", stageNavExpanded ? "1" : "0");
    } catch {
      // ignore
    }
    set({ stageNavExpanded });
  },
  setViewMode: (viewMode) =>
    set((s) => ({
      viewMode,
      panelOverlay: null,
      activeTerminalTabId: null,
      ...(viewMode === "chat" && s.activeSessionId && s.tabMru[0] !== sessionTabKey(activeChatTab(s)!)
        ? { tabMru: moveTabMruFront(storage, s.tabMru, sessionTabKey(activeChatTab(s)!)) }
        : {}),
    })),
  toggleStudioFullscreen: (target) =>
    get().setViewMode(get().viewMode === target ? "chat" : target),
  openSearch: (target, query = "") => {
    if (target === "sidebar") get().setSidebarOpen(true);
    set({ activeModal: target === "sidebar" ? null : "search", searchRequest: { target, query } });
  },
  setActiveModal: (activeModal) =>
    set((s) => ({
      activeModal,
      searchRequest: null,
      newAcpWorkspace: activeModal === "new-acp" ? s.newAcpWorkspace : null,
    })),
  openNewAcpModal: (workspace = null) =>
    set({ activeModal: "new-acp", newAcpWorkspace: workspace }),
  cycleDetailLevel: () =>
    set((s) => {
      const idx = DETAIL_PRESET_ORDER.indexOf(
        s.detailConfig.preset === "custom" ? "compact" : s.detailConfig.preset,
      );
      const nextPreset = DETAIL_PRESET_ORDER[(idx + 1) % DETAIL_PRESET_ORDER.length];
      const nextCfg = { ...DETAIL_PRESETS[nextPreset] };
      saveDetailConfig(nextCfg);
      const sessions = { ...s.sessions };
      if (s.activeSessionId && sessions[s.activeSessionId]) {
        sessions[s.activeSessionId] = {
          ...sessions[s.activeSessionId],
          expandedCalls: {},
        };
      }
      return {
        detailLevel: ((s.detailLevel + 1) % 4) as DetailLevel,
        detailConfig: nextCfg,
        sessions,
      };
    }),
  setDetailLevel: (detailLevel) => set({ detailLevel }),
  setDetailPreset: (preset) =>
    set((s) => {
      const nextCfg = { ...DETAIL_PRESETS[preset] };
      saveDetailConfig(nextCfg);
      const sessions = { ...s.sessions };
      if (s.activeSessionId && sessions[s.activeSessionId]) {
        sessions[s.activeSessionId] = {
          ...sessions[s.activeSessionId],
          expandedCalls: {},
        };
      }
      return { detailConfig: nextCfg, sessions };
    }),
  patchDetailConfig: (patch) =>
    set((s) => {
      const merged: TimelineDetailConfig = { ...s.detailConfig, ...patch, preset: "custom" };
      for (const preset of DETAIL_PRESET_ORDER) {
        const ref = DETAIL_PRESETS[preset];
        if (
          merged.showThinking === ref.showThinking &&
          merged.expandThinking === ref.expandThinking &&
          merged.showTools === ref.showTools &&
          merged.groupSuccessTools === ref.groupSuccessTools &&
          merged.expandToolDetails === ref.expandToolDetails &&
          merged.showNotices === ref.showNotices &&
          merged.showInlineDiff === ref.showInlineDiff
        ) {
          merged.preset = preset;
          break;
        }
      }
      saveDetailConfig(merged);
      return { detailConfig: merged };
    }),
  setSelectedWorkspace: (selectedWorkspace) => set({ selectedWorkspace }),
  setSessionWorkspace: (sessionId, workspace) =>
    set((s) => {
      const ws = typeof workspace === "string" ? workspace.trim() : "";
      if (!sessionId || !ws || s.sessionWorkspaces[sessionId] === ws) return s;
      return {
        sessionWorkspaces: {
          ...s.sessionWorkspaces,
          [sessionId]: ws,
        },
      };
    }),
  setSessionWorkspaces: (entries) =>
    set((s) => {
      let next: Record<string, string> | null = null;
      for (const entry of entries) {
        const ws = typeof entry.workspace === "string" ? entry.workspace.trim() : "";
        if (!entry.sessionId || !ws) continue;
        const cur = (next ?? s.sessionWorkspaces)[entry.sessionId];
        if (cur === ws) continue;
        if (!next) next = { ...s.sessionWorkspaces };
        next[entry.sessionId] = ws;
      }
      return next ? { sessionWorkspaces: next } : s;
    }),
  setSidebarFilter: (sidebarFilter) => {
    try {
      localStorage.setItem("praxis-sidebar-filter", sidebarFilter);
    } catch {
      // ignore
    }
    set({ sidebarFilter });
  },

  selectSession: (sessionId, opts) =>
    set((s) => {
      const view = opts?.view ?? activeChatTab({ ...s, activeSessionId: sessionId })!;
      const openTabs = s.openTabs.includes(view) ? s.openTabs : [...s.openTabs, view];
      saveTabs(storage, openTabs);
      const tabMru = moveTabMruFront(storage, s.tabMru, sessionTabKey(view));
      const sessions = s.sessions[sessionId]
        ? s.sessions
        : { ...s.sessions, [sessionId]: createEmptyLiveSession(sessionId) };
      const ws = typeof opts?.workspace === "string" ? opts.workspace.trim() : "";
      const sessionWorkspaces =
        ws && s.sessionWorkspaces[sessionId] !== ws
          ? { ...s.sessionWorkspaces, [sessionId]: ws }
          : s.sessionWorkspaces;
      return {
        openTabs,
        tabOrder: openTabs === s.openTabs ? s.tabOrder : insertTab(s, sessionTabKey(view), opts?.after),
        tabMru,
        activeSessionId: sessionId,
        activeTerminalTabId: null,
        viewMode: "chat",
        panelOverlay: null,
        sessions,
        ...(sessionWorkspaces !== s.sessionWorkspaces ? { sessionWorkspaces } : {}),
      };
    }),

  duplicateTab: (view) => {
    const sessionId = tabSession(view);
    get().selectSession(sessionId, { view: `${sessionId}#${newClientMsgId()}`, after: sessionTabKey(view) });
  },
  closeChatView: view => set(s => buildCloseSessionTabPatch(s, tabSession(view), view)),
  closeTab: (sessionId) => set((s) => buildCloseSessionTabPatch(s, sessionId)),

  pruneDeletedSessions: (validSessionIds) =>
    set((s) => {
      const openTabs = s.openTabs.filter((id) => validSessionIds.has(tabSession(id)));
      const openTabsChanged = openTabs.length !== s.openTabs.length;
      if (openTabsChanged) {
        saveTabs(storage, openTabs);
      }

      const pinnedTabs = s.pinnedTabs.filter((k) => {
        const parsed = parseTabKey(k);
        return !parsed || parsed.kind !== "session" || validSessionIds.has(tabSession(parsed.id));
      });
      const pinnedTabsChanged = pinnedTabs.length !== s.pinnedTabs.length;
      if (pinnedTabsChanged) {
        saveStringArrayPref(storage, PINNED_TABS_KEY, pinnedTabs);
      }

      const tabMru = s.tabMru.filter((k) => {
        const parsed = parseTabKey(k);
        return !parsed || parsed.kind !== "session" || validSessionIds.has(tabSession(parsed.id));
      });
      const tabMruChanged = tabMru.length !== s.tabMru.length;
      if (tabMruChanged) {
        saveStringArrayPref(storage, TAB_MRU_KEY, tabMru, MAX_TAB_MRU);
      }

      const splitInvalid =
        s.splitSecondary?.kind === "session" &&
        (!s.splitSecondary.targetId || !validSessionIds.has(s.splitSecondary.targetId));

      const activeInvalid =
        s.activeSessionId !== null && !validSessionIds.has(s.activeSessionId);

      let nextSessions: Record<string, LiveSessionState> | null = null;
      for (const sid of Object.keys(s.sessions)) {
        if (!validSessionIds.has(sid)) {
          if (!nextSessions) nextSessions = { ...s.sessions };
          delete nextSessions[sid];
        }
      }

      let nextWorkspaces: Record<string, string> | null = null;
      for (const sid of Object.keys(s.sessionWorkspaces)) {
        if (!validSessionIds.has(sid)) {
          if (!nextWorkspaces) nextWorkspaces = { ...s.sessionWorkspaces };
          delete nextWorkspaces[sid];
        }
      }

      const nextAttaches = s.pendingComposerAttaches.filter(
        (item) => !item.sessionId || validSessionIds.has(item.sessionId),
      );
      const attachesChanged = nextAttaches.length !== s.pendingComposerAttaches.length;

      const removedOpenSessionIds = openTabsChanged
        ? s.openTabs.map(tabSession).filter((id) => !validSessionIds.has(id))
        : [];
      const nextDrafts =
        removedOpenSessionIds.length > 0
          ? cleanupSessionDraft(uploads, s.drafts, removedOpenSessionIds)
          : s.drafts;

      if (
        !openTabsChanged &&
        !pinnedTabsChanged &&
        !tabMruChanged &&
        !splitInvalid &&
        !activeInvalid &&
        !nextSessions &&
        !nextWorkspaces &&
        !attachesChanged &&
        nextDrafts === s.drafts
      ) {
        return s;
      }

      return {
        ...(openTabsChanged ? { openTabs } : {}),
        ...(pinnedTabsChanged ? { pinnedTabs } : {}),
        ...focusAfterRemoval(s, openTabs, s.openTerminalTabs, tabMru),
        ...(splitInvalid ? { splitSecondary: null } : {}),
        ...(nextSessions ? { sessions: nextSessions } : {}),
        ...(nextWorkspaces ? { sessionWorkspaces: nextWorkspaces } : {}),
        ...(attachesChanged ? { pendingComposerAttaches: nextAttaches } : {}),
        ...(nextDrafts !== s.drafts ? { drafts: nextDrafts } : {}),
      };
    }),

  removeSessionUiState: (sessionId, opts) =>
    set((s) => {
      const patch: Partial<AppStore> = buildCloseSessionTabPatch(s, sessionId);
      if (s.splitSecondary?.kind === "session" && s.splitSecondary.targetId === sessionId) {
        patch.splitSecondary = null;
      }
      if (opts?.purge === true) {
        if (sessionId in s.sessions) {
          const sessions = { ...s.sessions };
          delete sessions[sessionId];
          patch.sessions = sessions;
        }
        if (sessionId in s.sessionWorkspaces) {
          const sessionWorkspaces = { ...s.sessionWorkspaces };
          delete sessionWorkspaces[sessionId];
          patch.sessionWorkspaces = sessionWorkspaces;
        }
        if (s.pinnedSessions.includes(sessionId)) {
          const pinnedSessions = s.pinnedSessions.filter((id) => id !== sessionId);
          try {
            storage.setItem("praxis-pinned-sessions", JSON.stringify(pinnedSessions));
          } catch {
            // ignore
          }
          patch.pinnedSessions = pinnedSessions;
        }
        if (sessionId in s.sessionTags) {
          const sessionTags = { ...s.sessionTags };
          delete sessionTags[sessionId];
          try {
            storage.setItem("praxis-session-tags", JSON.stringify(sessionTags));
          } catch {
            // ignore
          }
          patch.sessionTags = sessionTags;
        }
        let nextDecisions: Record<string, PendingDecisionItem> | null = null;
        for (const [did, item] of Object.entries(s.decisions)) {
          if (item.session_id === sessionId) {
            if (!nextDecisions) nextDecisions = { ...s.decisions };
            delete nextDecisions[did];
          }
        }
        if (nextDecisions) {
          patch.decisions = nextDecisions;
        }
      }
      return patch;
    }),

  replaceSessionWorkspacePath: (oldWorkspace, newWorkspace) =>
    set((s) => {
      if (!oldWorkspace || !newWorkspace || oldWorkspace === newWorkspace) return s;
      let nextWorkspaces: Record<string, string> | null = null;
      for (const [sid, ws] of Object.entries(s.sessionWorkspaces)) {
        if (ws === oldWorkspace) {
          if (!nextWorkspaces) nextWorkspaces = { ...s.sessionWorkspaces };
          nextWorkspaces[sid] = newWorkspace;
        }
      }
      const selectedChanged = s.selectedWorkspace === oldWorkspace;
      if (!nextWorkspaces && !selectedChanged) return s;
      return {
        ...(nextWorkspaces ? { sessionWorkspaces: nextWorkspaces } : {}),
        ...(selectedChanged ? { selectedWorkspace: newWorkspace } : {}),
      };
    }),

  openTerminalTab: (tab, after) =>
    set((s) => {
      const exists = s.openTerminalTabs.some((t) => t.id === tab.id);
      const openTerminalTabs = exists
        ? s.openTerminalTabs.map((t) => (t.id === tab.id ? { ...t, ...tab } : t))
        : [...s.openTerminalTabs, tab];
      saveTerminalTabs(storage, openTerminalTabs);
      const tabMru = moveTabMruFront(storage, s.tabMru, terminalTabKey(tab.id));
      return {
        openTerminalTabs,
        tabMru,
        tabOrder: exists ? s.tabOrder : insertTab(s, terminalTabKey(tab.id), after),
        activeTerminalTabId: tab.id,
        panelOverlay: null,
      };
    }),

  selectTerminalTab: (terminalId) =>
    set((s) => ({
      activeTerminalTabId: terminalId,
      panelOverlay: null,
      tabMru: moveTabMruFront(storage, s.tabMru, terminalTabKey(terminalId)),
    })),

  updateTerminalTabTitle: (terminalId, title) =>
    set((s) => {
      let changed = false;
      const openTerminalTabs = s.openTerminalTabs.map((t) => {
        if (t.id === terminalId && t.title !== title) {
          changed = true;
          return { ...t, title };
        }
        return t;
      });
      if (!changed) return s;
      saveTerminalTabs(storage, openTerminalTabs);
      return { openTerminalTabs };
    }),

  closeTerminalTab: (terminalId) =>
    set((s) => {
      const openTerminalTabs = s.openTerminalTabs.filter((t) => t.id !== terminalId);
      saveTerminalTabs(storage, openTerminalTabs);
      const removeSet = new Set([terminalTabKey(terminalId)]);
      const tabMru = removeTabKeys(storage, s.tabMru, removeSet, TAB_MRU_KEY, MAX_TAB_MRU);
      const pinnedTabs = removeTabKeys(storage, s.pinnedTabs, removeSet, PINNED_TABS_KEY);
      return {
        openTerminalTabs,
        pinnedTabs,
        ...focusAfterRemoval(s, s.openTabs, openTerminalTabs, tabMru),
      };
    }),

  replaceTerminalTab: (oldId, nextTab) => {
    let replaced = false;
    set((s) => {
      if (!s.openTerminalTabs.some((t) => t.id === oldId)) {
        return s;
      }
      replaced = true;
      const withoutDup = s.openTerminalTabs.filter((t) => t.id !== nextTab.id || t.id === oldId);
      const openTerminalTabs = withoutDup.map((t) => (t.id === oldId ? nextTab : t));
      saveTerminalTabs(storage, openTerminalTabs);
      const oldKey = terminalTabKey(oldId);
      const newKey = terminalTabKey(nextTab.id);
      const tabMru = replaceTabKey(storage, s.tabMru, oldKey, newKey, TAB_MRU_KEY, MAX_TAB_MRU);
      const pinnedTabs = replaceTabKey(storage, s.pinnedTabs, oldKey, newKey, PINNED_TABS_KEY);
      return {
        openTerminalTabs,
        tabMru,
        pinnedTabs,
        tabOrder: saveOrder([...new Set(s.tabOrder.map(key => key === oldKey ? newKey : key))]),
        activeTerminalTabId: s.activeTerminalTabId === oldId ? nextTab.id : s.activeTerminalTabId,
      };
    });
    return replaced;
  },

  pruneTerminalTabs: (liveIds, eligibleIds) =>
    set((s) => {
      const removedKeys = new Set<string>();
      const openTerminalTabs = s.openTerminalTabs.filter((t) => {
        const keep = liveIds.has(t.id) || (eligibleIds !== undefined && !eligibleIds.has(t.id));
        if (!keep) removedKeys.add(terminalTabKey(t.id));
        return keep;
      });
      if (openTerminalTabs.length === s.openTerminalTabs.length) return s;
      saveTerminalTabs(storage, openTerminalTabs);
      const tabMru = removeTabKeys(storage, s.tabMru, removedKeys, TAB_MRU_KEY, MAX_TAB_MRU);
      const pinnedTabs = removeTabKeys(storage, s.pinnedTabs, removedKeys, PINNED_TABS_KEY);
      return {
        openTerminalTabs,
        pinnedTabs,
        ...focusAfterRemoval(s, s.openTabs, openTerminalTabs, tabMru),
      };
    }),

  togglePinTab: (key) =>
    set((s) => {
      const pinnedTabs = s.pinnedTabs.includes(key)
        ? s.pinnedTabs.filter((k) => k !== key)
        : [...s.pinnedTabs, key];
      saveStringArrayPref(storage, PINNED_TABS_KEY, pinnedTabs);
      return { pinnedTabs };
    }),

  setWorkspaceScopedTabs: (workspaceScopedTabs) => {
    try {
      localStorage.setItem(WORKSPACE_SCOPED_TABS_KEY, workspaceScopedTabs ? "1" : "0");
    } catch {
      // ignore
    }
    set({ workspaceScopedTabs });
  },

  moveTab: (visible, from, to) => set(s => {
    const pins = new Set(s.pinnedTabs);
    const group = visible.filter(key => pins.has(key) === pins.has(from));
    const order = moveInGroup(s.tabOrder, group, from, to);
    return order === s.tabOrder ? s : { tabOrder: saveOrder(order) };
  }),

  closeUnpinnedTabs: (keys, keepKey) => {
    const targets = new Set(keys);
    const pins = new Set(get().pinnedTabs);
    return closeTabsMatching(key => targets.has(key) && key !== keepKey && !pins.has(key), keepKey);
  },

  closeIdleSessionTabs: (busyOrWaitingIds, visible) => {
    const pinnedSet = new Set(get().pinnedTabs);
    closeTabsMatching((key, s) => {
      const parsed = parseTabKey(key);
      if (!parsed || parsed.kind !== "session") return false;
      if (pinnedSet.has(key)) return false;
      if (busyOrWaitingIds.has(tabSession(parsed.id))) return false;
      if (!visible.has(key)) return false;
      if (parsed.id === activeChatTab(s)) return false;
      return true;
    });
  },

  switchMruTab: (visibleKeys) => {
    const s = get();
    if (visibleKeys.length <= 1) return;
    const openSet = new Set<string>(visibleKeys);
    const ordered: TabKey[] = [];
    const seen = new Set<string>();
    for (const key of s.tabMru) {
      if (openSet.has(key) && !seen.has(key) && isTabKeyString(key)) {
        seen.add(key);
        ordered.push(key);
      }
    }
    for (const key of visibleKeys) {
      if (!seen.has(key)) {
        seen.add(key);
        ordered.push(key);
      }
    }
    if (ordered.length <= 1) return;
    const activeKey: TabKey | null = s.activeTerminalTabId
      ? terminalTabKey(s.activeTerminalTabId)
      : s.activeSessionId
        ? sessionTabKey(activeChatTab(s)!)
        : null;
    const curIdx = activeKey ? ordered.indexOf(activeKey) : -1;
    const targetIdx = (curIdx + 1) % ordered.length;
    const parsed = parseTabKey(ordered[targetIdx]);
    if (!parsed) return;
    if (parsed.kind === "session") {
      get().selectSession(tabSession(parsed.id), { view: parsed.id });
    } else {
      get().selectTerminalTab(parsed.id);
    }
  },

  setLastGlobalCursor: (cursor) =>
    set((s) => (cursor > s.lastGlobalCursor ? { lastGlobalCursor: cursor } : s)),

  ensureSession: (sessionId) =>
    set((s) =>
      s.sessions[sessionId]
        ? s
        : { sessions: { ...s.sessions, [sessionId]: createEmptyLiveSession(sessionId) } },
    ),

  setSessionLoadError: (sessionId, loadError) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      return {
        sessions: {
          ...s.sessions,
          [sessionId]: {
            ...cur,
            loaded: true,
            loadingMore: false,
            busy: false,
            loadError,
          },
        },
      };
    }),

  prependHistoryPage: (sessionId, events, hasMore) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      const merged = mergeEvents(cur.events, events);
      const maxSeq = merged.length > 0 ? merged[merged.length - 1].seq : cur.lastSeq;
      return {
        sessions: {
          ...s.sessions,
          [sessionId]: {
            ...cur,
            loaded: true,
            loadError: null,
            loadingMore: false,
            hasMore,
            events: merged,
            todos: deriveTodosFromEvents(merged),
            blocked: deriveBlockedFromEvents(merged),
            lastSeq: Math.max(cur.lastSeq, maxSeq),
          },
        },
      };
    }),

  applyHistoryWindow: (sessionId, events, hasBefore, hasAfter) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      if (events.length === 0) return s;
      const winMin = events[0].seq;
      const winMax = events[events.length - 1].seq;
      const curMin = cur.events.length > 0 ? cur.events[0].seq : null;
      const curMax = cur.events.length > 0 ? cur.events[cur.events.length - 1].seq : null;
      const overlaps =
        curMin !== null &&
        curMax !== null &&
        winMax >= curMin - 1 &&
        winMin <= curMax + 1;
      if (overlaps && !cur.detachedWindow) {
        const merged = mergeEvents(cur.events, events);
        return {
          sessions: {
            ...s.sessions,
            [sessionId]: {
              ...cur,
              loaded: true,
              loadingMore: false,
              events: merged,
              hasMore: winMin <= curMin ? hasBefore : cur.hasMore,
              lastSeq: Math.max(cur.lastSeq, merged[merged.length - 1].seq),
            },
          },
        };
      }
      // Disjoint window: replace view so we never leave an unreachable gap in the middle.
      return {
        sessions: {
          ...s.sessions,
          [sessionId]: {
            ...cur,
            loaded: true,
            loadingMore: false,
            events: events.slice().sort((a, b) => a.seq - b.seq),
            hasMore: hasBefore,
            detachedWindow: hasAfter,
          },
        },
      };
    }),

  replaceWithLatestPage: (sessionId, events, hasMore) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      const sorted = events.slice().sort((a, b) => a.seq - b.seq);
      const maxSeq = sorted.length > 0 ? sorted[sorted.length - 1].seq : cur.lastSeq;
      return {
        sessions: {
          ...s.sessions,
          [sessionId]: {
            ...cur,
            loaded: true,
            loadError: null,
            loadingMore: false,
            hasMore,
            detachedWindow: false,
            events: sorted,
            todos: deriveTodosFromEvents(sorted),
            blocked: deriveBlockedFromEvents(sorted),
            lastSeq: Math.max(cur.lastSeq, maxSeq),
          },
        },
      };
    }),

  setLoadingMore: (sessionId, loadingMore) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      return { sessions: { ...s.sessions, [sessionId]: { ...cur, loadingMore } } };
    }),

  applySessionEvent: (sessionId, event) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      // Do not splice live tail events into a detached historical jump window (which would create a gap).
      const events = cur.detachedWindow ? cur.events : mergeEvents(cur.events, [event]);
      let turnText = cur.turnText;
      let turnReasoning = cur.turnReasoning;
      let committedTextBytes = cur.committedTextBytes;
      let committedReasoningBytes = cur.committedReasoningBytes;
      let streamText = cur.streamText;
      let streamReasoning = cur.streamReasoning;
      let streamToolStarted = cur.streamToolStarted;
      const unreadNewWhileScrolled =
        cur.detachedWindow && event.seq > cur.lastSeq
          ? cur.unreadNewWhileScrolled + 1
          : cur.unreadNewWhileScrolled;
      let busy = cur.busy;
      let turnId = cur.turnId;
      let progress = cur.progress;
      let panels = cur.panels;
      let todos = cur.todos;
      let blocked = cur.blocked;
      const decisions = { ...s.decisions };

      const payload = (event.payload ?? {}) as Record<string, unknown>;

      const at = Date.parse(event.at ?? "") || Date.now();
      const currentTurn = !turnId || event.turn_id === turnId;
      if (event.kind === "turn_started") {
        busy = true;
        turnId = event.turn_id;
        const started = typeof payload.started_at === "number" ? payload.started_at : at;
        progress = { turn_id: turnId, phase: "waiting", started_at: started, phase_started_at: started,
          calls: 0, text: "", reasoning: "" };
        turnText = "";
        turnReasoning = "";
        committedTextBytes = 0;
        committedReasoningBytes = 0;
        streamText = "";
        streamReasoning = "";
        streamToolStarted = false;
      } else if (currentTurn && (
        event.kind === "turn_finished" ||
        event.kind === "turn_failed" ||
        event.kind === "turn_cancelled"
      )) {
        busy = false;
        turnId = null;
        progress = null;
        turnText = "";
        turnReasoning = "";
        committedTextBytes = 0;
        committedReasoningBytes = 0;
        streamText = "";
        streamReasoning = "";
        streamToolStarted = false;
      } else if (currentTurn && event.kind === "model_output") {
        if (progress) progress = changePhase(progress, "waiting", at);
        // Advance cumulative committed byte offsets matching Daemon TurnStream semantics.
        const effectiveTurnId = event.turn_id || turnId;
        const computed = computeCommittedBytesForTurn(
          cur.detachedWindow ? [...events, event] : events,
          effectiveTurnId,
        );
        committedTextBytes = Math.max(
          committedTextBytes,
          utf8ByteLength(turnText),
          computed.textBytes,
        );
        committedReasoningBytes = Math.max(
          committedReasoningBytes,
          utf8ByteLength(turnReasoning),
          computed.reasoningBytes,
        );
        streamText = "";
        streamReasoning = "";
        streamToolStarted = false;
      } else if (currentTurn && progress && event.kind === "execution_started") {
        streamToolStarted = false;
        progress = {
          ...changePhase(progress, "executing", at), calls: progress.calls + 1, progress: undefined,
          tool: String(payload.tool ?? payload.language ?? ""),
          command: String(payload.command ?? payload.path ?? payload.file ?? ""),
          execution_id: payload.execution_id as string | undefined,
        };
      } else if (currentTurn && progress && event.kind === "execution_finished" && progress.execution_id === payload.execution_id) {
        progress = { ...changePhase(progress, "waiting", at), tool: null, command: null, execution_id: null, progress: null };
      } else if (currentTurn && progress && event.kind === "progress_updated" &&
          (!payload.execution_id || payload.execution_id === progress.execution_id)) {
        progress = { ...progress, progress: event.payload as TurnProgress["progress"] };
      } else if (currentTurn && event.kind === "model_retry") {
        if (progress) progress = { ...changePhase(progress, "retrying", at),
          retry: event.payload as TurnProgress["retry"], progress: null };
        if (payload.rollback === true) {
          streamToolStarted = false;
          const tb = typeof payload.text_bytes === "number" ? payload.text_bytes : 0;
          const rb = typeof payload.reasoning_bytes === "number" ? payload.reasoning_bytes : 0;
          turnText = truncateUtf8Bytes(turnText, tb);
          turnReasoning = truncateUtf8Bytes(turnReasoning, rb);
          committedTextBytes = Math.min(committedTextBytes, tb);
          committedReasoningBytes = Math.min(committedReasoningBytes, rb);
          streamText = sliceUtf8FromBytes(turnText, committedTextBytes);
          streamReasoning = sliceUtf8FromBytes(turnReasoning, committedReasoningBytes);
        }
      } else if (event.kind === "decision_opened") {
        if (currentTurn && progress) progress = changePhase(progress, "decision", at);
        const id = String(payload.decision_id ?? "");
        if (id) {
          decisions[decisionKey(sessionId, id)] = {
            decision_id: id,
            session_id: sessionId,
            turn_id: event.turn_id,
            kind: String(payload.kind ?? "write"),
            summary: String(payload.summary ?? ""),
            paths: Array.isArray(payload.paths) ? (payload.paths as string[]) : undefined,
            diff: typeof payload.diff === "string" ? payload.diff : null,
            program: typeof payload.program === "string" ? payload.program : null,
            questions: Array.isArray(payload.questions)
              ? (payload.questions as PendingDecisionItem["questions"])
              : undefined,
            expires_at: typeof payload.expires_at === "number" ? payload.expires_at : null,
            on_timeout: typeof payload.on_timeout === "string" ? payload.on_timeout : null,
            seq: event.seq,
            at: event.at,
            raw: payload,
          };
        }
      } else if (event.kind === "decision_resolved") {
        const id = String(payload.decision_id ?? "");
        if (id) delete decisions[decisionKey(sessionId, id)];
        if (currentTurn && progress?.phase === "decision" &&
            !Object.values(decisions).some(d => d.session_id === sessionId && d.turn_id === turnId)) {
          progress = changePhase(progress, progress.execution_id ? "executing" : "waiting", at);
        }
      } else if (event.kind === "goal_set") {
        todos = [];
        blocked = null;
      } else if (event.kind === "goal_done" || event.kind === "goal_cleared") {
        blocked = null;
      } else if (event.kind === "goal_blocked") {
        blocked = parseGoalBlockPayload(payload);
      } else if (event.kind === "user_message" && isHumanUserMessagePayload(payload)) {
        blocked = null;
      } else if (event.kind === "todo_updated") {
        todos = parseTodoPayload(payload);
      } else if (event.kind === "ui_panel") {
        const id = String(payload.id ?? "");
        const rev = Number(payload.revision ?? 0);
        if (id) {
          const nextPanel: UiPanelInfo = {
            id,
            session_id: sessionId,
            turn_id: event.turn_id,
            key: typeof payload.key === "string" ? payload.key : null,
            title: String(payload.title ?? ""),
            body: String(payload.body ?? ""),
            actions: Array.isArray(payload.actions) ? (payload.actions as UiPanelInfo["actions"]) : [],
            revision: rev,
            updated_at: typeof payload.updated_at === "number" ? payload.updated_at : Date.now(),
          };
          const idx = panels.findIndex((p) => p.id === id);
          if (idx >= 0) {
            if (rev >= panels[idx].revision) {
              panels = panels.slice();
              panels[idx] = nextPanel;
            }
          } else {
            panels = [...panels, nextPanel];
          }
        }
      }

      return {
        decisions,
        sessions: {
          ...s.sessions,
          [sessionId]: {
            ...cur,
            loaded: true,
            loadError: null,
            events,
            lastSeq: Math.max(cur.lastSeq, event.seq),
            busy,
            turnId,
            progress,
            turnText,
            turnReasoning,
            committedTextBytes,
            committedReasoningBytes,
            streamText,
            streamReasoning,
            streamToolStarted,
            unreadNewWhileScrolled,
            panels,
            todos,
            blocked,
          },
        },
      };
    }),

  applySessionState: (sessionId, st) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      const sameTurn = Boolean(st.busy && st.turn_id && st.turn_id === cur.turnId);
      const computed = st.busy
        ? computeCommittedBytesForTurn(cur.events, st.turn_id ?? null)
        : { textBytes: 0, reasoningBytes: 0 };
      const existingCommittedText = sameTurn ? cur.committedTextBytes : 0;
      const existingCommittedReasoning = sameTurn ? cur.committedReasoningBytes : 0;
      const serverCommittedText =
        typeof st.committed_text === "number" && Number.isFinite(st.committed_text)
          ? Math.max(0, st.committed_text)
          : 0;
      const serverCommittedReasoning =
        typeof st.committed_reasoning === "number" && Number.isFinite(st.committed_reasoning)
          ? Math.max(0, st.committed_reasoning)
          : 0;
      const turnText = st.busy ? (st.progress?.text ?? (sameTurn ? cur.turnText : "")) : "";
      const turnReasoning = st.busy ? (st.progress?.reasoning ?? (sameTurn ? cur.turnReasoning : "")) : "";
      // Preserve committed offset on reconnect / session switch within the same turn so prior model_output steps do not duplicate.
      const committedTextBytes = st.busy
        ? Math.min(
            Math.max(existingCommittedText, computed.textBytes, serverCommittedText),
            utf8ByteLength(turnText),
          )
        : 0;
      const committedReasoningBytes = st.busy
        ? Math.min(
            Math.max(existingCommittedReasoning, computed.reasoningBytes, serverCommittedReasoning),
            utf8ByteLength(turnReasoning),
          )
        : 0;
      return {
        sessions: {
          ...s.sessions,
          [sessionId]: {
            ...cur,
            loaded: true,
            loadError: null,
            busy: st.busy,
            turnId: st.turn_id ?? null,
            model: st.model ?? cur.model,
            effort: st.effort ?? cur.effort,
            progress: st.busy ? st.progress ?? null : null,
            streamToolStarted: st.busy && st.progress?.phase === "tool_call",
            turnText,
            turnReasoning,
            committedTextBytes,
            committedReasoningBytes,
            streamText: sliceUtf8FromBytes(turnText, committedTextBytes),
            streamReasoning: sliceUtf8FromBytes(turnReasoning, committedReasoningBytes),
          },
        },
      };
    }),

  appendStreamDelta: (sessionId, textDelta, reasoningDelta) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      if (!textDelta && !reasoningDelta && cur.busy) return s;
      return {
        sessions: {
          ...s.sessions,
          [sessionId]: {
            ...cur,
            busy: true,
            progress: cur.progress && changePhase(cur.progress, textDelta ? "responding" : "thinking"),
            streamToolStarted: false,
            turnText: textDelta ? cur.turnText + textDelta : cur.turnText,
            turnReasoning: reasoningDelta
              ? cur.turnReasoning + reasoningDelta
              : cur.turnReasoning,
            streamText: textDelta ? cur.streamText + textDelta : cur.streamText,
            streamReasoning: reasoningDelta
              ? cur.streamReasoning + reasoningDelta
              : cur.streamReasoning,
          },
        },
      };
    }),

  markToolCallStarted: (sessionId) =>
    set((s) => {
      const cur = s.sessions[sessionId];
      if (!cur) return s;
      return {
        sessions: {
          ...s.sessions,
          [sessionId]: { ...cur, streamToolStarted: true, progress: cur.progress && changePhase(cur.progress, "tool_call") },
        },
      };
    }),

  setPendingQueue: (sessionId, pending, paused) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      return {
        sessions: {
          ...s.sessions,
          [sessionId]: { ...cur, pending, paused },
        },
      };
    }),

  setPanels: (sessionId, panels) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      return {
        sessions: { ...s.sessions, [sessionId]: { ...cur, panels } },
      };
    }),

  setSessionBlocked: (sessionId, blocked) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      return {
        sessions: { ...s.sessions, [sessionId]: { ...cur, blocked } },
      };
    }),

  toggleCallExpanded: (sessionId, key, defaultExpanded = false) =>
    set((s) => {
      const cur = s.sessions[sessionId];
      if (!cur) return s;
      const isExpanded = cur.expandedCalls[key] ?? defaultExpanded;
      return {
        sessions: {
          ...s.sessions,
          [sessionId]: {
            ...cur,
            expandedCalls: { ...cur.expandedCalls, [key]: !isExpanded },
          },
        },
      };
    }),

  setHighlightSeq: (sessionId, highlightSeq) =>
    set((s) => {
      const cur = s.sessions[sessionId] ?? createEmptyLiveSession(sessionId);
      return {
        sessions: { ...s.sessions, [sessionId]: { ...cur, highlightSeq } },
      };
    }),

  clearUnreadNew: (sessionId) =>
    set((s) => {
      const cur = s.sessions[sessionId];
      if (!cur || cur.unreadNewWhileScrolled === 0) return s;
      return {
        sessions: { ...s.sessions, [sessionId]: { ...cur, unreadNewWhileScrolled: 0 } },
      };
    }),

  bumpUnreadNew: (sessionId) =>
    set((s) => {
      const cur = s.sessions[sessionId];
      if (!cur) return s;
      return {
        sessions: {
          ...s.sessions,
          [sessionId]: { ...cur, unreadNewWhileScrolled: cur.unreadNewWhileScrolled + 1 },
        },
      };
    }),

  // Only user content is durable. Request IDs and stream fragments belong to this connection.
  setBtwOpen: (sid, open, mode, source) =>
    discussion(sid, (state, t) => {
      if (!open || !mode || state.requestId) return { open };
      if (
        source &&
        (t.turns.length || t.result || t.source || t.draft || t.decisions) &&
        source !== t.source
      ) {
        const next = { ...newTopic(), mode, source };
        return { open, current: next.id, topics: [next, ...state.topics], error: null };
      }
      return { open, patch: { mode, ...(source !== undefined ? { source } : {}) } };
    }),
  setBtwDraft: (sid, draft) => get().editTopic(sid, { draft }),
  editTopic: (sid, patch) => discussion(sid, () => ({ patch })),
  switchTopic: (sid, id, remove = false) =>
    discussion(sid, (state, current) => {
      if (state.requestId) return {};
      const topics = remove ? state.topics.filter((t) => t !== current) : state.topics;
      let next = remove ? topics[0] : topics.find((t) => t.id === id);
      if (!next) {
        next = newTopic();
        return { current: next.id, topics: [next, ...topics], open: true, error: null };
      }
      return { current: next.id, topics, open: true, error: null };
    }),
  startBtwRequest: (sid, question, requestId, grill = false) =>
    discussion(sid, (_, topic) => ({
      open: true,
      requestId,
      error: null,
      streamingAnswer: "",
      patch: {
        mode: grill ? "grill" : "btw",
        draft: "",
        turns: [...topic.turns.filter((t) => t.answer), { question, answer: "", grill }],
      },
    })),
  appendBtwDelta: (sid, text) =>
    discussion(sid, (state) => ({ streamingAnswer: state.streamingAnswer + text })),
  resetBtwStream: (sid) => discussion(sid, () => ({ streamingAnswer: "" })),
  finishBtwRequest: (sid, result) =>
    discussion(sid, (state, t) => ({
      requestId: null,
      streamingAnswer: "",
      patch: {
        turns: t.turns.map((turn, i) =>
          i === t.turns.length - 1
            ? { ...turn, ...result, answer: result.answer || state.streamingAnswer }
            : turn,
        ),
      },
    })),
  failBtwRequest: (sid, error) =>
    discussion(sid, (_, t) => ({
      error,
      requestId: null,
      streamingAnswer: "",
      patch: {
        draft: t.draft || t.turns.at(-1)?.question || "",
        turns: t.turns.filter((turn) => turn.answer),
      },
    })),
  failAllRunningBtw: (error) => {
    for (const [id, live] of Object.entries(get().sessions))
      if (live.btw.requestId) get().failBtwRequest(id, error);
  },
  clearBtw: (sid) =>
    discussion(sid, (_, t) => ({
      error: null,
      requestId: null,
      streamingAnswer: "",
      patch: { ...newTopic(), id: t.id, source: undefined, result: undefined, resultSources: undefined },
    })),

  // Drafts
  setQueueEdit: (sessionId, queueEdit) =>
    set((s) => {
      const prev = s.drafts[sessionId] ?? { text: "", images: [] };
      return { drafts: { ...s.drafts, [sessionId]: { ...prev, queueEdit } } };
    }),
  setDraftText: (sessionId, text) =>
    set((s) => {
      appended.delete(sessionId);
      const prev = s.drafts[sessionId] ?? { text: "", images: [] };
      return { drafts: { ...s.drafts, [sessionId]: { ...prev, text, source: text ? prev.source : undefined } } };
    }),
  appendToDraft: (sessionId, snippet, source) =>
    set((s) => {
      const prev = s.drafts[sessionId] ?? { text: "", images: [] };
      const sep = prev.text.trim().length > 0 ? "\n" : "";
      if (s.submittingSessions.has(sessionId) && !appended.has(sessionId)) {
        appended.set(sessionId, { base: prev.text, offset: prev.text.length + sep.length, source: prev.source });
      }
      return {
        drafts: { ...s.drafts, [sessionId]: { ...prev, source: source ?? prev.source, text: `${prev.text}${sep}${snippet}` } },
      };
    }),
  addDraftImage: (sessionId, img) =>
    set((s) => {
      const prev = s.drafts[sessionId] ?? { text: "", images: [] };
      return {
        drafts: { ...s.drafts, [sessionId]: { ...prev, images: [...prev.images, img] } },
      };
    }),
  removeDraftImage: (sessionId, index) =>
    set((s) => {
      const prev = s.drafts[sessionId];
      if (!prev) return s;
      const target = prev.images[index];
      if (target) URL.revokeObjectURL(target.previewUrl);
      return {
        drafts: {
          ...s.drafts,
          [sessionId]: { ...prev, images: prev.images.filter((_, i) => i !== index) },
        },
      };
    }),
  addDraftFile: (sessionId, file) =>
    set((s) => {
      const prev = s.drafts[sessionId] ?? { text: "", images: [], files: [] };
      return {
        drafts: {
          ...s.drafts,
          [sessionId]: { ...prev, files: [...(prev.files ?? []), file] },
        },
      };
    }),
  updateDraftFile: (sessionId, id, patch) =>
    set((s) => {
      const prev = s.drafts[sessionId];
      if (!prev) return s;
      return {
        drafts: {
          ...s.drafts,
          [sessionId]: {
            ...prev,
            files: (prev.files ?? []).map((f) => (f.id === id ? { ...f, ...patch } : f)),
          },
        },
      };
    }),
  removeDraftFile: (sessionId, id) =>
    set((s) => {
      const prev = s.drafts[sessionId];
      if (!prev) return s;
      return {
        drafts: {
          ...s.drafts,
          [sessionId]: {
            ...prev,
            files: (prev.files ?? []).filter((f) => f.id !== id),
          },
        },
      };
    }),
  addDraftComment: (sessionId, comment) =>
    set((s) => {
      const prev = s.drafts[sessionId] ?? { text: "", images: [], files: [], comments: [] };
      return {
        drafts: {
          ...s.drafts,
          [sessionId]: { ...prev, comments: [...(prev.comments ?? []), comment] },
        },
      };
    }),
  removeDraftComment: (sessionId, id) =>
    set((s) => {
      const prev = s.drafts[sessionId];
      if (!prev) return s;
      return {
        drafts: {
          ...s.drafts,
          [sessionId]: {
            ...prev,
            comments: (prev.comments ?? []).filter((c) => c.id !== id),
          },
        },
      };
    }),
  consumeSubmittedDraft: (sessionId, snapshot) =>
    set((s) => {
      const prev = s.drafts[sessionId];
      if (!prev) return s;

      const addition = appended.get(sessionId);
      const consumeBase = addition && addition.base === snapshot.text;
      const nextText = consumeBase ? prev.text.slice(addition.offset)
        : prev.text === snapshot.text ? "" : prev.text;

      let nextImages = prev.images;
      if (snapshot.images && snapshot.images.length > 0 && prev.images.length > 0) {
        const remaining = [...prev.images];
        for (const submittedImg of snapshot.images) {
          let idx = remaining.findIndex((img) => img === submittedImg);
          if (idx < 0) {
            idx = remaining.findIndex(
              (img) =>
                img.previewUrl === submittedImg.previewUrl &&
                img.data === submittedImg.data &&
                img.mime === submittedImg.mime,
            );
          }
          if (idx >= 0) {
            const [removed] = remaining.splice(idx, 1);
            URL.revokeObjectURL(removed.previewUrl);
          }
        }
        nextImages = remaining;
      }

      const nextFiles =
        snapshot.fileIds && snapshot.fileIds.size > 0
          ? (prev.files ?? []).filter((f) => !snapshot.fileIds!.has(f.id))
          : (prev.files ?? []);

      const nextComments =
        snapshot.commentIds && snapshot.commentIds.size > 0
          ? (prev.comments ?? []).filter((c) => !snapshot.commentIds!.has(c.id))
          : (prev.comments ?? []);

      return {
        drafts: {
          ...s.drafts,
          [sessionId]: {
            ...prev,
            text: nextText,
            source: nextText && !(consumeBase && addition.source === prev.source) ? prev.source : undefined,
            images: nextImages,
            files: nextFiles,
            comments: nextComments,
          },
        },
      };
    }),
  clearDraft: (sessionId, opts) => {
    appended.delete(sessionId);
    const sentFileIds = opts?.sentFileIds;
    if (!sentFileIds) {
      uploads.abortSession(sessionId);
    }
    set((s) => {
      const prev = s.drafts[sessionId];
      if (prev) {
        for (const img of prev.images) URL.revokeObjectURL(img.previewUrl);
      }
      const keptFiles = sentFileIds
        ? (prev?.files ?? []).filter((f) => !sentFileIds.has(f.id))
        : [];
      return {
        drafts: {
          ...s.drafts,
          [sessionId]: { text: "", images: [], files: keptFiles, comments: [] },
        },
      };
    });
  },
  beginPendingImageAdd: (sessionId) =>
    set((s) => ({
      pendingImageAddsBySession: {
        ...s.pendingImageAddsBySession,
        [sessionId]: (s.pendingImageAddsBySession[sessionId] ?? 0) + 1,
      },
    })),
  endPendingImageAdd: (sessionId) =>
    set((s) => {
      const cur = s.pendingImageAddsBySession[sessionId] ?? 0;
      if (cur <= 1) {
        if (!(sessionId in s.pendingImageAddsBySession)) return s;
        const next = { ...s.pendingImageAddsBySession };
        delete next[sessionId];
        return { pendingImageAddsBySession: next };
      }
      return {
        pendingImageAddsBySession: {
          ...s.pendingImageAddsBySession,
          [sessionId]: cur - 1,
        },
      };
    }),

  pinApp: (app) =>
    set((s) => {
      const nextItem: PinnedApp = {
        ...app,
        id: `app-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
        createdAt: Date.now(),
      };
      const filtered =
        app.portTarget
          ? s.pinnedApps.filter(x => x.portTarget?.id !== app.portTarget?.id || x.portTarget?.workspace !== app.portTarget?.workspace)
          : s.pinnedApps.filter(x => !app.url || x.url !== app.url);
      const next = [nextItem, ...filtered];
      savePinnedApps(storage, next);
      return { pinnedApps: next };
    }),
  unpinApp: (id) =>
    set((s) => {
      const next = s.pinnedApps.filter((x) => x.id !== id);
      savePinnedApps(storage, next);
      return { pinnedApps: next };
    }),

  upsertDecision: (item) =>
    set((s) => ({
      decisions: { ...s.decisions, [decisionKey(item.session_id, item.decision_id)]: item },
    })),
  removeDecision: (sessionId, decisionId) =>
    set((s) => {
      const key = decisionKey(sessionId, decisionId);
      if (!s.decisions[key]) return s;
      const decisions = { ...s.decisions };
      delete decisions[key];
      return { decisions };
    }),

  openWorkspaceFile: (target) => {
    const openFileTarget = { ...target, nonce: nextOpenFileNonce++ };
    const { viewMode, activeTerminalTabId } = get();
    if (viewMode !== "chat" || activeTerminalTabId) {
      set({ viewMode: "files", activeTerminalTabId: null, panelOverlay: null, openFileTarget });
    } else {
      get().openRightTab("files");
      set({ openFileTarget });
    }
  },
  clearOpenFileTarget: () => set({ openFileTarget: null }),
  openTurnDiff: (turnId, sessionId) => {
    get().openRightTab("diff");
    set({
      diffTurnTarget: {
        ...(sessionId !== undefined ? { sessionId } : {}),
        turnId,
        nonce: nextDiffTurnNonce++,
      },
    });
  },
  clearDiffTurnTarget: () => set({ diffTurnTarget: null }),

  pushToast: (kind, text) => {
    const id = nextToastId++;
    set((s) => ({ toasts: [...s.toasts.slice(-4), { id, kind, text }] }));
    if (typeof window !== "undefined") {
      if (kind === "error") toast.error(text);
      else if (kind === "warn") toast.warning(text);
      else if (kind === "ok") toast.success(text);
      else toast(text);
    }
    setTimeout(() => {
      get().dismissToast(id);
    }, 4500);
  },
  dismissToast: (id) =>
    set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })),

  suspendNativeBrowser: () =>
    set((s) => ({ nativeBrowserSuspendCount: s.nativeBrowserSuspendCount + 1 })),
  resumeNativeBrowser: () =>
    set((s) => ({ nativeBrowserSuspendCount: Math.max(0, s.nativeBrowserSuspendCount - 1) })),
  setNativeBrowserState: (nativeBrowserState) => set({ nativeBrowserState }),
  enqueueComposerAttach: (item) =>
    set((s) => {
      const next = [
        ...s.pendingComposerAttaches,
        {
          ...item,
          id: `attach-${Date.now()}-${nextComposerAttachSeq++}`,
        },
      ];
      return {
        pendingComposerAttaches:
          next.length > MAX_PENDING_COMPOSER_ATTACHES
            ? next.slice(-MAX_PENDING_COMPOSER_ATTACHES)
            : next,
      };
    }),
  consumeComposerAttachesFor: (sessionId) => {
    const all = get().pendingComposerAttaches;
    if (all.length === 0) return [];
    const matched: PendingComposerAttach[] = [];
    const remaining: PendingComposerAttach[] = [];
    for (const item of all) {
      if (item.sessionId === sessionId || !item.sessionId) {
        matched.push(item);
      } else {
        remaining.push(item);
      }
    }
    if (matched.length > 0) {
      set({ pendingComposerAttaches: remaining });
    }
    return matched;
  },
  };
  });
}

// Store used only when no connection instance is bound (unit tests of store helpers).
let unbound: StoreApi<AppStore> | null = null;

function activeStore(): StoreApi<AppStore> {
  return getActiveConnection()?.store
    ?? (unbound ??= createAppStore({ storage: memoryStorage(), uploads: new UploadTable() }));
}

const activeStoreApi = {
  getState: () => activeStore().getState(),
  getInitialState: () => activeStore().getInitialState(),
  subscribe: (listener: (state: AppStore, prevState: AppStore) => void) => {
    let unsubscribeStore = activeStore().subscribe(listener);
    const unsubscribeActive = subscribeActiveConnection(() => {
      unsubscribeStore();
      unsubscribeStore = activeStore().subscribe(listener);
      const state = activeStore().getState();
      listener(state, state);
    });
    return () => {
      unsubscribeStore();
      unsubscribeActive();
    };
  },
};

function setActiveState(partial: unknown, replace?: boolean): void {
  if (replace) {
    activeStore().setState(partial as AppStore | ((state: AppStore) => AppStore), true);
  } else {
    activeStore().setState(
      partial as AppStore | Partial<AppStore> | ((state: AppStore) => AppStore | Partial<AppStore>),
    );
  }
}

type AppStoreSetState = {
  (
    partial: AppStore | Partial<AppStore> | ((state: AppStore) => AppStore | Partial<AppStore>),
    replace?: false,
  ): void;
  (state: AppStore | ((state: AppStore) => AppStore), replace: true): void;
};

export interface AppStoreHook {
  <U>(selector: (state: AppStore) => U): U;
  getState(): AppStore;
  getInitialState(): AppStore;
  setState: AppStoreSetState;
  subscribe(listener: (state: AppStore, prevState: AppStore) => void): () => void;
}

/** The active connection instance's store: components and helpers read the instance in front of the user. */
export const useAppStore: AppStoreHook = Object.assign(
  <U,>(selector: (state: AppStore) => U) => useStore(activeStoreApi, selector),
  {
    getState: activeStoreApi.getState,
    getInitialState: activeStoreApi.getInitialState,
    setState: setActiveState as AppStoreSetState,
    subscribe: activeStoreApi.subscribe,
  },
);
export function useSuspendNativeBrowser(active: boolean): void {
  useEffect(() => {
    if (!active) return;
    const { suspendNativeBrowser, resumeNativeBrowser } = useAppStore.getState();
    suspendNativeBrowser();
    return () => {
      resumeNativeBrowser();
    };
  }, [active]);
}

import { sessionTitle } from "../utils/sessionTitle";
import type { QueryClient } from "@tanstack/react-query";
import type { StoreApi } from "zustand";
import { getActiveConnection } from "./active";
import { RpcError, type ActiveSubscription, type WsRpcClient } from "./client";
import type {
  SessionEvent,
  SessionNotification,
  SessionPendingResult,
  SessionsListResult,
  WatchNotification,
} from "./types.generated";
import { toast } from "sonner";
import { selectVisibleChatId, type AppStore } from "../stores/app";
import { installAudioUnlock, playSound, type SoundKind } from "../utils/sound";

function showBrowserNotification(
  title: string,
  options: NotificationOptions,
  onClick?: () => void,
): void {
  try {
    if (typeof Notification === "undefined" || Notification.permission !== "granted") {
      return;
    }
    try {
      const n = new Notification(title, options);
      if (onClick) {
        n.onclick = onClick;
      }
    } catch (err) {
      if (
        err instanceof TypeError &&
        typeof navigator !== "undefined" &&
        navigator.serviceWorker &&
        typeof navigator.serviceWorker.getRegistration === "function"
      ) {
        void navigator.serviceWorker
          .getRegistration()
          .then((reg) => {
            if (reg && typeof reg.showNotification === "function") {
              return reg.showNotification(title, options);
            }
          })
          .catch(() => {});
      }
    }
  } catch {
    // Ignore notification failures on unsupported contexts.
  }
}

function isDesktopUnfocused(): boolean {
  if (typeof document === "undefined") return false;
  return !document.hasFocus() || document.visibilityState !== "visible";
}

function isDesktopNotifyAllowed(notificationsEnabled: boolean): boolean {
  if (typeof window === "undefined" || !window.praxisDesktop) return false;
  if (notificationsEnabled) return true;
  try {
    return window.localStorage.getItem("praxis-notify") !== "0";
  } catch {
    return true;
  }
}

/** Host effects of one sync manager: sounds, toasts and notifications come from the platform. */
export interface SyncPlatform {
  unlockAudio(): void;
  play(name: SoundKind, volume: number): void;
  toastError(text: string, retry?: () => void): void;
  notify(title: string, body: string, sessionId: string, enabled: boolean, onClick: () => void): void;
  isVisible(): boolean;
  focus(): void;
}

export const browserSyncPlatform: SyncPlatform = {
  unlockAudio: installAudioUnlock,
  play: (name, volume) => playSound(name, { volume }),
  toastError: (text, retry) =>
    toast.error(text, retry ? { action: { label: "重试", onClick: retry } } : undefined),
  notify: (title, body, sessionId, enabled, onClick) => {
    if (typeof window !== "undefined" && window.praxisDesktop) {
      if (isDesktopNotifyAllowed(enabled) && isDesktopUnfocused()) {
        window.praxisDesktop.notify({ title, body, sessionId });
      }
      return;
    }
    if (enabled && document.visibilityState !== "visible") {
      showBrowserNotification(title, { body }, onClick);
    }
  },
  isVisible: () => typeof document !== "undefined" && document.visibilityState === "visible",
  focus: () => window.focus(),
};

const FORUM_POLL_INTERVAL_MS = 25_000;
const MAX_SEEN_NOTIFICATIONS = 200;

interface ForumListPostLike {
  id?: string;
  post_id?: string;
  title?: string;
  reply_count?: number;
  created_at?: number;
}

interface ForumListResponseLike {
  posts?: ForumListPostLike[];
}

interface DynamicRpcCaller {
  call: (method: string, params: Record<string, unknown>) => Promise<ForumListResponseLike>;
}

/** Marks a forum post as read on the connection instance in front of the user. */
export function ackForumPost(postId: string, replyCount: number, createdAt?: number): void {
  getActiveConnection()?.ackForumPost(postId, replyCount, createdAt);
}

export interface SyncDeps {
  client: WsRpcClient;
  store: StoreApi<AppStore>;
  queryClient: QueryClient;
  platform?: SyncPlatform;
  /** Bring this instance to the front before a notification opens one of its sessions. */
  activate?: () => void;
}

/**
 * Coordinates global `events/watch` and active session `session/subscribe`
 * across reconnects, batching high-frequency token deltas via requestAnimationFrame.
 */
export class SessionSyncManager {
  private client: WsRpcClient;
  private store: StoreApi<AppStore>;
  private queryClient: QueryClient;
  private platform: SyncPlatform;
  private activate?: () => void;
  private running = false;
  private watchGen = 0;
  private watchSub: ActiveSubscription | null = null;
  private watchCaughtUp = false;
  private sessionSub: { sessionId: string; sub: ActiveSubscription } | null = null;
  private desiredSessionId: string | null = null;
  private attachGen = 0;
  private pendingReads = new Map<string, Promise<SessionPendingResult>>();
  private deltaQueue = new Map<string, { text: string; reasoning: string }>();
  private rafId: number | null = null;
  private unsubConnected: (() => void) | null = null;
  private invalidateTimer: ReturnType<typeof setTimeout> | null = null;
  private pendingInvalidations = new Set<string>();
  private seenNotifications = new Set<string>();
  private forumTimer: ReturnType<typeof setInterval> | null = null;
  private forumPollDisabled = false;
  private forumPollInFlight = false;
  private forumBaselineReady = false;
  private forumBaselineMaxCreatedAt = 0;
  private forumSeenPosts = new Map<string, number>();

  constructor({ client, store, queryClient, platform, activate }: SyncDeps) {
    this.client = client;
    this.store = store;
    this.queryClient = queryClient;
    this.platform = platform ?? browserSyncPlatform;
    this.activate = activate;
  }

  start(): void {
    this.running = true;
    this.platform.unlockAudio();
    this.unsubConnected = this.client.onConnected(() => {
      this.resubscribeAll();
    });
    if (this.client.getState() === "connected") {
      this.resubscribeAll();
    }
    this.startForumPolling();
  }

  stop(): void {
    this.running = false;
    this.flushDeltasNow();
    this.attachGen++;
    this.pendingReads.clear();
    this.watchGen++;
    this.desiredSessionId = null;
    this.unsubConnected?.();
    this.unsubConnected = null;
    if (this.rafId !== null) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    if (this.invalidateTimer) {
      clearTimeout(this.invalidateTimer);
      this.invalidateTimer = null;
    }
    if (this.forumTimer) {
      clearInterval(this.forumTimer);
      this.forumTimer = null;
    }
    void this.watchSub?.unsubscribe();
    this.watchSub = null;
    void this.sessionSub?.sub.unsubscribe();
    this.sessionSub = null;
  }

  async setActiveSession(sessionId: string | null): Promise<void> {
    if (this.sessionSub?.sessionId === sessionId) return;
    this.desiredSessionId = sessionId;
    const gen = ++this.attachGen;
    if (this.sessionSub) {
      this.flushDeltasNow();
      const old = this.sessionSub;
      this.sessionSub = null;
      void old.sub.unsubscribe();
    }
    if (!sessionId) return;
    if (this.client.getState() !== "connected") return;
    await this.attachSession(sessionId, gen);
  }

  async loadOlderPage(sessionId: string): Promise<void> {
    const store = this.store.getState();
    const cur = store.sessions[sessionId];
    if (!cur || cur.loadingMore || !cur.hasMore) return;
    const earliestSeq = cur.events.length > 0 ? cur.events[0].seq : undefined;
    if (earliestSeq === undefined || earliestSeq <= 1) return;
    store.setLoadingMore(sessionId, true);
    try {
      const page = await this.client.call("session/historyPage", {
        timeline: true,
        session_id: sessionId,
        before: earliestSeq,
        limit: 80,
      });
      this.store.getState().prependHistoryPage(sessionId, page.events, page.has_more);
    } catch (err) {
      this.store.getState().setLoadingMore(sessionId, false);
      this.store
        .getState()
        .pushToast("error", `加载历史失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async jumpToSeq(sessionId: string, seq: number): Promise<void> {
    this.store.getState().selectSession(sessionId);
    return this.jumpWithinSession(sessionId, seq);
  }

  async jumpWithinSession(sessionId: string, seq: number): Promise<void> {
    try {
      const around = await this.client.call("session/historyAround", {
        session_id: sessionId,
        seq,
        before: 30,
        after: 30,
      });
      this.store
        .getState()
        .applyHistoryWindow(
          sessionId,
          around.events,
          around.before_truncated,
          around.after_truncated,
        );
      this.store.getState().setHighlightSeq(sessionId, seq);
    } catch (err) {
      this.store
        .getState()
        .pushToast("error", `定位事件失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async reloadLatestPage(sessionId: string): Promise<void> {
    try {
      const page = await this.client.call("session/historyPage", {
        timeline: true,
        session_id: sessionId,
        limit: 120,
      });
      this.store.getState().replaceWithLatestPage(sessionId, page.events, page.has_more);
    } catch (err) {
      this.store
        .getState()
        .pushToast("error", `加载最新记录失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  ackForumPost(postId: string, replyCount: number, createdAt?: number): void {
    const prevReplies = this.forumSeenPosts.get(postId);
    const nextReplies =
      prevReplies !== undefined ? Math.max(prevReplies, replyCount) : replyCount;
    this.forumSeenPosts.set(postId, nextReplies);
    if (typeof createdAt === "number" && Number.isFinite(createdAt)) {
      this.forumBaselineMaxCreatedAt = Math.max(this.forumBaselineMaxCreatedAt, createdAt);
    }
  }

  private resubscribeAll(): void {
    if (this.rafId !== null) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    this.deltaQueue.clear();
    this.watchGen++;
    this.watchSub = null;
    this.sessionSub = null;
    const gen = ++this.attachGen;
    void this.startWatch();
    if (this.desiredSessionId) void this.attachSession(this.desiredSessionId, gen);
    const invalidateKeys = ["sessions", "workspaces", "profiles"];
    if (this.desiredSessionId) {
      invalidateKeys.push(
        `session-show:${this.desiredSessionId}`,
        `session-usage:${this.desiredSessionId}`,
        "workspace-git",
        "workspace-git-status",
      );
    }
    this.scheduleInvalidate(invalidateKeys);
    if (!this.forumPollDisabled) {
      void this.pollForum();
    }
  }

  private async startWatch(): Promise<void> {
    const gen = ++this.watchGen;
    const after = this.store.getState().lastGlobalCursor;
    this.watchCaughtUp = after > 0;
    try {
      const sub = await this.client.subscribe(
        "events/watch",
        { after },
        (notif) => this.handleWatchNotification(notif),
      );
      if (gen !== this.watchGen) {
        await sub.unsubscribe();
        return;
      }
      this.watchSub = sub;
    } catch (err) {
      if (!this.running || gen !== this.watchGen || this.client.getState() !== "connected") return;
      this.platform.toastError(
        `全局事件订阅失败: ${err instanceof Error ? err.message : String(err)}`,
        () => {
          if (this.running && !this.watchSub && this.client.getState() === "connected") {
            void this.startWatch();
          }
        },
      );
    }
  }

  async refreshPending(sessionId: string, request = this.client.call("session/pending", { session_id: sessionId })) {
    this.pendingReads.set(sessionId, request);
    try {
      const res = await request;
      if (this.pendingReads.get(sessionId) === request) {
        this.store.getState().setPendingQueue(sessionId, res.pending, res.paused);
      }
      return res;
    } finally {
      if (this.pendingReads.get(sessionId) === request) this.pendingReads.delete(sessionId);
    }
  }

  private async attachSession(sessionId: string, gen: number): Promise<void> {
    if (this.sessionSub?.sessionId === sessionId) return;
    const store = this.store.getState();
    store.ensureSession(sessionId);
    const cur = this.store.getState().sessions[sessionId];

    // First open: load recent page via historyPage so huge sessions never dump all events into memory.
    let pageLastSeq = 0;
    if (!cur.loaded) {
      try {
        const page = await this.client.call("session/historyPage", {
          timeline: true,
          session_id: sessionId,
          limit: 120,
        });
        if (gen !== this.attachGen) return;
        if (page.events.length > 0) {
          pageLastSeq = page.events[page.events.length - 1].seq;
        }
        if (!this.store.getState().sessions[sessionId]?.detachedWindow) {
          this.store.getState().prependHistoryPage(sessionId, page.events, page.has_more);
        }
      } catch (err) {
        if (gen !== this.attachGen) return;
        console.warn("session/historyPage failed:", err);
        const isUnknownSession =
          (err instanceof RpcError && (err.code === -32004 || err.dataCode === "not_found")) ||
          /unknown session|not found/i.test(err instanceof Error ? err.message : String(err));
        if (isUnknownSession) {
          const msg = err instanceof Error ? err.message : String(err);
          this.store.getState().setSessionLoadError(sessionId, msg || "会话不存在或已删除");
          void this.queryClient.invalidateQueries({ queryKey: ["sessions"] });
          return;
        }
      }
    }

    if (gen !== this.attachGen || this.desiredSessionId !== sessionId) {
      return;
    }

    const latest = this.store.getState().sessions[sessionId];
    const afterSeq = Math.max(latest?.lastSeq ?? 0, pageLastSeq);
    const subscribeParams =
      latest?.detachedWindow && pageLastSeq === 0
        ? { session_id: sessionId, after: 0, snapshot_only: true }
        : { session_id: sessionId, after: afterSeq };

    // Fetch pending inbox + ui panels in parallel with subscription.
    void this.refreshPending(sessionId).catch(() => {});

    void this.client
      .call("ui/panels", { session_id: sessionId })
      .then((res) => {
        if (gen !== this.attachGen) return;
        this.store.getState().setPanels(sessionId, res.panels);
      })
      .catch(() => {});

    try {
      const sub = await this.client.subscribe(
        "session/subscribe",
        subscribeParams,
        (notif) => {
          if (gen === this.attachGen) this.handleSessionNotification(sessionId, notif);
        },
      );
      if (gen !== this.attachGen || this.desiredSessionId !== sessionId) {
        await sub.unsubscribe();
        return;
      }
      this.sessionSub = { sessionId, sub };
    } catch (err) {
      if (gen !== this.attachGen) return;
      if (this.client.getState() !== "connected") return;
      this.platform.toastError(
        `订阅会话失败: ${err instanceof Error ? err.message : String(err)}`,
        () => {
          if (gen === this.attachGen) void this.setActiveSession(sessionId);
        },
      );
    }
  }

  private handleWatchNotification(notif: WatchNotification): void {
    if (notif.type === "state") {
      if (notif.caught_up) {
        this.watchCaughtUp = true;
        this.scheduleInvalidate(["sessions", "workspaces"]);
      }
      return;
    }

    const store = this.store.getState();
    if (notif.cursor <= store.lastGlobalCursor) return;
    store.setLastGlobalCursor(notif.cursor);
    const watchWs = typeof notif.workspace === "string" ? notif.workspace.trim() : "";
    if (watchWs && store.sessionWorkspaces[notif.session_id] !== watchWs) {
      store.setSessionWorkspace(notif.session_id, watchWs);
    }

    const payload = (notif.payload ?? {}) as Record<string, unknown>;
    // Show live titles immediately. The normal list refresh reconciles missed events and usage.
    if (notif.kind === "session_subtitle" && this.watchCaughtUp) {
      const title = payload.text;
      if (typeof title === "string" && title) {
        this.queryClient.setQueriesData<SessionsListResult>({ queryKey: ["sessions"] }, list => list && ({
          ...list,
          sessions: list.sessions.map(s => s.session_id === notif.session_id && s.last_seq < notif.seq
            ? { ...s, title, last_seq: notif.seq } : s),
        }));
      }
    } else if (notif.kind === "decision_opened") {
      const id = String(payload.decision_id ?? "");
      if (id) {
        store.upsertDecision({
          decision_id: id,
          session_id: notif.session_id,
          turn_id: notif.turn_id,
          workspace: notif.workspace,
          kind: String(payload.kind ?? "write"),
          summary: String(payload.summary ?? ""),
          paths: Array.isArray(payload.paths) ? (payload.paths as string[]) : undefined,
          diff: typeof payload.diff === "string" ? payload.diff : null,
          program: typeof payload.program === "string" ? payload.program : null,
          questions: Array.isArray(payload.questions)
            ? (payload.questions as never)
            : undefined,
          expires_at: typeof payload.expires_at === "number" ? payload.expires_at : null,
          on_timeout: typeof payload.on_timeout === "string" ? payload.on_timeout : null,
          seq: notif.seq,
          at: notif.at,
          raw: payload,
        });
        // Only notify live decisions after initial backlog replay finishes.
        if (this.watchCaughtUp && this.markNotificationSeen(notif.session_id, notif.seq, notif.kind)) {
          const label = this.resolveSessionLabel(notif.session_id);
          const summary = String(payload.summary ?? payload.kind ?? "decision");
          if (store.soundEnabled) {
            this.platform.play("decision", store.soundVolume);
          }
          store.pushAppNotification({
            kind: "decision",
            title: `${label} · 待审批`,
            body: summary,
            sessionId: notif.session_id,
          });
          store.pushToast("warn", `${label} · 有新的待决定事项 (${String(payload.kind ?? "decision")})`);
          this.platform.notify(
            `${label} · 待审批`,
            summary,
            notif.session_id,
            store.notificationsEnabled,
            () => {
              this.platform.focus();
              this.activate?.();
              const s = this.store.getState();
              s.selectSession(notif.session_id);
              s.setViewMode("chat");
              s.openRightTab("decisions");
            },
          );
        }
      }
    } else if (notif.kind === "decision_resolved") {
      const id = String(payload.decision_id ?? "");
      if (id) store.removeDecision(notif.session_id, id);
    } else if (notif.kind === "turn_finished") {
      if (this.watchCaughtUp) {
        this.clearBackgroundBusy(store, notif.session_id, notif.turn_id);
      }
      if (this.watchCaughtUp && this.markNotificationSeen(notif.session_id, notif.seq, notif.kind)) {
        if (store.soundEnabled) {
          this.platform.play("done", store.soundVolume);
        }
        const label = this.resolveSessionLabel(notif.session_id);
        const rawText = typeof payload.text === "string" ? payload.text.trim() : "";
        const excerpt = rawText.length > 100 ? `${rawText.slice(0, 100)}…` : rawText;
        const body = excerpt || "已完成当前回合";
        const isBackgroundOrOther =
          !this.platform.isVisible() || notif.session_id !== selectVisibleChatId(store);
        if (isBackgroundOrOther) {
          store.pushAppNotification({
            kind: "done",
            title: `${label} · 回复完成`,
            body,
            sessionId: notif.session_id,
          });
        }
        this.platform.notify(
          `${label} · 回复完成`,
          body,
          notif.session_id,
          store.notificationsEnabled,
          () => {
            this.platform.focus();
              this.activate?.();
            const s = this.store.getState();
            s.selectSession(notif.session_id);
            s.setViewMode("chat");
          },
        );
      }
    } else if (notif.kind === "turn_failed") {
      if (this.watchCaughtUp) {
        this.clearBackgroundBusy(store, notif.session_id, notif.turn_id);
      }
      if (this.watchCaughtUp && this.markNotificationSeen(notif.session_id, notif.seq, notif.kind)) {
        const label = this.resolveSessionLabel(notif.session_id);
        const errMsg = String(payload.message ?? payload.error ?? payload.reason ?? "回合执行失败");
        if (store.soundEnabled) {
          this.platform.play("error", store.soundVolume);
        }
        store.pushAppNotification({
          kind: "error",
          title: `${label} · 执行失败`,
          body: errMsg,
          sessionId: notif.session_id,
        });
        this.platform.notify(
          `${label} · 执行失败`,
          errMsg,
          notif.session_id,
          store.notificationsEnabled,
          () => {
            this.platform.focus();
              this.activate?.();
            const s = this.store.getState();
            s.selectSession(notif.session_id);
            s.setViewMode("chat");
          },
        );
      }
    } else if (notif.kind === "turn_cancelled") {
      if (this.watchCaughtUp) {
        this.clearBackgroundBusy(store, notif.session_id, notif.turn_id);
      }
    } else if (notif.kind === "goal_blocked") {
      const reason = String(payload.reason ?? "目标已阻塞");
      const category =
        typeof payload.category === "string" && payload.category ? payload.category : null;
      store.setSessionBlocked(notif.session_id, { reason, category });
      if (this.watchCaughtUp && this.markNotificationSeen(notif.session_id, notif.seq, notif.kind)) {
        const label = this.resolveSessionLabel(notif.session_id);
        if (store.soundEnabled) {
          this.platform.play("error", store.soundVolume);
        }
        store.pushAppNotification({
          kind: "error",
          title: `${label} · 目标已阻塞`,
          body: reason,
          sessionId: notif.session_id,
        });
        store.pushToast("warn", `目标已阻塞: ${reason}`);
        this.platform.notify(
          `${label} · 目标已阻塞`,
          reason,
          notif.session_id,
          store.notificationsEnabled,
          () => {
            this.platform.focus();
              this.activate?.();
            const s = this.store.getState();
            s.selectSession(notif.session_id);
            s.setViewMode("chat");
          },
        );
      }
    } else if (
      notif.kind === "goal_set" ||
      notif.kind === "goal_done" ||
      notif.kind === "goal_cleared" ||
      (notif.kind === "user_message" && !payload.from)
    ) {
      store.setSessionBlocked(notif.session_id, null);
    }

    // Invalidate relevant TanStack Query caches with coalescing.
    this.scheduleInvalidate(["sessions"]);
    if (notif.session_id === store.activeSessionId || notif.session_id === store.botRoute) {
      if (
        notif.kind === "turn_finished" ||
        notif.kind === "turn_failed" ||
        notif.kind === "turn_cancelled" ||
        notif.kind === "goal_set" ||
        notif.kind === "goal_done" ||
        notif.kind === "goal_cleared" ||
        notif.kind === "goal_blocked" ||
        (notif.kind === "user_message" && !payload.from) ||
        notif.kind === "mode_changed" ||
        notif.kind === "acp_commands_updated" ||
        notif.kind === "acp_config_updated" ||
        notif.kind === "sandbox_changed" ||
        notif.kind === "auto_started" ||
        notif.kind === "auto_stopped"
      ) {
        this.scheduleInvalidate([
          `session-show:${notif.session_id}`,
          `session-usage:${notif.session_id}`,
          `session-context:${notif.session_id}`,
          `artifacts:${notif.session_id}`,
        ]);
      }
      if (notif.kind === "job_started" || notif.kind === "job_exited") {
        this.scheduleInvalidate(["jobs"]);
      }
    }
  }

  private handleSessionNotification(sessionId: string, notif: SessionNotification): void {
    const store = this.store.getState();
    if (notif.type !== "event" && notif.type !== "state" && notif.turn_id &&
        notif.turn_id !== store.sessions[sessionId]?.turnId) return;
    if (notif.type === "event") {
      this.flushDeltasNow();
      const ev: SessionEvent = {
        seq: notif.seq,
        cursor: notif.cursor,
        at: notif.at ?? "",
        turn_id: notif.turn_id,
        kind: notif.kind,
        payload: notif.payload,
      };
      if (ev.seq <= (store.sessions[sessionId]?.lastSeq ?? 0)) return;
      store.applySessionEvent(sessionId, ev);
      if (ev.kind === "mode_changed") {
        const mode = (ev.payload as { mode?: string }).mode;
        if (mode === "plan" || mode === "build") {
          const key = ["session-show", sessionId];
          void this.queryClient.cancelQueries({ queryKey: key, exact: true });
          this.queryClient.setQueryData<Record<string, unknown>>(key, show => show && ({
            ...show, mode, pending_mode: show.pending_mode === mode ? undefined : show.pending_mode,
          }));
        }
      }
      if (ev.kind === "acp_commands_updated") {
        const { commands } = ev.payload as { commands: unknown[] };
        this.queryClient.setQueryData<Record<string, unknown>>(["session-show", sessionId],
          (show) => show && { ...show, acp_commands: commands });
      }

      if (
        ev.kind === "goal_blocked" ||
        ev.kind === "goal_set" ||
        ev.kind === "goal_done" ||
        ev.kind === "goal_cleared" ||
        (ev.kind === "user_message" && !(ev.payload as Record<string, unknown> | undefined)?.from)
      ) {
        this.scheduleInvalidate(["sessions", `session-show:${sessionId}`]);
      }
      if (
        ev.kind === "inbox_queued" ||
        ev.kind === "inbox_steered" ||
        ev.kind === "inbox_redirected" ||
        ev.kind === "inbox_dismissed" ||
        ev.kind === "inbox_order" ||
        ev.kind === "inbox_pause" ||
        ev.kind === "turn_cancelled" ||
        ev.kind === "user_message"
      ) {
        void this.refreshPending(sessionId).catch(() => {});
      }
      if (
        ev.kind === "model_settings_changed" || ev.kind === "acp_config_updated" || ev.kind === "mode_changed" ||
        ev.kind === "sandbox_changed" || ev.kind === "turn_finished" ||
        ev.kind === "turn_failed" || ev.kind === "turn_cancelled"
      ) {
        this.scheduleInvalidate([
          "sessions",
          `session-show:${sessionId}`,
          `session-usage:${sessionId}`,
        ]);
      }
      if (ev.kind === "model_usage") {
        const usage = ev.payload as Record<string, unknown>;
        if (usage.purpose === "image" || usage.purpose === "subtitle" || usage.purpose === "rewrite") {
          this.scheduleInvalidate([`session-usage:${sessionId}`]);
        }
        const measured = usage.context_used ?? usage.input_tokens;
        // Only the active session's own turn requests measure its prompt.
        if (usage.purpose === "turn" && typeof measured === "number" &&
            (usage.context_used != null || (usage.estimated_at_send != null && measured > 0))) {
          this.queryClient.setQueryData<Record<string, unknown>>(["session-usage", sessionId], (prev) => {
            if (!prev?.context) return prev;
            return { ...prev, context: {
              ...prev.context,
              measured_input_tokens: measured,
              estimated_tokens: measured,
              ...(typeof usage.context_window === "number" && {
                context_window: usage.context_window,
                ...(usage.context_used != null && { effective_context_window: usage.context_window }),
              }),
            } };
          });
        }
      }
      if (ev.kind === "context_compact" || ev.kind === "context_fold") {
        this.scheduleInvalidate([`session-usage:${sessionId}`, `session-context:${sessionId}`]);
      }
      if (ev.kind === "workspace_changed") {
        this.scheduleInvalidate([
          `session-show:${sessionId}`,
          "workspace-diff",
          "workspace-diff-file",
          "session-diff",
          "workspace-git-status",
          "workspace-git",
        ]);
      }
      if (ev.kind === "artifact_added") {
        this.scheduleInvalidate([`artifacts:${sessionId}`]);
      }
      if (ev.kind === "web_search_result" || ev.kind === "web_search_failed") {
        this.scheduleInvalidate([`web-searches:${sessionId}`]);
      }
      if (ev.kind === "turn_finished") this.markVisibleRead(sessionId);
    } else if (notif.type === "delta") {
      this.enqueueDelta(sessionId, notif.delta, "");
    } else if (notif.type === "reasoning_delta") {
      this.enqueueDelta(sessionId, "", notif.delta);
    } else if (notif.type === "tool_call_started") {
      this.flushDeltasNow();
      store.markToolCallStarted(sessionId);
    } else if (notif.type === "state") {
      this.flushDeltasNow();
      store.applySessionState(sessionId, {
        busy: notif.busy,
        turn_id: notif.turn_id,
        model: notif.model,
        effort: notif.effort,
        progress: notif.progress,
        committed_text: notif.committed_text,
        committed_reasoning: notif.committed_reasoning,
      });
      if (notif.caught_up) this.markVisibleRead(sessionId);
    }
  }

  markVisibleRead(sessionId: string): void {
    const store = this.store.getState();
    const session = store.sessions[sessionId];
    if (selectVisibleChatId(store) !== sessionId || !this.platform.isVisible() ||
        !session?.lastSeq || session.detachedWindow) return;
    void this.client.call("session/markRead", { session_id: sessionId, through_seq: session.lastSeq })
      .then(() => { if (store.botRoute === sessionId) this.scheduleInvalidate(["sessions"]); })
      .catch(() => {});
  }

  private clearBackgroundBusy(
    store: AppStore,
    sessionId: string,
    turnId?: string | null,
  ): void {
    const existing = store.sessions[sessionId];
    if (!existing?.busy) return;
    if (turnId && existing.turnId && existing.turnId !== turnId) return;
    this.deltaQueue.delete(sessionId);
    if (existing.loaded) {
      store.applySessionState(sessionId, { busy: false, turn_id: null });
    } else {
      this.store.setState((s) => {
        const cur = s.sessions[sessionId];
        if (!cur || !cur.busy) return s;
        if (turnId && cur.turnId && cur.turnId !== turnId) return s;
        return {
          sessions: {
            ...s.sessions,
            [sessionId]: { ...cur, busy: false, turnId: null, progress: null },
          },
        };
      });
    }
  }

  private enqueueDelta(sessionId: string, text: string, reasoning: string): void {
    const pending = this.deltaQueue.get(sessionId);
    // Preserve phase order if reasoning and answer arrive in the same animation frame.
    if (pending && Boolean(text) !== Boolean(pending.text)) this.flushDeltasNow();
    const prev = this.deltaQueue.get(sessionId) ?? { text: "", reasoning: "" };
    prev.text += text;
    prev.reasoning += reasoning;
    this.deltaQueue.set(sessionId, prev);
    if (this.rafId === null) {
      this.rafId = requestAnimationFrame(() => {
        this.rafId = null;
        this.flushDeltasNow();
      });
    }
  }

  private flushDeltasNow(): void {
    if (this.deltaQueue.size === 0) return;
    const store = this.store.getState();
    for (const [sid, buf] of this.deltaQueue) {
      store.appendStreamDelta(sid, buf.text, buf.reasoning);
    }
    this.deltaQueue.clear();
  }

  private markNotificationSeen(sessionId: string, seq: number, kind: string): boolean {
    const key = `${sessionId}:${seq}:${kind}`;
    if (this.seenNotifications.has(key)) return false;
    if (this.seenNotifications.size >= MAX_SEEN_NOTIFICATIONS) {
      const oldest = this.seenNotifications.values().next().value;
      if (oldest !== undefined) this.seenNotifications.delete(oldest);
    }
    this.seenNotifications.add(key);
    return true;
  }

  private resolveSessionLabel(sessionId: string): string {
    const withArchived = this.queryClient.getQueryData<SessionsListResult>([
      "sessions",
      "with-archived",
    ]);
    const basic = this.queryClient.getQueryData<SessionsListResult>(["sessions"]);
    const list = withArchived?.sessions ?? basic?.sessions;
    const match = list?.find((s) => s.session_id === sessionId);
    return match ? sessionTitle(match) : sessionId.slice(0, 8);
  }

  private startForumPolling(): void {
    if (this.forumPollDisabled || this.forumTimer) return;
    this.forumTimer = setInterval(() => {
      if (this.client.getState() === "connected" && !this.forumPollDisabled) {
        void this.pollForum();
      }
    }, FORUM_POLL_INTERVAL_MS);
  }

  private async pollForum(): Promise<void> {
    if (this.forumPollDisabled || this.forumPollInFlight || this.client.getState() !== "connected") {
      return;
    }
    this.forumPollInFlight = true;
    try {
      const res = await (this.client as unknown as DynamicRpcCaller).call("forum/list", { limit: 100 });
      const posts = Array.isArray(res?.posts)
        ? res.posts
        : Array.isArray(res)
          ? (res as ForumListPostLike[])
          : [];

      if (!this.forumBaselineReady) {
        for (const p of posts) {
          const pid = p.id ?? p.post_id;
          if (!pid) continue;
          const createdAt =
            typeof p.created_at === "number" && Number.isFinite(p.created_at) ? p.created_at : 0;
          this.forumBaselineMaxCreatedAt = Math.max(this.forumBaselineMaxCreatedAt, createdAt);
          this.forumSeenPosts.set(pid, typeof p.reply_count === "number" ? p.reply_count : 0);
        }
        this.forumBaselineReady = true;
        return;
      }

      const baselineMaxCreatedAt = this.forumBaselineMaxCreatedAt;
      let nextMaxCreatedAt = baselineMaxCreatedAt;
      const updates: Array<{ postId: string; title: string; isNew: boolean; replyCount: number }> =
        [];
      for (const p of posts) {
        const pid = p.id ?? p.post_id;
        if (!pid) continue;
        const replyCount = typeof p.reply_count === "number" ? p.reply_count : 0;
        const createdAt =
          typeof p.created_at === "number" && Number.isFinite(p.created_at) ? p.created_at : 0;
        nextMaxCreatedAt = Math.max(nextMaxCreatedAt, createdAt);
        const prev = this.forumSeenPosts.get(pid);
        if (prev === undefined) {
          if (createdAt > baselineMaxCreatedAt) {
            updates.push({
              postId: pid,
              title: String(p.title ?? "有新的论坛讨论"),
              isNew: true,
              replyCount,
            });
          }
        } else if (replyCount > prev) {
          updates.push({
            postId: pid,
            title: String(p.title ?? "论坛讨论"),
            isNew: false,
            replyCount,
          });
        }
        this.forumSeenPosts.set(
          pid,
          prev !== undefined ? Math.max(prev, replyCount) : replyCount,
        );
      }
      this.forumBaselineMaxCreatedAt = Math.max(this.forumBaselineMaxCreatedAt, nextMaxCreatedAt);

      if (updates.length > 0) {
        void this.queryClient.invalidateQueries({ queryKey: ["forum"] });
        const store = this.store.getState();
        const viewingForum =
          store.viewMode === "forum" &&
          typeof document !== "undefined" &&
          this.platform.isVisible();

        if (!viewingForum) {
          store.setForumUnreadCount(store.forumUnreadCount + updates.length);
          if (store.soundEnabled) {
            this.platform.play("forum", store.soundVolume);
          }
          for (const u of updates.slice(0, 3)) {
            store.pushAppNotification({
              kind: "forum",
              title: u.isNew ? "论坛新帖" : "论坛新回复",
              body: u.isNew ? u.title : `${u.title}（${u.replyCount} 条回复）`,
              postId: u.postId,
            });
          }
        }
      }
    } catch (err) {
      if (
        err instanceof RpcError &&
        (err.code === -32601 || /method not found|unknown method/i.test(err.message))
      ) {
        this.forumPollDisabled = true;
        if (this.forumTimer) {
          clearInterval(this.forumTimer);
          this.forumTimer = null;
        }
      }
    } finally {
      this.forumPollInFlight = false;
    }
  }

  private scheduleInvalidate(keys: string[]): void {
    for (const k of keys) this.pendingInvalidations.add(k);
    if (this.invalidateTimer) return;
    this.invalidateTimer = setTimeout(() => {
      this.invalidateTimer = null;
      const toRun = Array.from(this.pendingInvalidations);
      this.pendingInvalidations.clear();
      for (const key of toRun) {
        const parts = key.split(":");
        void this.queryClient.invalidateQueries({ queryKey: parts });
      }
    }, 180);
  }
}

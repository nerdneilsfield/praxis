import type { QueryClient } from "@tanstack/react-query";
import { rpc, type ActiveSubscription } from "./client";
import type {
  SessionEvent,
  SessionNotification,
  WatchNotification,
} from "./types.generated";
import { useAppStore } from "../stores/app";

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

/**
 * Coordinates global `events/watch` and active session `session/subscribe`
 * across reconnects, batching high-frequency token deltas via requestAnimationFrame.
 */
export class SessionSyncManager {
  private queryClient: QueryClient;
  private watchSub: ActiveSubscription | null = null;
  private watchCaughtUp = false;
  private sessionSub: { sessionId: string; sub: ActiveSubscription } | null = null;
  private desiredSessionId: string | null = null;
  private attachGen = 0;
  private deltaQueue = new Map<string, { text: string; reasoning: string }>();
  private rafId: number | null = null;
  private unsubConnected: (() => void) | null = null;
  private invalidateTimer: ReturnType<typeof setTimeout> | null = null;
  private pendingInvalidations = new Set<string>();

  constructor(queryClient: QueryClient) {
    this.queryClient = queryClient;
  }

  start(): void {
    this.unsubConnected = rpc.onConnected(() => {
      void this.resubscribeAll();
    });
    if (rpc.getState() === "connected") {
      void this.resubscribeAll();
    }
  }

  stop(): void {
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
    void this.watchSub?.unsubscribe();
    this.watchSub = null;
    void this.sessionSub?.sub.unsubscribe();
    this.sessionSub = null;
  }

  async setActiveSession(sessionId: string | null): Promise<void> {
    this.desiredSessionId = sessionId;
    const gen = ++this.attachGen;
    if (this.sessionSub && this.sessionSub.sessionId !== sessionId) {
      const old = this.sessionSub;
      this.sessionSub = null;
      await old.sub.unsubscribe();
    }
    if (!sessionId) return;
    if (rpc.getState() !== "connected") return;
    if (gen !== this.attachGen) return;
    await this.attachSession(sessionId, gen);
  }

  async loadOlderPage(sessionId: string): Promise<void> {
    const store = useAppStore.getState();
    const cur = store.sessions[sessionId];
    if (!cur || cur.loadingMore || !cur.hasMore) return;
    const earliestSeq = cur.events.length > 0 ? cur.events[0].seq : undefined;
    if (earliestSeq === undefined || earliestSeq <= 1) return;
    store.setLoadingMore(sessionId, true);
    try {
      const page = await rpc.call("session/historyPage", {
        session_id: sessionId,
        before: earliestSeq,
        limit: 80,
      });
      useAppStore.getState().prependHistoryPage(sessionId, page.events, page.has_more);
    } catch (err) {
      useAppStore.getState().setLoadingMore(sessionId, false);
      useAppStore
        .getState()
        .pushToast("error", `加载历史失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async jumpToSeq(sessionId: string, seq: number): Promise<void> {
    useAppStore.getState().selectSession(sessionId);
    try {
      const around = await rpc.call("session/historyAround", {
        session_id: sessionId,
        seq,
        before: 30,
        after: 30,
      });
      useAppStore
        .getState()
        .applyHistoryWindow(
          sessionId,
          around.events,
          around.before_truncated,
          around.after_truncated,
        );
      useAppStore.getState().setHighlightSeq(sessionId, seq);
    } catch (err) {
      useAppStore
        .getState()
        .pushToast("error", `定位事件失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  async reloadLatestPage(sessionId: string): Promise<void> {
    try {
      const page = await rpc.call("session/historyPage", {
        session_id: sessionId,
        limit: 120,
      });
      useAppStore.getState().replaceWithLatestPage(sessionId, page.events, page.has_more);
    } catch (err) {
      useAppStore
        .getState()
        .pushToast("error", `加载最新记录失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  private async resubscribeAll(): Promise<void> {
    this.watchSub = null;
    this.watchCaughtUp = false;
    this.sessionSub = null;
    const gen = ++this.attachGen;
    await this.startWatch();
    if (this.desiredSessionId && gen === this.attachGen) {
      await this.attachSession(this.desiredSessionId, gen);
    }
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
  }

  private async startWatch(): Promise<void> {
    const after = useAppStore.getState().lastGlobalCursor;
    try {
      this.watchSub = await rpc.subscribe(
        "events/watch",
        { after },
        (notif) => this.handleWatchNotification(notif),
      );
    } catch (err) {
      console.warn("events/watch failed:", err);
    }
  }

  private async attachSession(sessionId: string, gen: number): Promise<void> {
    if (this.sessionSub?.sessionId === sessionId) return;
    const store = useAppStore.getState();
    store.ensureSession(sessionId);
    const cur = useAppStore.getState().sessions[sessionId];

    // First open: load recent page via historyPage so huge sessions never dump all events into memory.
    if (!cur.loaded) {
      try {
        const page = await rpc.call("session/historyPage", {
          session_id: sessionId,
          limit: 120,
        });
        useAppStore.getState().prependHistoryPage(sessionId, page.events, page.has_more);
      } catch (err) {
        console.warn("session/historyPage failed:", err);
      }
    }

    if (gen !== this.attachGen || this.desiredSessionId !== sessionId) {
      return;
    }

    const latest = useAppStore.getState().sessions[sessionId];
    const afterSeq = latest?.lastSeq ?? 0;

    // Fetch pending inbox + ui panels in parallel with subscription.
    void rpc
      .call("session/pending", { session_id: sessionId })
      .then((res) => {
        useAppStore.getState().setPendingQueue(sessionId, res.pending, res.paused);
      })
      .catch(() => {});

    void rpc
      .call("ui/panels", { session_id: sessionId })
      .then((res) => {
        useAppStore.getState().setPanels(sessionId, res.panels);
      })
      .catch(() => {});

    try {
      const sub = await rpc.subscribe(
        "session/subscribe",
        { session_id: sessionId, after: afterSeq },
        (notif) => this.handleSessionNotification(sessionId, notif),
      );
      if (gen !== this.attachGen || this.desiredSessionId !== sessionId) {
        await sub.unsubscribe();
        return;
      }
      if (this.sessionSub) {
        const prev = this.sessionSub;
        this.sessionSub = null;
        await prev.sub.unsubscribe();
      }
      this.sessionSub = { sessionId, sub };
    } catch (err) {
      useAppStore
        .getState()
        .pushToast("error", `订阅会话失败: ${err instanceof Error ? err.message : String(err)}`);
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

    const store = useAppStore.getState();
    if (notif.cursor <= store.lastGlobalCursor) return;
    store.setLastGlobalCursor(notif.cursor);

    const payload = (notif.payload ?? {}) as Record<string, unknown>;
    if (notif.kind === "decision_opened") {
      const id = String(payload.decision_id ?? "");
      if (id) {
        store.upsertDecision({
          decision_id: id,
          session_id: notif.session_id,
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
        // Only toast live decisions after initial backlog replay finishes.
        if (this.watchCaughtUp) {
          const summary = String(payload.summary ?? payload.kind ?? "decision");
          store.pushToast("warn", `有新的待决定事项 (${String(payload.kind ?? "decision")})`);
          if (store.notificationsEnabled && document.visibilityState !== "visible") {
            showBrowserNotification("Praxis · 待决定事项", { body: summary }, () => {
              window.focus();
              useAppStore.getState().selectSession(notif.session_id);
              useAppStore.getState().openRightTab("decisions");
            });
          }
        }
      }
    } else if (notif.kind === "decision_resolved") {
      const id = String(payload.decision_id ?? "");
      if (id) store.removeDecision(id);
    } else if (notif.kind === "goal_blocked") {
      const reason = String(payload.reason ?? "目标已阻塞");
      const category =
        typeof payload.category === "string" && payload.category ? payload.category : null;
      store.setSessionBlocked(notif.session_id, { reason, category });
      if (this.watchCaughtUp) {
        store.pushToast("warn", `目标已阻塞: ${reason}`);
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
    if (notif.session_id === store.activeSessionId) {
      if (notif.kind.startsWith("inbox_")) {
        void rpc
          .call("session/pending", { session_id: notif.session_id })
          .then((res) =>
            useAppStore.getState().setPendingQueue(notif.session_id, res.pending, res.paused),
          )
          .catch(() => {});
      }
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
    const store = useAppStore.getState();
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
      store.applySessionEvent(sessionId, ev);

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
        ev.kind === "user_message"
      ) {
        void rpc
          .call("session/pending", { session_id: sessionId })
          .then((res) => useAppStore.getState().setPendingQueue(sessionId, res.pending, res.paused))
          .catch(() => {});
      }
      if (ev.kind === "acp_config_updated") {
        this.scheduleInvalidate([
          "sessions",
          `session-show:${sessionId}`,
          `session-usage:${sessionId}`,
        ]);
      }
      if (ev.kind === "workspace_changed") {
        this.scheduleInvalidate([
          `session-show:${sessionId}`,
          "workspace-diff",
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
      if (ev.kind === "turn_finished") {
        // Mark read when viewing the active session.
        if (store.activeSessionId === sessionId && document.visibilityState === "visible") {
          void rpc
            .call("session/markRead", { session_id: sessionId, through_seq: ev.seq })
            .catch(() => {});
        } else if (store.notificationsEnabled && document.visibilityState !== "visible") {
          showBrowserNotification(
            "Praxis · 回合已完成",
            { body: `会话 ${sessionId.slice(0, 8)} 已完成当前回复` },
            () => {
              window.focus();
              useAppStore.getState().selectSession(sessionId);
            },
          );
        }
      }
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
      });
      if (notif.caught_up) {
        const latest = useAppStore.getState().sessions[sessionId];
        if (latest && latest.lastSeq > 0 && store.activeSessionId === sessionId) {
          void rpc
            .call("session/markRead", { session_id: sessionId, through_seq: latest.lastSeq })
            .catch(() => {});
        }
      }
    }
  }

  private enqueueDelta(sessionId: string, text: string, reasoning: string): void {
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
    const store = useAppStore.getState();
    for (const [sid, buf] of this.deltaQueue) {
      store.appendStreamDelta(sid, buf.text, buf.reasoning);
    }
    this.deltaQueue.clear();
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

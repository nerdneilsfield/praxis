import { describe, expect, test } from "bun:test";
import { UploadTable } from "../rpc/auth";
import {
  activeChatTab,
  createAppStore,
  memoryStorage,
  computeCommittedBytesForTurn,
  decisionKey,
  JAPANESE_PALETTES,
  resolveInitialActiveTabs,
  selectVisibleChatId,
  sessionTabKey,
  terminalTabKey,
  useAppStore,
} from "./app";
import { executeSlashOrBang } from "../features/chat/slashCommands";
import { dateDayKey, formatDaySeparator, formatShortTime } from "../utils/time";
import { splitMarkdownBlocks } from "../components/RichMarkdown";
import { normalizeWorkspacePath, parseWorkspaceLinkTarget } from "../utils/workspacePath";

describe("app store session synchronization invariants", () => {
  test("Bots route keeps the hidden project chat unread", () => {
    const chat = { ...useAppStore.getState(), viewMode: "chat" as const, activeSessionId: "project", activeTerminalTabId: null };
    expect(selectVisibleChatId({ ...chat, botRoute: null })).toBeNull();
    expect(selectVisibleChatId({ ...chat, botRoute: "bot" })).toBe("bot");
    expect(selectVisibleChatId({ ...chat, botRoute: undefined })).toBe("project");
  });

  test("model_retry rollback truncates UTF-8 safely without splitting multibyte chars", () => {
    const sid = "test-retry-utf8";
    const store = useAppStore.getState();
    store.ensureSession(sid);
    store.appendStreamDelta(sid, "你好世界abc", "思考一二");

    store.markToolCallStarted(sid);

    // "你好" = 6 UTF-8 bytes; requesting 7 bytes must safely round down to 6 ("你好").
    store.applySessionEvent(sid, {
      seq: 1,
      cursor: 1,
      at: "2026-12-21T16:00:00Z",
      turn_id: "t1",
      kind: "model_retry",
      payload: { rollback: true, text_bytes: 7, reasoning_bytes: 3 },
    });

    const cur = useAppStore.getState().sessions[sid];
    expect(cur.streamToolStarted).toBe(false);
    expect(cur.streamText).toBe("你好");
    expect(cur.streamReasoning).toBe("思");
  });

  test("cumulative turn bytes handle multi-step model_output, retry rollback, and reconnect without duplication", () => {
    const sid = "test-multistep-retry";
    const store = useAppStore.getState();
    store.ensureSession(sid);
    store.applySessionEvent(sid, {
      seq: 1,
      cursor: 1,
      at: "2026-12-21T16:00:00Z",
      turn_id: "t1",
      kind: "turn_started",
      payload: {},
    });
    // Step 1 streams "step1-" (6 bytes) and commits via model_output
    store.appendStreamDelta(sid, "step1-", "r1-");
    store.applySessionEvent(sid, {
      seq: 2,
      cursor: 2,
      at: "2026-12-21T16:00:01Z",
      turn_id: "t1",
      kind: "model_output",
      payload: [{ type: "message", content: [{ type: "output_text", text: "step1-" }] }],
    });
    expect(useAppStore.getState().sessions[sid].streamText).toBe("");

    // Step 2 streams "bad-draft" then retries back to committed_text=6
    store.appendStreamDelta(sid, "bad-draft", "r2-bad");
    expect(useAppStore.getState().sessions[sid].streamText).toBe("bad-draft");
    store.applySessionEvent(sid, {
      seq: 3,
      cursor: 3,
      at: "2026-12-21T16:00:02Z",
      turn_id: "t1",
      kind: "model_retry",
      payload: { rollback: true, text_bytes: 6, reasoning_bytes: 3 },
    });
    expect(useAppStore.getState().sessions[sid].streamText).toBe("");

    // Reconnect snapshot delivers cumulative progress.text = "step1-step2-ok"
    store.applySessionState(sid, {
      busy: true,
      turn_id: "t1",
      progress: {
        turn_id: "t1",
        started_at: 1,
        phase_started_at: 1,
        phase: "generating",
        calls: 1,
        text: "step1-step2-ok",
        reasoning: "r1-r2-ok",
      },
    });
    // Only uncommitted step 2 slice should appear in live stream area.
    expect(useAppStore.getState().sessions[sid].streamText).toBe("step2-ok");
    expect(useAppStore.getState().sessions[sid].streamReasoning).toBe("r2-ok");
  });

  test("decisions open and resolve cleanly, and ui_panel keeps highest revision", () => {
    const sid = "test-dec-panel";
    const store = useAppStore.getState();
    store.ensureSession(sid);

    store.applySessionEvent(sid, {
      seq: 10,
      cursor: 10,
      at: "2026-12-21T16:00:00Z",
      turn_id: "t1",
      kind: "decision_opened",
      payload: { decision_id: "dec-1", kind: "acp_permission", summary: "Run ls" },
    });
    expect(useAppStore.getState().decisions[decisionKey("test-dec-panel", "dec-1")]?.kind).toBe("acp_permission");

    store.applySessionEvent(sid, {
      seq: 11,
      cursor: 11,
      at: "2026-12-21T16:00:01Z",
      turn_id: "t1",
      kind: "decision_resolved",
      payload: { decision_id: "dec-1", accepted: true },
    });
    expect(useAppStore.getState().decisions[decisionKey("test-dec-panel", "dec-1")]).toBeUndefined();

    store.applySessionEvent(sid, {
      seq: 12,
      cursor: 12,
      at: "2026-12-21T16:00:02Z",
      turn_id: "t1",
      kind: "ui_panel",
      payload: { id: "p1", title: "Build", body: "v2", revision: 2, actions: [] },
    });
    // Stale lower revision must not overwrite revision 2.
    store.applySessionEvent(sid, {
      seq: 13,
      cursor: 13,
      at: "2026-12-21T16:00:03Z",
      turn_id: "t1",
      kind: "ui_panel",
      payload: { id: "p1", title: "Build", body: "v1-stale", revision: 1, actions: [] },
    });

    const panels = useAppStore.getState().sessions[sid].panels;
    expect(panels).toHaveLength(1);
    expect(panels[0].revision).toBe(2);
    expect(panels[0].body).toBe("v2");
  });

  test("detail presets, granular patching, and cycling behave predictably", () => {
    const store = useAppStore.getState();
    store.setDetailPreset("text-only");
    expect(useAppStore.getState().detailConfig.showTools).toBe(false);
    expect(useAppStore.getState().detailConfig.showThinking).toBe(false);

    store.cycleDetailLevel();
    expect(useAppStore.getState().detailConfig.preset).toBe("compact");
    expect(useAppStore.getState().detailConfig.groupSuccessTools).toBe(true);

    store.patchDetailConfig({ showThinking: true });
    expect(useAppStore.getState().detailConfig.preset).toBe("custom");
    expect(useAppStore.getState().detailConfig.showThinking).toBe(true);
    expect(useAppStore.getState().detailConfig.groupSuccessTools).toBe(true);

    store.setDetailPreset("full");
    expect(useAppStore.getState().detailConfig.showInlineDiff).toBe(true);
    expect(useAppStore.getState().detailConfig.expandToolDetails).toBe(true);
  });

  test("time utilities format relative day headers and short HH:mm timestamps", () => {
    const now = new Date(2026, 11, 21, 15, 30, 0);
    const todayIso = new Date(2026, 11, 21, 9, 5, 0).toISOString();

    expect(dateDayKey(todayIso)).toBe("2026-12-21");
    expect(formatDaySeparator("2026-12-21", now)).toBe("今天");
    expect(formatDaySeparator("2026-12-20", now)).toBe("昨天");
    expect(formatDaySeparator("2026-12-19", now)).toBe("前天");
    expect(formatDaySeparator("2026-12-10", now)).toBe("12月10日 周四");
    expect(formatShortTime(todayIso)).toBe("09:05");
  });

  test("Japanese palettes synchronize light/dark mode and density/font preferences", () => {
    const store = useAppStore.getState();
    for (const p of JAPANESE_PALETTES.filter(p=>p.pair)) {
      store.setPalette(p.id);
      store.toggleTheme();
      expect(useAppStore.getState().palette).toBe(p.pair);
      store.toggleTheme();
      expect(useAppStore.getState().palette).toBe(p.id);
    }

    store.setPalette("kinari");
    expect(useAppStore.getState().palette).toBe("kinari");
    expect(useAppStore.getState().theme).toBe("light");

    store.setPalette("kintsugi");
    expect(useAppStore.getState().palette).toBe("kintsugi");
    expect(useAppStore.getState().theme).toBe("dark");

    store.setDensity("compact");
    store.setFontScale("lg");
    expect(useAppStore.getState().density).toBe("compact");
    expect(useAppStore.getState().fontScale).toBe("lg");
  });

  test("splitMarkdownBlocks preserves fenced code blocks and splits paragraphs cleanly", () => {
    const md = [
      "# Title",
      "",
      "First paragraph.",
      "",
      "```rust",
      "fn main() {",
      "",
      "    println!(\"hi\");",
      "}",
      "```",
      "",
      "Trailing active line",
    ].join("\n");
    const blocks = splitMarkdownBlocks(md);
    expect(blocks).toHaveLength(4);
    expect(blocks[0]).toBe("# Title");
    expect(blocks[1]).toBe("First paragraph.");
    expect(blocks[2]).toContain("println!");
    expect(blocks[3]).toBe("Trailing active line");
  });

  test("goal_blocked sets blocked state and clears on human user_message or goal events only", () => {
    const sid = "test-goal-blocked";
    const store = useAppStore.getState();
    store.ensureSession(sid);

    store.applySessionEvent(sid, {
      seq: 1,
      cursor: 1,
      at: "2026-12-21T16:00:00Z",
      turn_id: "t1",
      kind: "goal_blocked",
      payload: { reason: "missing API key", category: "credential" },
    });
    expect(useAppStore.getState().sessions[sid].blocked).toEqual({
      reason: "missing API key",
      category: "credential",
    });

    // Agent-originated user_message (with `from`) must not clear blocked.
    store.applySessionEvent(sid, {
      seq: 2,
      cursor: 2,
      at: "2026-12-21T16:00:01Z",
      turn_id: "t2",
      kind: "user_message",
      payload: { from: "child-1", content: "ping" },
    });
    expect(useAppStore.getState().sessions[sid].blocked).toEqual({
      reason: "missing API key",
      category: "credential",
    });

    // Human user_message (no `from`) clears blocked.
    store.applySessionEvent(sid, {
      seq: 3,
      cursor: 3,
      at: "2026-12-21T16:00:02Z",
      turn_id: "t3",
      kind: "user_message",
      payload: { content: "added key" },
    });
    expect(useAppStore.getState().sessions[sid].blocked).toBeNull();

    // goal_set / goal_done / goal_cleared also clear blocked.
    for (const clearKind of ["goal_set", "goal_done", "goal_cleared"]) {
      store.applySessionEvent(sid, {
        seq: 10,
        cursor: 10,
        at: "2026-12-21T16:00:03Z",
        turn_id: "t4",
        kind: "goal_blocked",
        payload: { reason: "ambiguous spec" },
      });
      expect(useAppStore.getState().sessions[sid].blocked?.reason).toBe("ambiguous spec");

      store.applySessionEvent(sid, {
        seq: 11,
        cursor: 11,
        at: "2026-12-21T16:00:04Z",
        turn_id: "t5",
        kind: clearKind,
        payload: {},
      });
      expect(useAppStore.getState().sessions[sid].blocked).toBeNull();
    }
  });

  test("incremental stream deltas, model_output reset, and partial model_retry rollback keep stream buffers exact", () => {
    const sid = "test-stream-incremental";
    const store = useAppStore.getState();
    store.ensureSession(sid);
    store.applySessionEvent(sid, {
      seq: 1,
      cursor: 1,
      at: "2026-12-21T16:00:00Z",
      turn_id: "t1",
      kind: "turn_started",
      payload: {},
    });

    // Incremental deltas accumulate directly on streamText/streamReasoning.
    store.appendStreamDelta(sid, "hello ", "think-1 ");
    store.appendStreamDelta(sid, "world", "think-2");
    expect(useAppStore.getState().sessions[sid].streamText).toBe("hello world");
    expect(useAppStore.getState().sessions[sid].streamReasoning).toBe("think-1 think-2");

    // model_output commits step 1 (11 bytes text, 15 bytes reasoning) and clears live stream buffers.
    store.applySessionEvent(sid, {
      seq: 2,
      cursor: 2,
      at: "2026-12-21T16:00:01Z",
      turn_id: "t1",
      kind: "model_output",
      payload: [{ type: "message", content: [{ type: "output_text", text: "hello world" }] }],
    });
    expect(useAppStore.getState().sessions[sid].streamText).toBe("");
    expect(useAppStore.getState().sessions[sid].streamReasoning).toBe("");
    expect(useAppStore.getState().sessions[sid].committedTextBytes).toBe(11);
    expect(useAppStore.getState().sessions[sid].committedReasoningBytes).toBe(15);

    // Step 2 streams "好的!bad", then rolls back to committed(11) + "好的"(6) = 17 bytes.
    store.appendStreamDelta(sid, "好的!bad", "r2-ok-bad");
    expect(useAppStore.getState().sessions[sid].streamText).toBe("好的!bad");
    store.applySessionEvent(sid, {
      seq: 3,
      cursor: 3,
      at: "2026-12-21T16:00:02Z",
      turn_id: "t1",
      kind: "model_retry",
      payload: { rollback: true, text_bytes: 17, reasoning_bytes: 20 },
    });
    expect(useAppStore.getState().sessions[sid].streamText).toBe("好的");
    expect(useAppStore.getState().sessions[sid].streamReasoning).toBe("r2-ok");

    // Subsequent delta appends cleanly after the partial rollback.
    store.appendStreamDelta(sid, "继续", "");
    expect(useAppStore.getState().sessions[sid].streamText).toBe("好的继续");
  });

  test("detachedWindow increments unreadNewWhileScrolled on new live events", () => {
    const sid = "test-detached-unread";
    const store = useAppStore.getState();
    store.prependHistoryPage(
      sid,
      [
        {
          seq: 10,
          cursor: 10,
          at: "2026-12-21T16:00:00Z",
          turn_id: "t1",
          kind: "user_message",
          payload: { content: "latest" },
        },
      ],
      true,
    );
    // Jump to an older disjoint window (hasAfter=true => detachedWindow=true).
    store.applyHistoryWindow(
      sid,
      [
        {
          seq: 2,
          cursor: 2,
          at: "2026-12-21T15:00:00Z",
          turn_id: "t0",
          kind: "user_message",
          payload: { content: "old" },
        },
      ],
      false,
      true,
    );
    expect(useAppStore.getState().sessions[sid].detachedWindow).toBe(true);
    expect(useAppStore.getState().sessions[sid].unreadNewWhileScrolled).toBe(0);

    // Replayed/stale event (seq <= lastSeq) should not increment unread count.
    store.applySessionEvent(sid, {
      seq: 10,
      cursor: 10,
      at: "2026-12-21T16:00:00Z",
      turn_id: "t1",
      kind: "user_message",
      payload: { content: "latest" },
    });
    expect(useAppStore.getState().sessions[sid].unreadNewWhileScrolled).toBe(0);

    // New live events (seq > lastSeq) increment unreadNewWhileScrolled without splicing into detached events.
    store.applySessionEvent(sid, {
      seq: 11,
      cursor: 11,
      at: "2026-12-21T16:01:00Z",
      turn_id: "t2",
      kind: "model_output",
      payload: [],
    });
    store.applySessionEvent(sid, {
      seq: 12,
      cursor: 12,
      at: "2026-12-21T16:01:01Z",
      turn_id: "t2",
      kind: "turn_finished",
      payload: {},
    });

    const cur = useAppStore.getState().sessions[sid];
    expect(cur.unreadNewWhileScrolled).toBe(2);
    expect(cur.events).toHaveLength(1);
    expect(cur.events[0].seq).toBe(2);
    expect(cur.lastSeq).toBe(12);
  });

  test("toggleCallExpanded collapses default-expanded errors on first click and toggles back", () => {
    const sid = "test-collapse-error";
    const store = useAppStore.getState();
    store.ensureSession(sid);

    // Failed exec card defaults to expanded (defaultExpanded = true).
    store.toggleCallExpanded(sid, "42:call-err", true);
    expect(useAppStore.getState().sessions[sid].expandedCalls["42:call-err"]).toBe(false);

    // Second click expands it again.
    store.toggleCallExpanded(sid, "42:call-err", true);
    expect(useAppStore.getState().sessions[sid].expandedCalls["42:call-err"]).toBe(true);

    // Normal collapsed exec card expands on first click.
    store.toggleCallExpanded(sid, "43:call-ok", false);
    expect(useAppStore.getState().sessions[sid].expandedCalls["43:call-ok"]).toBe(true);
  });

  test("normalizeWorkspacePath and parseWorkspaceLinkTarget preserve leading slash on absolute paths", () => {
    // Absolute path outside workspace must keep leading `/` (never stripped to `mnt/xxx`).
    expect(normalizeWorkspacePath("/mnt/xxx/report.md", "/home/user/proj")).toBe(
      "/mnt/xxx/report.md",
    );
    expect(parseWorkspaceLinkTarget("/mnt/xxx/report.md", "/home/user/proj", "", true)).toEqual({
      path: "/mnt/xxx/report.md",
      line: null,
    });

    // Absolute path inside workspace strips the workspace prefix cleanly.
    expect(normalizeWorkspacePath("/mnt/xxx/src/main.rs", "/mnt/xxx")).toBe("src/main.rs");
    expect(
      parseWorkspaceLinkTarget("file:///mnt/xxx/src/main.rs#L42-L50", "/mnt/xxx", "", true),
    ).toEqual({
      path: "src/main.rs",
      line: 42,
    });
    expect(
      parseWorkspaceLinkTarget("file://localhost/mnt/xxx/my%20dir/%E7%AC%94%E8%AE%B0.md#L18C4", "/mnt/xxx", "", true),
    ).toEqual({
      path: "my dir/笔记.md",
      line: 18,
    });
    expect(
      parseWorkspaceLinkTarget("file:///Users/demo/outside.rs:77:3", "/mnt/xxx", "", true),
    ).toEqual({
      path: "/Users/demo/outside.rs",
      line: 77,
    });
    expect(normalizeWorkspacePath("file:///~/notes/a.md", "/mnt/xxx")).toBe("~/notes/a.md");
    expect(parseWorkspaceLinkTarget('"/mnt/xxx/my dir/a.md":18', "/mnt/xxx")).toEqual({
      path: "my dir/a.md",
      line: 18,
    });

    // Relative links inside nested Markdown resolve against baseDir and preserve escapes.
    expect(normalizeWorkspacePath("../src/app.ts", "/mnt/xxx", "docs")).toBe("src/app.ts");
    expect(normalizeWorkspacePath("../outside.txt", "/mnt/xxx", "")).toBe("../outside.txt");
  });

  test("sidebarFilter, pinnedSessions, and openNewAcpModal track workspace targeting", () => {
    const store = useAppStore.getState();
    store.setSidebarFilter("active");
    expect(useAppStore.getState().sidebarFilter).toBe("active");
    store.setSidebarFilter("pinned");
    expect(useAppStore.getState().sidebarFilter).toBe("pinned");
    store.setSidebarFilter("all");
    expect(useAppStore.getState().sidebarFilter).toBe("all");

    store.openNewAcpModal("/mnt/project-a");
    expect(useAppStore.getState().activeModal).toBe("new-acp");
    expect(useAppStore.getState().newAcpWorkspace).toBe("/mnt/project-a");

    store.setActiveModal(null);
    expect(useAppStore.getState().activeModal).toBeNull();
    expect(useAppStore.getState().newAcpWorkspace).toBeNull();
  });

  test("nativeBrowserSuspendCount, nativeBrowserState, and pendingComposerAttaches queue behave atomically", () => {
    const store = useAppStore.getState();

    // Suspend / resume pairing and clamp at 0
    expect(useAppStore.getState().nativeBrowserSuspendCount).toBe(0);
    store.resumeNativeBrowser();
    expect(useAppStore.getState().nativeBrowserSuspendCount).toBe(0);
    store.suspendNativeBrowser();
    store.suspendNativeBrowser();
    expect(useAppStore.getState().nativeBrowserSuspendCount).toBe(2);
    store.resumeNativeBrowser();
    expect(useAppStore.getState().nativeBrowserSuspendCount).toBe(1);
    store.resumeNativeBrowser();
    expect(useAppStore.getState().nativeBrowserSuspendCount).toBe(0);

    // nativeBrowserState updates in store
    store.setNativeBrowserState({
      visible: true,
      url: "http://127.0.0.1:3000",
      title: "App",
      loading: false,
      canGoBack: false,
      canGoForward: false,
      errorCount: 2,
    });
    expect(useAppStore.getState().nativeBrowserState?.errorCount).toBe(2);

    // enqueueComposerAttach / consumeComposerAttachesFor atomic filtering
    store.enqueueComposerAttach({ sessionId: "s1", text: "for s1" });
    store.enqueueComposerAttach({ sessionId: "s2", text: "for s2" });
    store.enqueueComposerAttach({ text: "for any" });

    const s1Items = store.consumeComposerAttachesFor("s1");
    expect(s1Items.map((x) => x.text)).toEqual(["for s1", "for any"]);
    expect(useAppStore.getState().pendingComposerAttaches.map((x) => x.text)).toEqual(["for s2"]);

    const s1SecondConsume = store.consumeComposerAttachesFor("s1");
    expect(s1SecondConsume).toHaveLength(0);

    const s2Items = store.consumeComposerAttachesFor("s2");
    expect(s2Items.map((x) => x.text)).toEqual(["for s2"]);
    expect(useAppStore.getState().pendingComposerAttaches).toHaveLength(0);

    // enqueueComposerAttach keeps at most 10 newest entries
    for (let i = 1; i <= 12; i += 1) {
      store.enqueueComposerAttach({ sessionId: "s-cap", text: `item-${i}` });
    }
    expect(useAppStore.getState().pendingComposerAttaches.map((x) => x.text)).toEqual([
      "item-3",
      "item-4",
      "item-5",
      "item-6",
      "item-7",
      "item-8",
      "item-9",
      "item-10",
      "item-11",
      "item-12",
    ]);
    store.consumeComposerAttachesFor("s-cap");

    // closeTab and closeTabsMatching prune pendingComposerAttaches for closed sessions
    store.selectSession("tab-a");
    store.selectSession("tab-b");
    store.selectSession("tab-c");
    store.enqueueComposerAttach({ sessionId: "tab-a", text: "keep-a" });
    store.enqueueComposerAttach({ sessionId: "tab-b", text: "drop-b" });
    store.enqueueComposerAttach({ sessionId: "tab-c", text: "drop-c" });
    store.enqueueComposerAttach({ text: "keep-global" });

    store.closeTab("tab-b");
    expect(useAppStore.getState().pendingComposerAttaches.map((x) => x.text)).toEqual([
      "keep-a",
      "drop-c",
      "keep-global",
    ]);

    store.closeUnpinnedTabs(["session:tab-c"], "session:tab-a");
    expect(useAppStore.getState().pendingComposerAttaches.map((x) => x.text)).toEqual([
      "keep-a",
      "keep-global",
    ]);
    store.consumeComposerAttachesFor("tab-a");
    store.closeTab("tab-a");
  });

  test("selectSession atomically records sessionWorkspaces and setSessionWorkspace deduplicates updates", () => {
    const store = useAppStore.getState();

    // selectSession with workspace writes sessionWorkspaces atomically in the same update
    store.selectSession("ws-s1", { workspace: "  /repo/worktree-1  " });
    const afterSelect = useAppStore.getState();
    expect(afterSelect.activeSessionId).toBe("ws-s1");
    expect(afterSelect.sessionWorkspaces["ws-s1"]).toBe("/repo/worktree-1");

    // Empty/whitespace workspace or identical value is a no-op (reference identity preserved)
    const prevMap = useAppStore.getState().sessionWorkspaces;
    store.setSessionWorkspace("ws-s1", "/repo/worktree-1");
    expect(useAppStore.getState().sessionWorkspaces).toBe(prevMap);
    store.setSessionWorkspace("ws-s1", "   ");
    expect(useAppStore.getState().sessionWorkspaces).toBe(prevMap);
    store.setSessionWorkspace("ws-s2", null);
    expect(useAppStore.getState().sessionWorkspaces).toBe(prevMap);

    // Updating to a new workspace creates a new map entry
    store.setSessionWorkspace("ws-s2", "/repo/worktree-2");
    const afterSecond = useAppStore.getState().sessionWorkspaces;
    expect(afterSecond).not.toBe(prevMap);
    expect(afterSecond["ws-s2"]).toBe("/repo/worktree-2");

    // Batch setSessionWorkspaces skips unchanged entries and applies only deltas
    store.setSessionWorkspaces([
      { sessionId: "ws-s1", workspace: "/repo/worktree-1" },
      { sessionId: "ws-s2", workspace: "/repo/worktree-2" },
      { sessionId: "ws-s3", workspace: "" },
    ]);
    expect(useAppStore.getState().sessionWorkspaces).toBe(afterSecond);

    store.setSessionWorkspaces([
      { sessionId: "ws-s1", workspace: "/repo/worktree-1" },
      { sessionId: "ws-s3", workspace: "/repo/worktree-3" },
    ]);
    expect(useAppStore.getState().sessionWorkspaces["ws-s3"]).toBe("/repo/worktree-3");
    store.closeTab("ws-s1");
  });

  test("computeCommittedBytesForTurn prevents duplicate committed text after session switch or reload", () => {
    const sid = "test-switch-no-dup";
    const store = useAppStore.getState();
    store.ensureSession(sid);

    const events = [
      {
        seq: 1,
        cursor: 1,
        at: "2026-12-22T10:00:00Z",
        turn_id: "t-old",
        kind: "model_output",
        payload: [{ type: "message", content: [{ type: "output_text", text: "ignored-old" }] }],
      },
      {
        seq: 2,
        cursor: 2,
        at: "2026-12-22T10:01:00Z",
        turn_id: "t-cur",
        kind: "model_output",
        payload: [
          {
            type: "message",
            content: [{ type: "output_text", text: "你好，" }],
            reasoning_content: ["先想"],
          },
          {
            type: "function_call",
            call_id: "c1",
            name: "execute",
            arguments: "{}",
          },
        ],
      },
      {
        seq: 3,
        cursor: 3,
        at: "2026-12-22T10:01:05Z",
        turn_id: "t-cur",
        kind: "model_output",
        payload: [
          {
            type: "message",
            content: [{ type: "output_text", text: "step1-" }],
            reasoning_content: ["再想"],
          },
        ],
      },
    ];

    const computed = computeCommittedBytesForTurn(events, "t-cur");
    expect(computed).toEqual({
      textBytes: new TextEncoder().encode("你好，step1-").length,
      reasoningBytes: new TextEncoder().encode("先想再想").length,
    });
    expect(computeCommittedBytesForTurn(events, null)).toEqual({
      textBytes: 0,
      reasoningBytes: 0,
    });

    // Simulate opening the running session from historyPage (turnId is initially null).
    store.prependHistoryPage(sid, events, false);
    expect(useAppStore.getState().sessions[sid].turnId).toBeNull();

    store.applySessionState(sid, {
      busy: true,
      turn_id: "t-cur",
      progress: {
        turn_id: "t-cur",
        started_at: 1,
        phase_started_at: 1,
        phase: "generating",
        calls: 1,
        text: "你好，step1-继续输出",
        reasoning: "先想再想下一步",
      },
    });

    const live = useAppStore.getState().sessions[sid];
    expect(live.committedTextBytes).toBe(computed.textBytes);
    expect(live.committedReasoningBytes).toBe(computed.reasoningBytes);
    expect(live.streamText).toBe("继续输出");
    expect(live.streamReasoning).toBe("下一步");

    // Non-streaming model_output event in applySessionEvent also computes committed floor.
    const sid2 = "test-model-output-floor";
    store.ensureSession(sid2);
    store.applySessionEvent(sid2, {
      seq: 1,
      cursor: 1,
      at: "2026-12-22T10:02:00Z",
      turn_id: "t-nonstream",
      kind: "model_output",
      payload: [
        {
          type: "message",
          content: [{ type: "output_text", text: "已提交" }],
          reasoning_content: ["推理"],
        },
      ],
    });
    expect(useAppStore.getState().sessions[sid2].committedTextBytes).toBe(
      new TextEncoder().encode("已提交").length,
    );
    expect(useAppStore.getState().sessions[sid2].committedReasoningBytes).toBe(
      new TextEncoder().encode("推理").length,
    );

    store.removeSessionUiState(sid, { purge: true });
    store.removeSessionUiState(sid2, { purge: true });
  });

  test("pruneDeletedSessions cleans tabs, MRU, splitSecondary, activeSessionId, sessions, workspaces and attaches", () => {
    const store = useAppStore.getState();
    store.selectSession("keep-1", { workspace: "/repo/a" });
    store.selectSession("del-bg", { workspace: "/repo/a" });
    store.selectSession("del-active", { workspace: "/repo/b" });

    store.togglePinTab(sessionTabKey("keep-1"));
    store.togglePinTab(sessionTabKey("del-bg"));
    store.togglePinTab(terminalTabKey("term-keep"));
    store.setSplitSecondary({ kind: "session", targetId: "del-bg", title: "Deleted" });
    store.enqueueComposerAttach({ sessionId: "keep-1", text: "keep" });
    store.enqueueComposerAttach({ sessionId: "del-bg", text: "drop" });
    store.enqueueComposerAttach({ text: "global" });

    store.pruneDeletedSessions(new Set(["keep-1"]));

    const after = useAppStore.getState();
    expect(after.openTabs).toContain("keep-1");
    expect(after.openTabs).not.toContain("del-bg");
    expect(after.openTabs).not.toContain("del-active");
    expect(after.pinnedTabs).toContain(sessionTabKey("keep-1"));
    expect(after.pinnedTabs).toContain(terminalTabKey("term-keep"));
    expect(after.pinnedTabs).not.toContain(sessionTabKey("del-bg"));
    expect(after.tabMru).not.toContain(sessionTabKey("del-bg"));
    expect(after.tabMru).not.toContain(sessionTabKey("del-active"));
    expect(after.splitSecondary).toBeNull();
    expect(after.activeSessionId).toBe(after.openTabs[0] ?? null);
    expect(after.sessions["del-bg"]).toBeUndefined();
    expect(after.sessions["del-active"]).toBeUndefined();
    expect(after.sessionWorkspaces["del-bg"]).toBeUndefined();
    expect(after.sessionWorkspaces["del-active"]).toBeUndefined();
    expect(after.sessionWorkspaces["keep-1"]).toBe("/repo/a");
    expect(after.pendingComposerAttaches.map((x) => x.text)).toEqual(["keep", "global"]);

    store.consumeComposerAttachesFor("keep-1");
    store.removeSessionUiState("keep-1", { purge: true });
    if (useAppStore.getState().pinnedTabs.includes(terminalTabKey("term-keep"))) {
      store.togglePinTab(terminalTabKey("term-keep"));
    }
  });

  test("removeSessionUiState closes tab/split and purges all state when opts.purge is true", () => {
    const store = useAppStore.getState();
    store.selectSession("rm-1", { workspace: "/repo/rm" });
    store.selectSession("rm-keep", { workspace: "/repo/rm" });
    store.togglePinnedSession("rm-1");
    store.setSessionTagsFor("rm-1", ["bug", "urgent"]);
    store.setSplitSecondary({ kind: "session", targetId: "rm-1" });
    store.enqueueComposerAttach({ sessionId: "rm-1", text: "rm-attach" });
    store.upsertDecision({
      decision_id: "dec-rm-1",
      session_id: "rm-1",
      kind: "write",
      summary: "rm",
      seq: 1,
      raw: {},
    });
    store.upsertDecision({
      decision_id: "dec-keep",
      session_id: "rm-keep",
      kind: "write",
      summary: "keep",
      seq: 2,
      raw: {},
    });

    // Without purge: closes tab & split, but preserves session/workspace/pinned/tags/decisions.
    store.removeSessionUiState("rm-1");
    let cur = useAppStore.getState();
    expect(cur.openTabs).not.toContain("rm-1");
    expect(cur.splitSecondary).toBeNull();
    expect(cur.sessions["rm-1"]).toBeDefined();
    expect(cur.sessionWorkspaces["rm-1"]).toBe("/repo/rm");
    expect(cur.pinnedSessions).toContain("rm-1");
    expect(cur.sessionTags["rm-1"]).toEqual(["bug", "urgent"]);
    expect(cur.decisions[decisionKey("rm-1", "dec-rm-1")]).toBeDefined();

    // With purge: wipes all session-specific UI state while leaving other sessions intact.
    store.setSplitSecondary({ kind: "session", targetId: "rm-1" });
    store.removeSessionUiState("rm-1", { purge: true });
    cur = useAppStore.getState();
    expect(cur.splitSecondary).toBeNull();
    expect(cur.sessions["rm-1"]).toBeUndefined();
    expect(cur.sessionWorkspaces["rm-1"]).toBeUndefined();
    expect(cur.pinnedSessions).not.toContain("rm-1");
    expect(cur.sessionTags["rm-1"]).toBeUndefined();
    expect(cur.decisions[decisionKey("rm-1", "dec-rm-1")]).toBeUndefined();
    expect(cur.decisions[decisionKey("rm-keep", "dec-keep")]).toBeDefined();
    expect(cur.pendingComposerAttaches.some((x) => x.sessionId === "rm-1")).toBe(false);

    store.removeDecision("rm-keep", "dec-keep");
    store.removeSessionUiState("rm-keep", { purge: true });
  });

  test("replaceSessionWorkspacePath updates matching sessionWorkspaces and selectedWorkspace", () => {
    const store = useAppStore.getState();
    store.setSessionWorkspaces([
      { sessionId: "ws-r1", workspace: "/repo/wt-old" },
      { sessionId: "ws-r2", workspace: "/repo/wt-old" },
      { sessionId: "ws-r3", workspace: "/repo/other" },
    ]);
    store.setSelectedWorkspace("/repo/wt-old");

    store.replaceSessionWorkspacePath("/repo/wt-old", "/repo/wt-new");

    const cur = useAppStore.getState();
    expect(cur.sessionWorkspaces["ws-r1"]).toBe("/repo/wt-new");
    expect(cur.sessionWorkspaces["ws-r2"]).toBe("/repo/wt-new");
    expect(cur.sessionWorkspaces["ws-r3"]).toBe("/repo/other");
    expect(cur.selectedWorkspace).toBe("/repo/wt-new");

    // Replacing an unselected path leaves selectedWorkspace intact.
    store.replaceSessionWorkspacePath("/repo/other", "/repo/other-2");
    expect(useAppStore.getState().sessionWorkspaces["ws-r3"]).toBe("/repo/other-2");
    expect(useAppStore.getState().selectedWorkspace).toBe("/repo/wt-new");

    store.setSelectedWorkspace(null);
    store.removeSessionUiState("ws-r1", { purge: true });
    store.removeSessionUiState("ws-r2", { purge: true });
    store.removeSessionUiState("ws-r3", { purge: true });
  });

  test("a send consumes only the original draft before a handoff, never a typed revision", () => {
    const sid = "in-flight-handoff";
    const store = useAppStore.getState();
    const draft = () => useAppStore.getState().drafts[sid];
    const source = { sessionId: "chat", seq: 7, title: "task" };
    store.setDraftText(sid, "fix");
    store.setComposerSubmitting(sid, true);
    store.appendToDraft(sid, "next", source);
    store.appendToDraft(sid, "more");
    store.consumeSubmittedDraft(sid, { text: "fix" });
    store.setComposerSubmitting(sid, false);
    expect(draft().text).toBe("next\nmore");
    expect(draft().source).toEqual(source);

    store.setComposerSubmitting(sid, true);
    store.setDraftText(sid, "next\nmore details");
    store.consumeSubmittedDraft(sid, { text: "next\nmore" });
    store.setComposerSubmitting(sid, false);
    expect(draft().text).toBe("next\nmore details");
    expect(draft().source).toEqual(source);
    store.clearDraft(sid);
  });

  test("consumeSubmittedDraft clears only submitted snapshot items and preserves concurrent edits", () => {
    const sid = "test-consume-draft";
    const store = useAppStore.getState();
    const img1 = { mime: "image/png", data: "aaa", name: "1.png", previewUrl: "blob:1" };
    const img2 = { mime: "image/png", data: "bbb", name: "2.png", previewUrl: "blob:2" };
    const img2Dup = { mime: "image/png", data: "bbb", name: "2.png", previewUrl: "blob:3" };

    store.setDraftText(sid, "first message");
    store.addDraftImage(sid, img1);
    store.addDraftImage(sid, img2);
    store.addDraftFile(sid, {
      id: "f1",
      name: "a.txt",
      size: 10,
      mime: "text/plain",
      path: "/tmp/a.txt",
    });
    store.addDraftComment(sid, {
      id: "c1",
      quote: "q1",
      comment: "fix1",
      createdAt: 1,
    });

    const snapshot = {
      text: "first message",
      images: [img1, img2],
      fileIds: new Set(["f1"]),
      commentIds: new Set(["c1"]),
    };

    // Simulate user continuing to type and attach new items while previous send is in-flight.
    store.setDraftText(sid, "second message while sending");
    store.addDraftImage(sid, img2Dup);
    store.addDraftFile(sid, {
      id: "f2",
      name: "b.txt",
      size: 20,
      mime: "text/plain",
      path: "/tmp/b.txt",
    });
    store.addDraftComment(sid, {
      id: "c2",
      quote: "q2",
      comment: "fix2",
      createdAt: 2,
    });

    store.consumeSubmittedDraft(sid, snapshot);

    const draftAfterConcurrentEdit = useAppStore.getState().drafts[sid];
    expect(draftAfterConcurrentEdit.text).toBe("second message while sending");
    expect(draftAfterConcurrentEdit.images).toHaveLength(1);
    expect(draftAfterConcurrentEdit.images[0]).toBe(img2Dup);
    expect(draftAfterConcurrentEdit.files?.map((f) => f.id)).toEqual(["f2"]);
    expect(draftAfterConcurrentEdit.comments?.map((c) => c.id)).toEqual(["c2"]);

    // When text was not changed during send, consumeSubmittedDraft clears text too.
    store.consumeSubmittedDraft(sid, {
      text: "second message while sending",
      images: [img2Dup],
      fileIds: new Set(["f2"]),
      commentIds: new Set(["c2"]),
    });
    const draftAfterIdleSend = useAppStore.getState().drafts[sid];
    expect(draftAfterIdleSend.text).toBe("");
    expect(draftAfterIdleSend.images).toHaveLength(0);
    expect(draftAfterIdleSend.files).toHaveLength(0);
    expect(draftAfterIdleSend.comments).toHaveLength(0);
  });

  test("applySessionState honors server committed_text and committed_reasoning offsets after paginated reload", () => {
    const sid = "test-server-committed-offsets";
    const store = useAppStore.getState();
    store.ensureSession(sid);

    // Simulate reload after >120 events where earlier model_output events are outside the loaded page.
    store.prependHistoryPage(
      sid,
      [
        {
          seq: 121,
          cursor: 121,
          at: "2026-12-23T01:00:00Z",
          turn_id: "t-long",
          kind: "execution_finished",
          payload: { ok: true },
        },
      ],
      true,
    );

    store.applySessionState(sid, {
      busy: true,
      turn_id: "t-long",
      committed_text: 9,
      committed_reasoning: 6,
      progress: {
        turn_id: "t-long",
        started_at: 1,
        phase_started_at: 1,
        phase: "generating",
        calls: 45,
        text: "前文已输出-流式新增",
        reasoning: "思考一-思考二",
      },
    });

    const cur = useAppStore.getState().sessions[sid];
    expect(cur.committedTextBytes).toBe(9);
    expect(cur.committedReasoningBytes).toBe(6);
    // "前文已" is 9 UTF-8 bytes, "思考" is 6 UTF-8 bytes.
    expect(cur.streamText).toBe("输出-流式新增");
    expect(cur.streamReasoning).toBe("一-思考二");

    store.removeSessionUiState(sid, { purge: true });
  });

  test("executeSlashOrBang treats absolute paths as normal messages and supports side discussions on ACP sessions", async () => {
    let btwStarted = false;
    const baseCtx = {
      sessionId: "test-slash-sid",
      workspace: "/repo",
      busy: false,
      turnId: null,
      isAcp: true,
      onStartBtw: () => {
        btwStarted = true;
      },
      onRefreshSession: () => {},
    };

    const absPathHandled = await executeSlashOrBang(
      "/Users/dengqi/Source/langs/rust/praxis/src/agent.rs 为什么报错",
      baseCtx,
    );
    expect(absPathHandled).toBe(false);

    const singlePathHandled = await executeSlashOrBang("/mnt/data/a.txt", baseCtx);
    expect(singlePathHandled).toBe(false);

    let keptDraft = false;
    const unknownHandled = await executeSlashOrBang("/unknowncmd arg", {
      ...baseCtx,
      onKeepDraft: () => {
        keptDraft = true;
      },
    });
    expect(unknownHandled).toBe(true);
    expect(keptDraft).toBe(true);

    const acpBtwBare = await executeSlashOrBang("/btw", baseCtx);
    expect(acpBtwBare).toBe(true);
    expect(useAppStore.getState().sessions["test-slash-sid"]?.btw.open).toBe(true);

    const acpBtwQuestion = await executeSlashOrBang("/btw explain this", baseCtx);
    expect(acpBtwQuestion).toBe(true);
    expect(btwStarted).toBe(true);
  });

  test("pendingImageAddsBySession isolates counts per sessionId and deletes keys on zero", () => {
    const sidA = "test-img-pending-a";
    const sidB = "test-img-pending-b";
    const store = useAppStore.getState();

    store.beginPendingImageAdd(sidA);
    store.beginPendingImageAdd(sidA);
    store.beginPendingImageAdd(sidB);

    expect(useAppStore.getState().pendingImageAddsBySession[sidA]).toBe(2);
    expect(useAppStore.getState().pendingImageAddsBySession[sidB]).toBe(1);

    store.endPendingImageAdd(sidA);
    expect(useAppStore.getState().pendingImageAddsBySession[sidA]).toBe(1);
    expect(useAppStore.getState().pendingImageAddsBySession[sidB]).toBe(1);

    store.endPendingImageAdd(sidA);
    expect(useAppStore.getState().pendingImageAddsBySession[sidA]).toBeUndefined();
    expect(sidA in useAppStore.getState().pendingImageAddsBySession).toBe(false);
    expect(useAppStore.getState().pendingImageAddsBySession[sidB]).toBe(1);

    store.endPendingImageAdd(sidB);
    expect(sidB in useAppStore.getState().pendingImageAddsBySession).toBe(false);

    // Extra decrement on missing key stays clean and does not create negative counts.
    store.endPendingImageAdd(sidB);
    expect(sidB in useAppStore.getState().pendingImageAddsBySession).toBe(false);
  });

  test("openForumPost sets pendingForumTarget and switches to forum view, clearPendingForumTarget resets it", () => {
    const store = useAppStore.getState();
    store.setViewMode("chat");
    expect(useAppStore.getState().pendingForumTarget).toBeNull();

    store.openForumPost("post-123", "reply-456");
    expect(useAppStore.getState().viewMode).toBe("forum");
    expect(useAppStore.getState().activeForumPostId).toBe("post-123");
    expect(useAppStore.getState().pendingForumTarget).toEqual({
      postId: "post-123",
      replyId: "reply-456",
    });

    store.clearPendingForumTarget();
    expect(useAppStore.getState().pendingForumTarget).toBeNull();

    store.openForumPost("post-789");
    expect(useAppStore.getState().pendingForumTarget).toEqual({
      postId: "post-789",
      replyId: undefined,
    });
    store.clearPendingForumTarget();
  });

  test("resolveInitialActiveTabs restores most recently active session or terminal tab from tabMru", () => {
    const terms = [{ id: "term-1", title: "zsh", workspace: "/repo/a" }];

    // Restores most recently active session instead of always picking openTabs[0]
    expect(
      resolveInitialActiveTabs(["s1", "s2", "s3"], terms, [
        sessionTabKey("s3"),
        sessionTabKey("s1"),
      ]),
    ).toEqual({ activeSessionId: "s3", activeTerminalTabId: null });

    // Restores active terminal tab while keeping fallback session from MRU
    expect(
      resolveInitialActiveTabs(["s1", "s2"], terms, [
        terminalTabKey("term-1"),
        sessionTabKey("s2"),
        sessionTabKey("s1"),
      ]),
    ).toEqual({ activeSessionId: "s2", activeTerminalTabId: "term-1" });

    // Skips stale MRU keys and falls back to the latest open tab
    expect(
      resolveInitialActiveTabs(["s1", "s2"], [], [sessionTabKey("deleted")]),
    ).toEqual({ activeSessionId: "s2", activeTerminalTabId: null });
  });

  test("pruneTerminalTabs keeps active chat tab and falls back via MRU when active terminal dies", () => {
    const store = useAppStore.getState();
    store.openTerminalTab({ id: "prune-dead", title: "zsh", workspace: "/repo/a" });
    store.openTerminalTab({ id: "prune-live", title: "zsh", workspace: "/repo/a" });
    store.selectSession("prune-chat", { workspace: "/repo/a" });

    // Pruning a dead background terminal while viewing a chat tab must not hijack focus to a live terminal.
    store.pruneTerminalTabs(new Set(["prune-live"]));
    expect(useAppStore.getState().activeSessionId).toBe("prune-chat");
    expect(useAppStore.getState().activeTerminalTabId).toBeNull();

    // Switching to a terminal tab and pruning it must fall back to the previous MRU chat tab.
    store.selectTerminalTab("prune-live");
    expect(useAppStore.getState().activeTerminalTabId).toBe("prune-live");
    store.pruneTerminalTabs(new Set());
    expect(useAppStore.getState().activeTerminalTabId).toBeNull();
    expect(useAppStore.getState().activeSessionId).toBe("prune-chat");

    store.removeSessionUiState("prune-chat", { purge: true });
  });

  for (const action of ["close", "delete", "prune"] as const) {
    test(`${action} active chat restores the previous terminal and preserves the background chat`, () => {
      const store = useAppStore.getState();
      store.selectSession("older");
      store.openTerminalTab({ id: "shell", title: "zsh", workspace: "/repo" });
      store.selectSession("latest");
      if (action === "close") store.closeTab("latest");
      if (action === "delete") store.removeSessionUiState("latest", { purge: true });
      if (action === "prune") store.pruneDeletedSessions(new Set(["older"]));
      expect(useAppStore.getState().activeTerminalTabId).toBe("shell");
      expect(useAppStore.getState().activeSessionId).toBe("older");
      store.closeTab("older");
      expect(useAppStore.getState().activeTerminalTabId).toBe("shell");
      expect(useAppStore.getState().activeSessionId).toBeNull();
      store.closeTerminalTab("shell");
    });
  }

  test("closing tabs to the right persists the newly focused pivot ahead of pinned tabs", () => {
    const store = useAppStore.getState();
    const pivot = sessionTabKey("pivot");
    const pinned = terminalTabKey("pinned");
    store.selectSession("pivot");
    store.openTerminalTab({ id: "pinned", title: "sh", workspace: "/repo" });
    store.togglePinTab(pinned);
    store.selectSession("right");
    store.closeUnpinnedTabs([pinned, pivot, sessionTabKey("right")], pivot);
    expect(useAppStore.getState().tabMru[0]).toBe(pivot);
    store.closeTerminalTab("pinned");
    store.closeTab("pivot");
  });

  test("returning to chat from a terminal restores the chat in MRU", () => {
    const store = useAppStore.getState();
    store.selectSession("return-chat");
    store.openTerminalTab({ id: "return-term", title: "sh", workspace: "/repo" });
    store.setViewMode("chat");
    expect(useAppStore.getState().tabMru[0]).toBe(sessionTabKey("return-chat"));
    store.closeTerminalTab("return-term");
    store.closeTab("return-chat");
  });

  test("closeTerminalTab returns to the previous MRU chat or terminal tab", () => {
    const store = useAppStore.getState();
    store.openTerminalTab({ id: "close-term-1", title: "zsh", workspace: "/repo/a" });
    store.selectSession("close-chat-1", { workspace: "/repo/a" });
    store.openTerminalTab({ id: "close-term-2", title: "zsh", workspace: "/repo/a" });

    // Closing close-term-2 should return to close-chat-1 (top MRU), not blindly jump to close-term-1.
    store.closeTerminalTab("close-term-2");
    expect(useAppStore.getState().activeTerminalTabId).toBeNull();
    expect(useAppStore.getState().activeSessionId).toBe("close-chat-1");

    // Switching back to close-term-1 and closing it also returns to close-chat-1.
    store.selectTerminalTab("close-term-1");
    store.closeTerminalTab("close-term-1");
    expect(useAppStore.getState().activeTerminalTabId).toBeNull();
    expect(useAppStore.getState().activeSessionId).toBe("close-chat-1");

    store.removeSessionUiState("close-chat-1", { purge: true });
  });
});

test("MRU switching skips hidden sessions and keeps visible terminal tabs", () => {
  const original = useAppStore.getState();
  try {
    const a = sessionTabKey("a");
    const b = sessionTabKey("b");
    const t = terminalTabKey("t");
    useAppStore.setState({
      openTabs: ["a", "b"],
      activeSessionId: "a",
      activeTerminalTabId: null,
      openTerminalTabs: [{ id: "t", workspace: "/a", title: "shell" }],
      selectedWorkspace: "/a",
      workspaceScopedTabs: true,
      sessionWorkspaces: { a: "/a", b: "/b" },
      tabMru: [a, b, t],
    });
    original.switchMruTab([a]);
    expect(useAppStore.getState().activeSessionId).toBe("a");
    original.switchMruTab([a, t]);
    expect(useAppStore.getState().activeTerminalTabId).toBe("t");
    original.switchMruTab([a, t]);
    expect(useAppStore.getState().activeSessionId).toBe("a");
    expect(useAppStore.getState().selectedWorkspace).toBe("/a");
  } finally {
    useAppStore.setState(original, true);
  }
});

test("a queue edit survives handoff and navigation without changing the dock preference", () => {
  const store = useAppStore.getState();
  const id = "queue-edit";
  const edit = { seq: 4, original: "before", text: "after" };
  store.setViewMode("chat");
  store.setRightDrawerOpen(true);
  store.setDraftText(id, "draft");
  store.setQueueEdit(id, edit);
  store.setViewMode("files");
  store.openRightTab("overview");
  expect(useAppStore.getState().panelOverlay).toBe("right");
  store.setRightDrawerOpen(false);
  store.appendToDraft(id, "handoff");
  store.setViewMode("chat");
  expect(useAppStore.getState().rightDrawerOpen).toBe(true);
  expect(useAppStore.getState().drafts[id]).toMatchObject({ queueEdit: edit, text: "draft\nhandoff" });
  store.setQueueEdit(id, undefined);
  expect(useAppStore.getState().drafts[id].text).toBe("draft\nhandoff");
});


test("duplicate Chat views share the session, not their tab identity",()=>{
 const get=useAppStore.getState; const store=get();
 store.selectSession("source");store.setDraftText("source","keep");store.duplicateTab("source");
 const view=activeChatTab(get())!;
 expect(view).not.toBe("source");expect(get().activeSessionId).toBe("source");
 store.closeChatView("source");expect(activeChatTab(get())).toBe(view);
 expect(get().drafts.source.text).toBe("keep");
 store.selectSession("other");store.selectSession("source");expect(activeChatTab(get())).toBe(view);
 store.duplicateTab("source");store.closeTab("source");expect(get().openTabs.some(id=>id.startsWith("source"))).toBe(false);
});

test("mixed tab order survives reload without moving hidden tabs, focus or another host", () => {
  const storage = memoryStorage();
  const create = (source = storage) => createAppStore({ storage: source, uploads: new UploadTable() });
  const host = create();
  const other = create(memoryStorage());
  const a = sessionTabKey("a"), b = sessionTabKey("b"), hidden = sessionTabKey("hidden");
  const term = terminalTabKey("sh");
  const state = host.getState();
  for (const store of [host, other]) {
    const actions = store.getState();
    actions.selectSession("a");
    actions.selectSession("hidden");
    actions.openTerminalTab({ id: "sh", title: "sh", workspace: "/a" });
    actions.selectSession("b");
  }
  state.duplicateTab("a");
  const view = activeChatTab(host.getState())!;
  const copy = sessionTabKey(view);
  expect(host.getState().tabOrder).toEqual([a, copy, hidden, term, b]);
  const mru = host.getState().tabMru;
  state.togglePinTab(a);
  state.moveTab([a, copy, term, b], term, a);
  expect(host.getState().tabOrder[0]).toBe(a);
  state.moveTab([a, copy, term, b], copy, b);
  expect(host.getState().tabOrder).toEqual([a, term, hidden, b, copy]);
  expect(host.getState().tabMru).toBe(mru);
  expect(other.getState().tabOrder).toEqual([a, hidden, term, b]);
  expect(activeChatTab(create().getState())).toBe(view);
  state.replaceTerminalTab("sh", { id: "new", title: "new", workspace: "/a" });
  expect(create().getState().tabOrder).toEqual([a, terminalTabKey("new"), hidden, b, copy]);
  expect(state.closeUnpinnedTabs([a, terminalTabKey("new"), b], copy).closedTerminalIds).toEqual(["new"]);
  expect(create().getState().tabOrder).toEqual([a, hidden, copy]);
  state.closeChatView(view);
  state.pruneDeletedSessions(new Set(["a"]));
  expect(create().getState().tabOrder).toEqual([a]);
});

test("discussion topics isolate hosts and sessions and recover an unfinished question without replaying it", () => {
  const storage = memoryStorage();
  const create = (source = storage) => createAppStore({ storage: source, uploads: new UploadTable() });
  const first = create();
  const actions = first.getState();
  actions.setBtwOpen("one", true, "grill", "initial");
  const id = first.getState().sessions.one.btw.current;
  actions.editTopic("one", { decisions: "keep tabs" });
  actions.switchTopic("one");
  actions.startBtwRequest("one", "pending", "req");
  actions.switchTopic("one", id);
  expect(first.getState().sessions.one.btw.current).not.toBe(id);
  const restored = create();
  const api = restored.getState();
  api.setBtwOpen("one", true);
  const state = () => restored.getState().sessions.one.btw;
  expect(state().requestId).toBeNull();
  expect(state().topics[0].draft).toBe("pending");
  api.switchTopic("one", id);
  expect(state().topics[1].decisions).toBe("keep tabs");
  api.setBtwOpen("two", true);
  expect(restored.getState().sessions.two.btw.topics).toHaveLength(1);
  const other = create(memoryStorage());
  other.getState().setBtwOpen("one", true);
  expect(other.getState().sessions.one.btw.topics[0].decisions).toBe("");
});

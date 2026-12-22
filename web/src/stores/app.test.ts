import { describe, expect, test } from "bun:test";
import { JAPANESE_PALETTES, useAppStore } from "./app";
import { dateDayKey, formatDaySeparator, formatShortTime } from "../utils/time";
import { splitMarkdownBlocks } from "../components/RichMarkdown";
import { normalizeWorkspacePath, parseWorkspaceLinkTarget } from "../utils/workspacePath";

describe("app store session synchronization invariants", () => {
  test("model_retry rollback truncates UTF-8 safely without splitting multibyte chars", () => {
    const sid = "test-retry-utf8";
    const store = useAppStore.getState();
    store.ensureSession(sid);
    store.appendStreamDelta(sid, "你好世界abc", "思考一二");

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
    expect(useAppStore.getState().decisions["dec-1"]?.kind).toBe("acp_permission");

    store.applySessionEvent(sid, {
      seq: 11,
      cursor: 11,
      at: "2026-12-21T16:00:01Z",
      turn_id: "t1",
      kind: "decision_resolved",
      payload: { decision_id: "dec-1", accepted: true },
    });
    expect(useAppStore.getState().decisions["dec-1"]).toBeUndefined();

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
    expect(JAPANESE_PALETTES.length).toBe(6);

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

    store.closeTabsToRight(["session:tab-a", "session:tab-c"], "session:tab-a");
    expect(useAppStore.getState().pendingComposerAttaches.map((x) => x.text)).toEqual([
      "keep-a",
      "keep-global",
    ]);
    store.consumeComposerAttachesFor("tab-a");
    store.closeTab("tab-a");
  });
});

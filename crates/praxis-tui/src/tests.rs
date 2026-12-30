//! The state is driven directly; a vt100 terminal shows what would be on the
//! screen and in the scrollback.

use super::{
    app::App,
    cell::{Cell, Detail, Exec},
    popup::{self, PickerKind, PickerRow},
    state::{Effect, Link, Reply, WorkerConfig},
    term::Term,
    view,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use praxis_store::Event;
use ratatui::{
    Terminal,
    backend::TestBackend,
    layout::{Position, Size},
    text::Line,
};
use serde_json::{Value, json};
use std::{cell::RefCell, io, num::NonZeroU16, rc::Rc};

#[derive(Clone, Default)]
struct Sink(Rc<RefCell<Vec<u8>>>);

impl io::Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Screen {
    term: Term<Sink>,
    sink: Sink,
    parser: vt100::Parser,
}

impl Screen {
    fn new(cols: u16, rows: u16) -> Self {
        let sink = Sink::default();
        Self {
            term: Term::new(sink.clone(), Size::new(cols, rows), 0),
            sink,
            parser: vt100::Parser::new(
                NonZeroU16::new(rows).unwrap(),
                NonZeroU16::new(cols).unwrap(),
                1000,
            ),
        }
    }

    fn paint(&mut self, app: &mut App) {
        view::paint(app, &mut self.term).unwrap();
        let bytes = std::mem::take(&mut *self.sink.0.borrow_mut());
        self.parser.process(&bytes);
    }

    /// The scrollback followed by the screen, one string per row.
    fn text(&mut self) -> Vec<String> {
        let screen = self.parser.screen_mut();
        screen.set_scrollback(usize::MAX);
        let oldest = screen.scrollback();
        let width: u16 = screen.size().1.into();
        let mut rows = Vec::new();
        for offset in (1..=oldest).rev() {
            screen.set_scrollback(offset);
            rows.extend(screen.rows(0, width).next());
        }
        screen.set_scrollback(0);
        rows.extend(screen.rows(0, width));
        rows.into_iter()
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    fn joined(&mut self) -> String {
        self.text().join("\n")
    }
}

fn app() -> App {
    let cfg = WorkerConfig {
        workspace: "/tmp/work".into(),
        state_dir: "/tmp/state".into(),
        tabs_dir: Some("/tmp/state/tui-tabs".into()),
        config_path: "/tmp/config.toml".into(),
        config_explicit: false,
        model: None,
        base_url: None,
        effort: None,
        context_window: 100_000,
        remote: None,
        permissions: crate::config::Permissions::default(),
        new_permissions: None,
        fullscreen: false,
        quick: false,
        theme: crate::config::TuiTheme::Dark,
        images: crate::config::ImageMode::Auto,
        max_width: 120,
    };
    let mut app = App::new(cfg, Some("local/model".into()), None);
    app.session = Some("s1".into());
    app.link = Link::Ready;
    app
}

fn event(seq: i64, turn: &str, kind: &str, payload: Value) -> Event {
    serde_json::from_value(json!({"seq": seq, "turn_id": turn, "kind": kind, "payload": payload}))
        .unwrap()
}

fn delta(app: &mut App, text: &str) {
    let id = app.tabs()[app.active()].id;
    app.find(id).unwrap().delta(text);
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn assistant_cells(app: &App) -> Vec<&str> {
    app.cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_streaming_code_block_is_not_cut() {
    let mut app = app();
    let mut screen = Screen::new(60, 24);
    screen.paint(&mut app);

    delta(&mut app, "Here is the code:\n\n```rust\nfn main() {\n");
    screen.paint(&mut app);
    // The paragraph is closed. The code block is still being written, so it
    // stays in the bottom area and nothing of it is in the scrollback.
    assert_eq!(assistant_cells(&app), ["Here is the code:\n\n"]);
    assert!(app.tail().contains("fn main"));

    delta(&mut app, "    println!(\"hi\");\n}\n```\n\nDone.\n");
    screen.paint(&mut app);
    let cells = assistant_cells(&app);
    assert_eq!(cells.len(), 2);
    assert!(
        cells[1].starts_with("```rust")
            && cells[1].contains("println")
            && cells[1].contains("}\n```")
    );

    app.apply(event(
        4,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{
            "type": "output_text",
            "text": "Here is the code:\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\nDone.\n"
        }]}]),
    ));
    screen.paint(&mut app);
    let text = screen.text();
    let at = |needle: &str| text.iter().position(|row| row.contains(needle)).unwrap();
    assert!(
        at("Here is the code:") < at("fn main")
            && at("fn main") < at("println")
            && at("println") < at("Done.")
    );
    assert_eq!(at("println") - at("fn main"), 1, "{text:#?}");
    assert!(!text.iter().any(|row| row.contains("```")), "{text:#?}");
    insta::assert_snapshot!("streamed_answer", text.join("\n"));
}

#[test]
fn summary_groups_calls_across_thoughts_but_keeps_failures() {
    let mut app = app();
    assert_eq!(app.detail, Detail::Summary);
    app.busy = true;
    let exec = |command: &str, exit: i32| {
        Cell::Exec(Exec::finished(
            "shell",
            command.into(),
            &json!({"output":json!({"exitCode":exit, "output":"failure-tail"}).to_string()}),
        ))
    };
    let mut screen = Screen::new(90, 24);
    app.cells.push(exec("first-command", 0));
    screen.paint(&mut app);
    app.cells.push(Cell::Reasoning("private-thought".into()));
    app.cells.push(exec("second-command", 0));
    app.running.push(super::cell::Running {
        execution_id: "e1".into(),
        output: String::new(),
        code: "third-command".into(),
        language: "shell",
        started: std::time::Instant::now(),
    });
    screen.paint(&mut app);
    let live = screen.joined();
    assert!(live.contains("3 次调用 · 正在执行 Shell"), "{live}");
    assert!(
        !live.contains("first-command")
            && !live.contains("second-command")
            && !live.contains("思考 ·")
    );
    app.running.clear();
    app.cells.push(exec("third-command", 1));
    app.cells.push(exec("last-command", 0));
    app.busy = false;
    screen.paint(&mut app);
    app.cfg.fullscreen = true;
    let full = drawn(&mut app, 90, 24)
        .into_iter()
        .map(|row| row.concat())
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    for text in [screen.joined(), full] {
        let text = text.replace(' ', "");
        assert_eq!(text.matches("次调用").count(), 2, "{text}");
        for part in [
            "2次调用·最近Shell",
            "third-command",
            "failure-tail",
            "1次调用·最近Shell",
        ] {
            assert!(text.contains(part), "{text}");
        }
    }
    for detail in [Detail::Folded, Detail::Light, Detail::Full, Detail::Summary] {
        app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert_eq!(app.detail, detail);
    }
}

#[test]
fn a_running_execution_is_visible_and_its_summary_names_the_output() {
    let mut app = app();
    app.detail = Detail::Folded;
    let mut screen = Screen::new(70, 24);
    app.apply(event(
        1,
        "t1",
        "model_output",
        json!([
            {"type": "message", "role": "assistant",
             "content": [{"type": "output_text", "text": "Let me look."}]},
            {"type": "function_call", "name": "python", "call_id": "c1",
             "arguments": json!({"code": "print('start')\nprint('rows')"}).to_string()},
        ]),
    ));
    app.apply(event(
        2,
        "t1",
        "execution_started",
        json!({"execution_id": "e1", "call_id": "c1"}),
    ));
    app.busy = true;
    screen.paint(&mut app);
    let text = screen.joined();
    // The narration between tool calls is kept, and the program is on screen
    // while it runs.
    assert!(text.contains("Let me look."), "{text}");
    assert!(
        text.contains("Python") && text.contains("print('start')"),
        "{text}"
    );
    assert!(text.contains("执行 Python"), "{text}");

    let output = (1..=30).map(|n| format!("row {n}\n")).collect::<String>();
    app.apply(event(
        3,
        "t1",
        "execution_finished",
        json!({
            "execution_id": "e1", "call_id": "c1", "duration_ms": 1200,
            "output": json!({"exitCode": 0, "outputId": "out-7", "output": output, "truncated": true}).to_string(),
        }),
    ));
    screen.paint(&mut app);
    let text = screen.text();
    let summary = text.iter().position(|row| row.contains("1.2s")).unwrap();
    assert!(text[summary].contains("Python"), "{text:#?}");
    // A success does not repeat its exit code; a failure keeps it.
    assert!(!text.iter().any(|row| row.contains("exit 0")), "{text:#?}");
    assert!(!text.iter().any(|row| row.contains("row ")), "{text:#?}");
    assert!(
        !text.iter().any(|row| row.contains("执行 Python")),
        "no longer running"
    );
    insta::assert_snapshot!("execution_summary", text.join("\n"));
}

#[test]
fn a_failed_execution_keeps_the_tail_of_its_output_when_folded() {
    let mut app = app();
    app.apply(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "function_call", "name": "shell", "call_id": "c1",
                "arguments": json!({"command": "make\nmake test"}).to_string()}]),
    ));
    app.apply(event(
        2,
        "t1",
        "execution_started",
        json!({"execution_id": "e1", "call_id": "c1"}),
    ));
    let output = (1..=6).map(|n| format!("line {n}\n")).collect::<String>();
    app.apply(event(
        3,
        "t1",
        "execution_finished",
        json!({
            "execution_id": "e1", "call_id": "c1", "duration_ms": 10,
            "output": json!({"exitCode": 2, "output": output}).to_string(),
        }),
    ));
    let mut screen = Screen::new(70, 30);
    screen.paint(&mut app);
    let text = screen.joined();
    // The summary level shows a failure in two lines: its header and the
    // reason, which is the last line of the output.
    assert!(text.contains("exit 2") && text.contains("line 6"), "{text}");
    assert!(
        !text.contains("line 3") && !text.contains("line 4") && !text.contains("make test"),
        "{text}"
    );
    // Folded shows the tail of the output again, in the full-screen layout
    // that can redraw a record it already wrote.
    app.cfg.fullscreen = true;
    app.detail = Detail::Folded;
    let full = drawn(&mut app, 70, 30)
        .into_iter()
        .map(|row| row.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        full.contains("line 6") && full.contains("line 4") && !full.contains("line 3"),
        "{full}"
    );
}

#[test]
fn esc_in_a_popup_does_not_cancel_the_turn() {
    let mut app = app();
    app.busy = true;
    app.turn_id = Some("t1".into());
    let row = PickerRow {
        id: "local/model".into(),
        search: "local/model".into(),
        line: Line::raw("local/model"),
        group: None,
    };
    app.show_picker(PickerKind::Models, "模型", vec![row], 0);

    let effects = app.key(key(KeyCode::Esc));
    assert!(effects.is_empty() && app.popups.is_empty());

    // A confirmation is rejected by Esc, and that is all it does.
    app.ask(super::popup::Question::opened(&json!({
        "decision_id": "d1", "kind": "undo", "diff": "- a",
    })));
    let effects = app.key(key(KeyCode::Esc));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Answer { decision, accepted: false, .. })] if decision == "d1"
    ));
    assert!(app.popups.is_empty());

    // With nothing open, the same key cancels the turn.
    let effects = app.key(key(KeyCode::Esc));
    assert!(matches!(effects.as_slice(), [(_, Effect::Cancel { turn, .. })] if turn == "t1"));
}

#[test]
fn pending_messages_are_rebuilt_from_the_history_when_a_session_is_shown() {
    let mut app = app();
    let events = vec![
        event(
            1,
            "t1",
            "user_message",
            json!({"role": "user", "content": "first"}),
        ),
        event(
            2,
            "inbox",
            "inbox_queued",
            json!({"text": "from another terminal"}),
        ),
        event(3, "inbox", "inbox_queued", json!({"text": "dropped"})),
        event(4, "inbox", "inbox_dismissed", json!({"source_seq": 3})),
    ];
    let effects = app.open_tab("s2".into(), (Some("local/model".into()), None), events);
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Attach { session, after: 4, snapshot_only: false })] if session == "s2"
    ));
    assert_eq!(app.pending_count(), 1);

    let mut screen = Screen::new(80, 20);
    app.link = Link::Ready;
    screen.paint(&mut app);
    let text = screen.text();
    assert!(text.iter().any(|row| row.contains("› first")), "{text:#?}");
    assert!(
        text.iter().any(|row| row.contains("#2")
            && row.contains("排队")
            && row.contains("from another terminal")),
        "{text:#?}"
    );
    assert!(text.iter().any(|row| row.contains("1 待交付")), "{text:#?}");
    insta::assert_snapshot!("switched_back_to_pending", text.join("\n"));
}

fn alt(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)
}

/// What the driver does before it paints: after a switch the screen and the
/// scrollback are erased and the records written again.
fn show(screen: &mut Screen, app: &mut App) {
    if app.reflow {
        app.reflow = false;
        let size = screen.term.size();
        screen.term.clear_all(size).unwrap();
        app.printed = 0;
    }
    screen.paint(app);
}

fn history(text: &str, reply: &str) -> Vec<Event> {
    vec![
        event(
            1,
            "t1",
            "user_message",
            json!({"role": "user", "content": text}),
        ),
        event(
            2,
            "t1",
            "model_output",
            json!([{"type": "message", "role": "assistant",
                    "content": [{"type": "output_text", "text": reply}]}]),
        ),
        event(3, "t1", "turn_finished", json!({"text": reply})),
    ]
}

#[test]
fn history_search_keeps_the_picker_and_draft_and_jumps_by_outline_number() {
    let mut app = app();
    app.load(history("question", "answer"));
    app.editor.set("/find needle");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Search(params))] = effects.as_slice() else {
        panic!()
    };
    assert_eq!(params.scope.session_id.as_deref(), Some("s1"));
    app.editor.set("draft");
    let page = |seq, cursor, next| {
        serde_json::from_value(json!({
            "items":[{"project":"/p","session_id":"s1","turn_id":"old","seq":seq,"cursor":cursor,
                "at":"","kind":"question","snippet":"needle"}],
            "next_before":next
        }))
        .unwrap()
    };
    app.search_page(params.clone(), Ok(page(90, 201, Some(201))));
    app.key(key(KeyCode::Down));
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Search(more))] = effects.as_slice() else {
        panic!()
    };
    assert_eq!(more.before, Some(201));
    app.search_page(more.clone(), Ok(page(17, 45, None)));
    let effects = app.key(ctrl('p'));
    let [(_, Effect::ReadHit(hit))] = effects.as_slice() else {
        panic!()
    };
    assert_eq!(hit.seq, 17);
    let original = serde_json::from_value(json!({
        "seq":17,"cursor":45,"turn_id":"old","kind":"user_message",
        "payload":{"content":"original needle"}
    }))
    .unwrap();
    app.show_hit(hit.clone(), Ok(original));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(text.contains("original needle"));
    app.key(key(KeyCode::Esc));
    assert!(
        matches!(app.popups.last(), Some(popup::Popup::Picker(p)) if p.selected == 1 && p.title.contains("needle"))
    );
    app.key(key(KeyCode::Esc));
    assert_eq!(app.editor.expanded(), "draft");

    app.editor.set("/jump #1");
    app.key(key(KeyCode::Enter));
    assert_eq!(app.jump_cell, Some(1));
    assert!(matches!(app.popups.last(), Some(popup::Popup::Pager(_))));
}

#[test]
fn interactive_search_cycles_filters_and_highlights_match_ranges() {
    let mut app = app();
    app.load(history("question", "answer"));
    app.editor.set("/search");
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    let Some(popup::Popup::Picker(p)) = app.popups.last() else {
        panic!("expected search picker");
    };
    assert!(p.title.contains("全部"));
    assert!(p.title.contains("全部类型"));
    assert!(p.title.contains("按时间"));

    // Type query into picker filter, then press Enter on empty rows to search server.
    for ch in "搜索".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Search(params))] = effects.as_slice() else {
        panic!("expected Effect::Search");
    };
    assert_eq!(params.query, "搜索");
    assert!(params.before.is_none());

    // Tab cycles scope: All -> CurrentSession -> CurrentProject -> All.
    let effects = app.key(key(KeyCode::Tab));
    let [(_, Effect::Search(p1))] = effects.as_slice() else {
        panic!("expected scope cycle search");
    };
    assert_eq!(p1.scope.session_id.as_deref(), Some("s1"));
    assert!(p1.scope.project.is_none());

    let effects = app.key(key(KeyCode::Tab));
    let [(_, Effect::Search(p2))] = effects.as_slice() else {
        panic!("expected project scope search");
    };
    assert!(p2.scope.session_id.is_none());
    assert_eq!(
        p2.scope.project.as_deref(),
        Some(app.cfg.workspace.to_string_lossy().as_ref())
    );

    // BackTab cycles kind: All -> question -> answer.
    let effects = app.key(key(KeyCode::BackTab));
    let [(_, Effect::Search(p3))] = effects.as_slice() else {
        panic!("expected kind cycle search");
    };
    assert_eq!(p3.kinds.as_deref(), Some(&["question".to_owned()][..]));

    // Ctrl+S toggles sort: Recent -> Relevance.
    let effects = app.key(ctrl('s'));
    let [(_, Effect::Search(p4))] = effects.as_slice() else {
        panic!("expected sort toggle search");
    };
    assert_eq!(p4.sort, Some(crate::rpc::types::SearchSort::Relevance));

    // Ctrl+R re-searches from filter input and clears filter.
    for ch in "重试".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    let effects = app.key(ctrl('r'));
    let [(_, Effect::Search(p5))] = effects.as_slice() else {
        panic!("expected Ctrl+R search");
    };
    assert_eq!(p5.query, "重试");
    assert_eq!(p5.sort, Some(crate::rpc::types::SearchSort::Relevance));
    assert!(matches!(app.popups.last(), Some(popup::Popup::Picker(p)) if p.filter.is_empty()));

    // Snippet with newline before Chinese term preserves UTF-8 match_ranges offsets.
    let snippet = "第一行\n重试目标";
    let start = snippet.find("重试").unwrap();
    let end = start + "重试".len();
    let result = serde_json::from_value(json!({
        "items":[{
            "project":"/p","session_id":"s1","turn_id":"t1","seq":1,"cursor":10,
            "at":"","kind":"question","snippet":snippet,"match_ranges":[[start, end]]
        }],
        "next_before":null
    }))
    .unwrap();
    app.search_page(p5.clone(), Ok(result));
    let Some(popup::Popup::Picker(p)) = app.popups.last() else {
        panic!("expected search picker");
    };
    let highlighted = p.rows[0]
        .line
        .spans
        .iter()
        .find(|span| span.content == "重试")
        .expect("highlighted span must match exact UTF-8 slice");
    assert_eq!(highlighted.style.fg, Some(super::theme::palette().warn));
    assert!(
        highlighted
            .style
            .add_modifier
            .contains(ratatui::style::Modifier::BOLD)
    );
}

#[test]
fn search_enter_jumps_same_session_and_ctrl_o_or_cross_session_uses_pending_jump() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.load(vec![
        event(1, "t1", "user_message", json!({"content": "first question"})),
        event(2, "t1", "model_output", json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "first answer"}]}])),
        event(3, "t1", "turn_finished", json!({"text": "first answer"})),
        event(4, "t2", "user_message", json!({"content": "second question"})),
        event(5, "t2", "turn_finished", json!({"text": "second answer"})),
        event(6, "t3", "agent_report", json!({"summary": "done", "validation": "ok"})),
        event(7, "t3", "turn_failed", json!({"reason": "boom"})),
        event(8, "t3", "execution_finished", json!({"call_id": "c1", "error": "fail"})),
    ]);
    assert_eq!(app.cell_index_for_seq(1), Some(0));
    assert_eq!(app.cell_index_for_seq(3), Some(1));
    assert_eq!(app.cell_index_for_seq(4), Some(2));
    assert_eq!(app.cell_index_for_seq(5), Some(3));
    assert_eq!(app.cell_index_for_seq(6), Some(4));
    assert_eq!(app.cell_index_for_seq(7), Some(5));
    assert_eq!(app.cell_index_for_seq(8), Some(6));
    assert_eq!(app.cells.len(), app.cell_seqs.len());

    // Same-session Enter jump preserves draft and targets exact cell.
    app.editor.set("/find first");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Search(params))] = effects.as_slice() else {
        panic!();
    };
    app.editor.set("keep draft");
    let same_hit = serde_json::from_value(json!({
        "items":[{
            "project":"/p","session_id":"s1","turn_id":"t1","seq":3,"cursor":300,
            "at":"","kind":"answer","snippet":"first answer"
        }],
        "next_before":null
    }))
    .unwrap();
    app.search_page(params.clone(), Ok(same_hit));
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(app.popups.is_empty());
    assert_eq!(app.jump_cell, Some(1));
    assert_eq!(app.editor.expanded(), "keep draft");
    app.jump_cell = None;

    // Same-session older seq missing from loaded cells sets PendingJump and asks for bounded window.
    app.editor.set("/find old");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Search(old_params))] = effects.as_slice() else {
        panic!();
    };
    let old_hit = serde_json::from_value(json!({
        "items":[{
            "project":"/p","session_id":"s1","turn_id":"t0","seq":0,"cursor":999,
            "at":"","kind":"question","snippet":"old"
        }],
        "next_before":null
    }))
    .unwrap();
    app.search_page(old_params.clone(), Ok(old_hit));
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::LoadHistoryAround {
                session,
                seq: 0,
                before: 40,
                after: 40,
                mode: super::state::HistoryWindowMode::Replace,
            }
        )] if session == "s1"
    ));
    assert_eq!(
        app.pending_jump,
        Some(super::state::PendingJump {
            session_id: "s1".into(),
            seq: 0,
            cursor: 999,
        })
    );
    app.pending_jump = None;

    // Cross-session Enter opens a new tab with snapshot_only Attach + bounded LoadHistoryAround.
    app.editor.set("/search remote");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Search(cross_params))] = effects.as_slice() else {
        panic!();
    };
    app.editor.set("s1 draft");
    let cross_hit = serde_json::from_value(json!({
        "items":[{
            "project":"/p","session_id":"s2","turn_id":"t1","seq":2,"cursor":500,
            "at":"","kind":"answer","snippet":"remote answer"
        }],
        "next_before":null
    }))
    .unwrap();
    app.search_page(cross_params.clone(), Ok(cross_hit));
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            s2_tab_id,
            Effect::Attach {
                session,
                after: 0,
                snapshot_only: true,
            },
        ),
        (
            s2_win_tab_id,
            Effect::LoadHistoryAround {
                session: win_session,
                seq: 2,
                before: 40,
                after: 40,
                mode: super::state::HistoryWindowMode::Replace,
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("expected snapshot attach + bounded window load for s2");
    };
    assert_eq!(session, "s2");
    assert_eq!(win_session, "s2");
    assert_eq!(s2_tab_id, s2_win_tab_id);
    assert_eq!(
        app.pending_jump,
        Some(super::state::PendingJump {
            session_id: "s2".into(),
            seq: 2,
            cursor: 500,
        })
    );
    // Snapshot SubState arriving before HistoryWindowLoaded must not fail pending_jump.
    app.finish_sub_state(*s2_tab_id);
    assert!(app.pending_jump.is_some());
    assert!(app.hint.is_none());
    app.snapshot_pending = false;
    app.apply_history_window(
        super::state::HistoryWindowMode::Replace,
        vec![
            event(1, "t1", "user_message", json!({"content": "q"})),
            event(2, "t1", "turn_finished", json!({"text": "remote answer"})),
        ],
        false,
        false,
    );
    assert!(app.resolve_pending_jump(true));
    assert_eq!(app.jump_cell, Some(1));
    assert!(app.pending_jump.is_none());
    assert!(app.history_window.is_none());

    // Switching back to an already-open tab via Ctrl+O preserves both drafts.
    app.editor.set("s2 draft");
    app.editor.set("/search first");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Search(back_params))] = effects.as_slice() else {
        panic!();
    };
    app.editor.set("s2 draft");
    let back_hit = serde_json::from_value(json!({
        "items":[{
            "project":"/p","session_id":"s1","turn_id":"t1","seq":4,"cursor":400,
            "at":"","kind":"question","snippet":"second question"
        }],
        "next_before":null
    }))
    .unwrap();
    app.search_page(back_params.clone(), Ok(back_hit));
    let effects = app.key(ctrl('o'));
    assert!(effects.is_empty());
    assert_eq!(app.session.as_deref(), Some("s1"));
    assert_eq!(app.jump_cell, Some(2));
    assert_eq!(app.editor.expanded(), "s1 draft");
    assert_eq!(app.tabs()[1].editor.expanded(), "s2 draft");

    // Missing seq after bounded window load shows hint and never confuses cursor with seq.
    app.editor.set("/search ghost");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Search(ghost_params))] = effects.as_slice() else {
        panic!();
    };
    let ghost_hit = serde_json::from_value(json!({
        "items":[{
            "project":"/p","session_id":"s3","turn_id":"t1","seq":50,"cursor":1,
            "at":"","kind":"question","snippet":"ghost"
        }],
        "next_before":null
    }))
    .unwrap();
    app.search_page(ghost_params.clone(), Ok(ghost_hit));
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            _s3_tab_id,
            Effect::Attach {
                session,
                after: 0,
                snapshot_only: true,
            },
        ),
        (
            _s3_win_tab_id,
            Effect::LoadHistoryAround {
                session: win_session,
                seq: 50,
                before: 40,
                after: 40,
                mode: super::state::HistoryWindowMode::Replace,
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("expected snapshot attach + bounded window load for s3");
    };
    assert_eq!(session, "s3");
    assert_eq!(win_session, "s3");
    app.snapshot_pending = false;
    app.apply_history_window(
        super::state::HistoryWindowMode::Replace,
        vec![event(
            1,
            "t1",
            "user_message",
            json!({"content": "only seq 1 matches cursor 1, not seq 50"}),
        )],
        false,
        false,
    );
    app.resolve_pending_jump(true);
    assert!(app.jump_cell.is_none());
    assert!(app.pending_jump.is_none());
    assert_eq!(app.hint.as_deref(), Some("命中事件已无法定位"));
}

#[test]
fn history_window_preserves_cursor_paginates_edges_and_clears_when_complete() {
    let mut app = app();
    app.session = Some("s1".into());
    app.last_seq = 500;
    app.last_cursor = 5000;
    app.pending_jump = Some(super::state::PendingJump {
        session_id: "s1".into(),
        seq: 11,
        cursor: 110,
    });

    let mut e10 = event(10, "t1", "user_message", json!({"content": "q10"}));
    e10.cursor = 100;
    let mut e11 = event(11, "t1", "turn_finished", json!({"text": "a11"}));
    e11.cursor = 110;
    app.apply_history_window(
        super::state::HistoryWindowMode::Replace,
        vec![e10.clone(), e11.clone()],
        true,
        true,
    );
    assert!(app.resolve_pending_jump(true));
    assert_eq!(app.jump_cell, Some(2));
    assert_eq!(app.last_seq, 500);
    assert_eq!(app.last_cursor, 5000);
    assert!(matches!(
        app.cells.first(),
        Some(Cell::Notice(s)) if s == super::state::WINDOW_TOP_NOTICE
    ));
    assert!(matches!(
        app.cells.last(),
        Some(Cell::Notice(s)) if s == super::state::WINDOW_BOTTOM_NOTICE
    ));

    // Live event beyond truncated window advances cursor without splicing into middle.
    let mut live = event(501, "t9", "turn_finished", json!({"text": "live answer"}));
    live.cursor = 5010;
    let cells_before_live = app.cells.len();
    assert!(app.apply(live));
    assert_eq!(app.cells.len(), cells_before_live);
    assert_eq!(app.last_seq, 501);
    assert_eq!(app.last_cursor, 5010);
    assert!(matches!(app.unseen, Some(super::state::Unseen::Done)));

    // Scroll up at top triggers Prepend once; repeat while loading_before is ignored.
    app.timeline.scroll = 0;
    app.timeline.max = 10;
    assert!(matches!(
        app.maybe_load_window_edge(-1),
        Some(Effect::LoadHistoryAround {
            session,
            seq: 10,
            before: super::state::JUMP_WINDOW_HALF,
            after: 0,
            mode: super::state::HistoryWindowMode::Prepend,
        }) if session == "s1"
    ));
    assert!(app.maybe_load_window_edge(-1).is_none());

    // Scroll down at bottom triggers Append once; repeat while loading_after is ignored.
    app.timeline.scroll = 10;
    assert!(matches!(
        app.maybe_load_window_edge(1),
        Some(Effect::LoadHistoryAround {
            session,
            seq: 11,
            before: 0,
            after: super::state::JUMP_WINDOW_HALF,
            mode: super::state::HistoryWindowMode::Append,
        }) if session == "s1"
    ));
    assert!(app.maybe_load_window_edge(1).is_none());

    // Prepend merges older events strictly before first_seq without duplicates, anchoring seq 10.
    let mut e9 = event(9, "t0", "user_message", json!({"content": "q9"}));
    e9.cursor = 90;
    app.apply_history_window(
        super::state::HistoryWindowMode::Prepend,
        vec![e9, e10.clone()],
        false,
        true,
    );
    assert_eq!(app.last_seq, 501);
    assert_eq!(app.last_cursor, 5010);
    assert_eq!(app.jump_cell, app.cell_index_for_seq(10));
    assert_eq!(app.cell_seqs.iter().filter(|s| **s == Some(10)).count(), 1);
    assert!(!matches!(
        app.cells.first(),
        Some(Cell::Notice(s)) if s == super::state::WINDOW_TOP_NOTICE
    ));
    assert!(matches!(
        app.cells.last(),
        Some(Cell::Notice(s)) if s == super::state::WINDOW_BOTTOM_NOTICE
    ));

    // Append merges newer events strictly after last_seq and clears history_window when done.
    let mut e12 = event(12, "t2", "user_message", json!({"content": "q12"}));
    e12.cursor = 120;
    app.apply_history_window(
        super::state::HistoryWindowMode::Append,
        vec![e11.clone(), e12],
        false,
        false,
    );
    assert_eq!(app.last_seq, 501);
    assert_eq!(app.last_cursor, 5010);
    assert_eq!(app.cell_seqs.iter().filter(|s| **s == Some(11)).count(), 1);
    assert!(app.cell_index_for_seq(12).is_some());
    assert!(app.history_window.is_none());
    assert!(!matches!(
        app.cells.last(),
        Some(Cell::Notice(s)) if s == super::state::WINDOW_BOTTOM_NOTICE
    ));
}

#[test]
fn tabs_keep_their_own_draft_and_pending_messages() {
    let mut app = app();
    app.editor.set("draft one");
    app.apply(event(
        1,
        "inbox",
        "inbox_queued",
        json!({"text": "queued one"}),
    ));
    app.open_tab("s2".into(), (Some("local/model".into()), None), Vec::new());
    assert_eq!((app.tabs().len(), app.active()), (2, 1));
    assert!(app.editor.is_blank() && app.pending_count() == 0);
    app.editor.set("draft two");
    app.apply(event(
        1,
        "inbox",
        "inbox_queued",
        json!({"text": "queued two"}),
    ));

    app.key(alt('1'));
    assert_eq!(app.editor.text(), "draft one");
    assert_eq!(app.inbox.len(), 1);
    assert_eq!(app.inbox[0].text, "queued one");
    app.key(alt('2'));
    assert_eq!(app.editor.text(), "draft two");
    assert_eq!(app.inbox[0].text, "queued two");

    // Alt+W closes the shown tab and nothing of the other one.
    app.key(alt('w'));
    assert_eq!((app.tabs().len(), app.session.as_deref()), (1, Some("s1")));
    assert_eq!(app.editor.text(), "draft one");
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

#[test]
fn the_leader_key_picks_a_tab_action_and_esc_cancels_it() {
    let mut app = app();
    app.editor.set("draft one");
    // Ctrl+X n opens a tab.
    app.key(ctrl('x'));
    assert!(app.leader);
    app.key(key(KeyCode::Char('n')));
    assert_eq!((app.tabs().len(), app.active()), (2, 1));
    assert!(!app.leader);
    // Ctrl+X 1 jumps back, Ctrl+Tab and Ctrl+Shift+Tab step.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('1')));
    assert_eq!(app.active(), 0);
    assert_eq!(app.editor.text(), "draft one");
    app.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::CONTROL));
    assert_eq!(app.active(), 1);
    app.key(KeyEvent::new(
        KeyCode::BackTab,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    assert_eq!(app.active(), 0);
    // Ctrl+X e asks for the editor with the draft.
    app.key(ctrl('x'));
    let effects = app.key(key(KeyCode::Char('e')));
    assert!(matches!(&effects[..], [(_, Effect::Edit(text))] if text == "draft one"));
    // Esc cancels, and the key after it is typed as usual.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Esc));
    app.key(key(KeyCode::Char('x')));
    assert_eq!(app.editor.text(), "draft onex");
    // An unknown key cancels and is not typed.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('z')));
    assert_eq!(app.editor.text(), "draft onex");
    // Ctrl+X w closes the shown tab.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('w')));
    assert_eq!(app.tabs().len(), 1);

    // A decision that comes up after Ctrl+X gets its key: n rejects it.
    app.key(ctrl('x'));
    app.ask(super::popup::Question::opened(&json!({
        "decision_id": "d1", "kind": "undo", "diff": "- a",
    })));
    let effects = app.key(key(KeyCode::Char('n')));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::Answer {
                accepted: false,
                ..
            }
        )]
    ));
    assert_eq!(app.tabs().len(), 1);

    // Ctrl+R after Ctrl+X cancels the leader instead of leaving it half-open.
    app.key(ctrl('x'));
    app.key(ctrl('r'));
    app.key(key(KeyCode::Char('n')));
    assert_eq!(app.tabs().len(), 1);
    assert_eq!(app.editor.text(), "n");

    // A click cancels it too.
    app.key(ctrl('x'));
    click(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        Position::new(0, 0),
    );
    app.key(key(KeyCode::Char('n')));
    assert_eq!(app.tabs().len(), 1);
}

#[test]
fn the_leader_hint_is_on_the_status_line_and_fits_a_phone() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.key(ctrl('x'));
    let rows = drawn(&mut app, 60, 20);
    let text: Vec<String> = rows
        .iter()
        .map(|row| row.concat().replace(" ", ""))
        .collect();
    assert!(text.iter().any(|row| row.contains("p会话")), "{text:#?}");
}

#[test]
fn switching_tabs_writes_only_the_records_of_the_target_session() {
    let mut app = app();
    let mut screen = Screen::new(80, 20);
    for event in history("alpha question", "alpha answer") {
        app.apply(event);
    }
    app.open_tab(
        "s2".into(),
        (Some("local/model".into()), None),
        history("beta question", "beta answer"),
    );
    show(&mut screen, &mut app);
    let read = app.visible_read().unwrap();
    assert_eq!((read.session_id.as_str(), read.through_seq), ("s2", 3));
    assert!(app.visible_read().is_none());
    let text = screen.joined();
    assert!(
        text.contains("beta answer") && !text.contains("alpha answer"),
        "{text}"
    );
    assert!(
        text.contains("1 alpha question") && text.contains("2 beta question"),
        "{text}"
    );

    app.key(alt('1'));
    show(&mut screen, &mut app);
    app.cfg.fullscreen = true;
    app.timeline.max = 1;
    app.timeline.scroll = 0;
    assert!(app.visible_read().is_none());
    app.timeline.scroll = 1;
    assert_eq!(app.visible_read().unwrap().session_id, "s1");
    let text = screen.joined();
    assert!(
        text.contains("alpha answer") && !text.contains("beta answer"),
        "{text}"
    );
    assert!(
        !text.contains("› beta") && !text.contains("beta answer"),
        "{text}"
    );
}

#[test]
fn the_board_lists_children_under_their_parent_and_enter_opens_a_tab() {
    use praxis_store::BoardSession;
    let session = |id: &str, parent: Option<&str>, title: &str| BoardSession {
        id: id.into(),
        parent: parent.map(str::to_owned),
        title: title.into(),
        name: None,
        group: None,
        failed: false,
        pending: 0,
        depth: 0,
        unattended: 0,
        limited: false,
        ..Default::default()
    };
    let mut app = app();
    app.key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert!(app.board.is_some());
    let effects = app.board_data(
        vec![
            session("c1", Some("p1"), "child task"),
            session("p1", None, "parent task"),
            session("o1", None, "other task"),
        ],
        vec![("p1".into(), Some("t9".into()))],
    );
    // Nothing follows the selected session yet.
    assert!(matches!(effects.as_slice(), [(_, Effect::Peek(id))] if id == "p1"));

    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 12)).unwrap();
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let rows: Vec<String> = terminal
        .backend()
        .buffer()
        .content()
        .chunks(100)
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect();
    let at = |needle: &str| rows.iter().position(|row| row.contains(needle)).unwrap();
    assert_eq!(at("child task"), at("parent task") + 1, "{rows:#?}");
    assert!(rows[at("child task")].contains("  child task"), "{rows:#?}");
    assert!(
        rows[at("parent task")].replace(' ', "").contains("运行中"),
        "{rows:#?}"
    );

    // The parent is selected: down is its child. Enter has no tab for it yet.
    app.key(key(KeyCode::Down));
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(effects.as_slice(), [(_, Effect::Open(Some(id)))] if id == "c1"));
    app.open_tab("c1".into(), (None, None), history("child work", "done"));
    assert!(app.board.is_none());
    assert_eq!(app.session.as_deref(), Some("c1"));

    // A session that has a tab is switched to.
    app.key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    app.board_data(vec![session("s1", None, "first")], Vec::new());
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert_eq!(app.session.as_deref(), Some("s1"));
}

#[test]
fn the_board_sums_up_what_happened_since_the_session_was_last_seen() {
    let at = |cursor: i64, mut event: Event| {
        event.cursor = cursor;
        event
    };
    let events = vec![
        at(
            10,
            event(1, "t1", "turn_started", json!({"kind": "message"})),
        ),
        at(
            11,
            event(
                2,
                "t1",
                "execution_finished",
                json!({"call_id": "c", "output": "{\"exitCode\":1}"}),
            ),
        ),
        at(
            12,
            event(
                3,
                "t1",
                "turn_finished",
                json!({"text": "all done\n\nlast line"}),
            ),
        ),
        at(20, event(4, "t2", "turn_failed", json!({"reason": "boom"}))),
    ];
    let mut app = app();
    app.caught_up(11);
    app.peek("p9".into(), Default::default(), events);
    let summary = app.catch_up("p9").unwrap();
    // Only what is after the cursor the TUI started at counts.
    assert_eq!((summary.done, summary.failed, summary.programs), (1, 1, 0));
    assert_eq!(summary.last.as_deref(), Some("last line"));
    app.watch(
        "p9",
        None,
        at(21, event(5, "t3", "turn_finished", json!({}))),
    );
    assert!(app.news("p9"));
    app.key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    app.board_data(
        vec![praxis_store::BoardSession {
            id: "p9".into(),
            parent: None,
            title: "nine".into(),
            name: None,
            group: None,
            failed: false,
            pending: 0,
            depth: 0,
            unattended: 0,
            limited: false,
            ..Default::default()
        }],
        Vec::new(),
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 12)).unwrap();
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let screen: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .filter(|symbol| *symbol != " ")
        .collect();
    assert!(
        screen.contains("●新") && screen.contains("自上次查看"),
        "{screen}"
    );
    assert!(screen.contains("›lastline"), "{screen}");
    // Looking at the preview and leaving it is seeing it.
    app.key(key(KeyCode::Esc));
    assert!(!app.news("p9"));
}

#[test]
fn the_external_editor_gets_the_pasted_text_in_full() {
    let mut app = app();
    let pasted = "line\n".repeat(30);
    app.editor.paste(&pasted);
    assert!(app.editor.text().starts_with("[粘贴 #1"));
    app.key(ctrl('x'));
    let effects = app.key(key(KeyCode::Char('e')));
    let [(_, Effect::Edit(text))] = effects.as_slice() else {
        panic!("expected an edit effect");
    };
    assert_eq!(text, &pasted);
}

#[test]
fn schedule_diagnosis_only_drafts_and_rerun_is_a_new_one_shot() {
    let mut app = app();
    let run=serde_json::from_value(json!({"id":7,"schedule_id":"plan","session_id":"s1","prompt":"check","scheduled_at":100,"queued_at":110,"seq":5,"turn_id":"t2","status":"failed","result":"boom"})).unwrap();
    let row = popup::run_row(&run);
    app.schedule_runs.push(run);
    app.show_picker(PickerKind::Schedules, "定时任务", vec![row], 0);
    assert!(app.key(key(KeyCode::Char('b'))).is_empty());
    let Some(popup::Popup::Btw(view)) = app.popups.last() else {
        panic!("expected draft")
    };
    let text = view.editor.text();
    for part in ["check", "boom", "#7", "seq 5", "t2"] {
        assert!(text.contains(part), "{text}");
    }
    app.popups.pop();
    assert!(
        matches!(app.key(key(KeyCode::Char('r'))).as_slice(),[(_,Effect::ScheduleAdd{kind:crate::schedule::ScheduleKind::At,prompt,..})] if prompt=="check")
    );
}

#[test]
fn the_status_line_names_the_waker_and_the_board_groups_sessions() {
    use praxis_store::BoardSession;
    let mut app = app();
    app.editor.set("/name ship");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Name { session, name })] if session == "s1" && name == "ship"
    ));
    app.editor.set("/watches");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Watches(session))] if session == "s1"
    ));
    for (input, set) in [
        ("/trust off", Some(false)),
        ("/trust on", Some(true)),
        ("/trust", None),
    ] {
        app.editor.set(input);
        let effects = app.key(key(KeyCode::Enter));
        assert!(
            matches!(effects.as_slice(), [(_, Effect::Trust(got))] if *got == set),
            "{input}"
        );
    }
    app.editor.set("/schedule");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Schedules(session))] if session == "s1"
    ));
    app.editor.set("/schedule 10m check build");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::ScheduleAdd { session, kind: crate::schedule::ScheduleKind::At, spec, prompt, .. })]
            if session == "s1" && spec == "10m" && prompt == "check build"
    ));
    app.editor.set("/schedule every:30m ping");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::ScheduleAdd { session, kind: crate::schedule::ScheduleKind::Every, spec, prompt, .. })]
            if session == "s1" && spec == "30m" && prompt == "ping"
    ));
    app.editor.set("/schedule \"cron:0 9 * * 1-5\" standup");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::ScheduleAdd { session, kind: crate::schedule::ScheduleKind::Cron, spec, prompt, .. })]
            if session == "s1" && spec == "0 9 * * 1-5" && prompt == "standup"
    ));
    app.show_picker(
        PickerKind::Schedules,
        "定时任务",
        vec![popup::schedule_row(
            "sched-1",
            "every",
            "30m",
            "2026-12-15 17:30:00",
            "ping",
        )],
        0,
    );
    let effects = app.key(key(KeyCode::Char('d')));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::ScheduleRemove(id))] if id == "sched-1"
    ));
    let tab_id = app.tabs()[app.active()].id;
    app.find(tab_id)
        .unwrap()
        .schedule_removed("sched-1", Ok(()));
    assert!(app.popups.is_empty());

    app.apply(event(
        1,
        "t1",
        "turn_started",
        json!({
            "kind": "message",
            "depth": 2,
            "from": "bbbbbbbb",
            "from_name": "builder",
            "unattended": 3
        }),
    ));
    app.begin(Some("t1".into()));
    let mut screen = Screen::new(100, 16);
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(text.contains("由 builder 唤醒"), "{text}");

    app.key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    let row = |id: &str,
               parent: Option<&str>,
               title: &str,
               group: Option<&str>,
               depth,
               unattended,
               limited| BoardSession {
        id: id.into(),
        parent: parent.map(str::to_owned),
        title: title.into(),
        name: None,
        group: group.map(str::to_owned),
        failed: false,
        pending: 0,
        depth,
        unattended,
        limited,
        ..Default::default()
    };
    app.board_data(
        vec![
            row("c1", Some("p1"), "child task", Some("release"), 2, 3, false),
            row("p1", None, "parent task", Some("release"), 1, 20, true),
            row("o1", None, "other task", None, 0, 0, false),
        ],
        Vec::new(),
    );
    app.watch(
        "o1",
        None,
        event(
            2,
            "inbox",
            "unattended_limit",
            json!({"text": "已达无人值守上限"}),
        ),
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 16)).unwrap();
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let rows: Vec<String> = terminal
        .backend()
        .buffer()
        .content()
        .chunks(120)
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect();
    let left = |row: &str| {
        let end = row.find('│').unwrap_or(row.len());
        row[..end].replace(' ', "")
    };
    let at = |needle: &str| {
        let needle = needle.replace(' ', "");
        rows.iter()
            .position(|row| left(row).contains(&needle))
            .unwrap()
    };
    assert!(at("release") < at("parent task"), "{rows:#?}");
    assert_eq!(at("child task"), at("parent task") + 1, "{rows:#?}");
    assert!(
        at("未分组") > at("child task") && at("未分组") < at("other task"),
        "{rows:#?}"
    );
    let parent = left(&rows[at("parent task")]);
    let child = left(&rows[at("child task")]);
    let other = left(&rows[at("other task")]);
    assert!(
        parent.contains("已达无人值守上限")
            && parent.contains("唤醒1")
            && parent.contains("无人20"),
        "{parent}"
    );
    assert!(
        child.contains("唤醒2") && child.contains("无人3"),
        "{child}"
    );
    assert!(other.contains("已达无人值守上限"), "{other}");
    assert_eq!(app.board.as_ref().unwrap().current(), Some("p1"));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    assert_eq!(app.board.as_ref().unwrap().current(), Some("o1"));
}

#[test]
fn a_large_paste_is_sent_in_full_and_kept_when_the_send_fails() {
    let mut app = app();
    let pasted = (1..=20).map(|n| format!("line {n}")).collect::<Vec<_>>();
    let pasted = pasted.join("\n");
    app.paste(&pasted);
    assert!(app.editor.text().contains("[粘贴 #1 · 20 行]"));

    app.link = Link::Connecting;
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert!(app.editor.text().contains("[粘贴 #1 · 20 行]"));

    app.link = Link::Ready;
    let effects = app.key(key(KeyCode::Enter));
    assert!(
        matches!(effects.as_slice(), [(_, Effect::Turn { op: crate::TurnOp::Message(text), .. })] if *text == pasted)
    );
    assert!(app.editor.is_blank());
}

#[test]
fn a_watched_turn_start_does_not_skip_the_events_before_it() {
    let mut app = app();
    let effects = app.watch(
        "s1",
        None,
        event(7, "t1", "turn_started", json!({"kind": "message"})),
    );
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Attach { session, after: 0, snapshot_only: false })] if session == "s1"
    ));
    assert_eq!(app.last_seq, 0);
}

#[test]
fn the_command_menu_fits_a_short_terminal() {
    for quick in [false, true] {
        for with_dynamic in [false, true] {
            let mut app = app();
            app.cfg.quick = quick;
            if with_dynamic {
                app.hint = Some("动态提示".into());
            }
            app.key(key(KeyCode::Char('/')));
            for height in [5, 7, 8, 10] {
                let mut screen = Screen::new(60, height);
                screen.paint(&mut app);
                let size = ratatui::layout::Size::new(60, height);
                let plan = view::plan(&app, size);
                assert!(
                    plan.height < height,
                    "quick={quick} dyn={with_dynamic} h={height} plan={}",
                    plan.height
                );
                let rendered = screen.joined();
                assert!(
                    rendered.contains('›'),
                    "quick={quick} dyn={with_dynamic} h={height} missing input: {rendered}"
                );
            }
        }
    }

    // Popup::Ask with dynamic_line on short terminals sheds non-essential rows so
    // the question/active choice (and free-text input) stays visible without blind presses.
    for quick in [false, true] {
        let mut app = app();
        app.cfg.quick = quick;
        app.hint = Some("动态提示".into());
        app.load(vec![question_opened(
            1,
            "q1",
            json!([{"question": "继续吗？", "options": [{"label": "继续执行"}, {"label": "取消操作"}]}]),
        )]);
        for height in [5, 7, 8, 10] {
            let mut screen = Screen::new(60, height);
            screen.paint(&mut app);
            let size = ratatui::layout::Size::new(60, height);
            let plan = view::plan(&app, size);
            assert!(
                plan.height < height,
                "ask quick={quick} h={height} plan={}",
                plan.height
            );
            let rendered = screen.joined().replace(' ', "");
            assert!(
                rendered.contains("提问1/1"),
                "ask quick={quick} h={height} missing ask header: {rendered}"
            );
            assert!(
                rendered.contains("继续执行") || rendered.contains("继续吗？"),
                "ask quick={quick} h={height} missing ask body/selection: {rendered}"
            );
        }
        // Moving to the second option keeps the newly selected option visible at 60x5.
        app.key(key(KeyCode::Down));
        let mut screen = Screen::new(60, 5);
        screen.paint(&mut app);
        let rendered = screen.joined().replace(' ', "");
        assert!(
            rendered.contains("取消操作"),
            "ask quick={quick} h=5 missing selected option: {rendered}"
        );
        // Free-text "其他" input stays visible at 60x5 too.
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Enter));
        for ch in "自定义".chars() {
            app.key(key(KeyCode::Char(ch)));
        }
        let mut screen = Screen::new(60, 5);
        screen.paint(&mut app);
        let rendered = screen.joined().replace(' ', "");
        assert!(
            rendered.contains("自定义"),
            "ask quick={quick} h=5 missing typed Ask text: {rendered}"
        );
    }

    // Fullscreen keeps the tab bar row at 60x5 and 60x7 without overflowing below.
    let mut app = app();
    app.cfg.fullscreen = true;
    app.hint = Some("动态提示".into());
    app.load(vec![question_opened(
        1,
        "q1",
        json!([{"question": "继续吗？", "options": [{"label": "继续执行"}, {"label": "取消操作"}]}]),
    )]);
    for height in [5, 7] {
        let plan = view::plan(&app, ratatui::layout::Size::new(60, height));
        assert!(
            plan.height <= height,
            "fullscreen h={height} plan={}",
            plan.height
        );
        let rows = drawn(&mut app, 60, height);
        let top_row = rows[0].concat().replace(' ', "");
        assert!(
            top_row.contains("新会话"),
            "fullscreen h={height} must keep tab bar on row 0: {top_row}"
        );
        let rendered = rows.concat().concat().replace(' ', "");
        assert!(
            rendered.contains("提问1/1")
                && (rendered.contains("继续执行") || rendered.contains("继续吗？")),
            "fullscreen h={height} missing ask body: {rendered}"
        );
    }
}

#[test]
fn the_status_line_shows_cache_hits_and_their_rate() {
    let mut app = app();
    app.apply(event(
        1,
        "t1",
        "model_usage",
        json!({"input_tokens": 1000, "cached_input_tokens": 600, "output_tokens": 10}),
    ));
    let mut screen = Screen::new(90, 24);
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(text.contains("⚡600 60%"), "{text}");

    // A provider that reports no cache leaves the hit part out.
    let mut app = self::app();
    app.apply(event(
        1,
        "t1",
        "model_usage",
        json!({"input_tokens": 1000, "cached_input_tokens": null, "output_tokens": 10}),
    ));
    let mut screen = Screen::new(90, 24);
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(text.contains("↑1K ↓10"), "{text}");
    assert!(!text.contains("⚡"), "{text}");
}

#[test]
fn acp_prompt_charges_do_not_replace_reported_context() {
    let mut app = app();
    app.backend = Some("acp".into());
    app.apply(event(
        1,
        "t1",
        "model_usage",
        json!({"context_window":80000,"context_used":900,"input_tokens":100}),
    ));
    app.apply(event(2, "t2", "model_usage", json!({"input_tokens":150})));
    assert_eq!(app.context_window, Some(80000));
    assert_eq!(app.context_tokens, 900);
    assert_eq!(app.usage.input, 250);
}

#[test]
fn usage_persists_across_turns_guards_context_tokens_and_computes_cache_rate() {
    let mut app = app();
    app.apply(event(
        1,
        "t1",
        "model_usage",
        json!({"purpose": "turn", "input_tokens": 1000, "cached_input_tokens": null, "output_tokens": 10}),
    ));
    assert_eq!(app.context_tokens, 1000);

    // Starting a new turn does not reset session-cumulative token usage.
    app.begin(Some("t2".into()));
    assert_eq!(app.usage.input, 1000);

    // Non-turn calls accumulate into session usage without overwriting context_tokens.
    app.apply(event(
        2,
        "t2",
        "model_usage",
        json!({"purpose": "btw", "input_tokens": 200, "cached_input_tokens": null, "output_tokens": 20}),
    ));
    assert_eq!(app.context_tokens, 1000);
    assert_eq!(app.usage.input, 1200);
    assert_eq!(app.usage.output, 30);

    // Mixed cache-reporting and non-reporting requests only divide by reporting inputs.
    app.apply(event(
        3,
        "t2",
        "model_usage",
        json!({"purpose": "turn", "input_tokens": 1000, "cached_input_tokens": 800, "output_tokens": 5}),
    ));
    assert_eq!(app.usage.cached, Some(800));
    assert_eq!(app.usage.cached_input, 1000);
    let mut screen = Screen::new(100, 24);
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(text.contains("⚡800 80%"), "{text}");

    // Compaction updates context_tokens to the post-compaction estimate.
    app.apply(event(
        4,
        "t2",
        "context_compact",
        json!({"auto": false, "estimated_after": 350}),
    ));
    assert_eq!(app.context_tokens, 350);
    app.apply(event(
        5,
        "t2",
        "model_usage",
        json!({"purpose":"turn","input_tokens":null}),
    ));
    assert_eq!(app.context_tokens, 350);
    app.apply(event(
        6,
        "t2",
        "context_compact",
        json!({"auto":true,"estimated_before":120000,"estimated_after":15400}),
    ));
    assert_eq!(app.context_tokens, 15400);
    assert!(
        matches!(app.cells.last(), Some(Cell::Compaction(text)) if text.contains("上下文已自动压缩 · 120K → 15.4K"))
    );
    app.apply(event(
        7,
        "t2",
        "context_compact",
        json!({"reason":"threshold","auto":true,"estimated_before":360000,"estimated_after":40000}),
    ));
    assert!(
        matches!(app.cells.last(), Some(Cell::Compaction(text)) if text.contains("自动压缩 · 达到阈值 · 360K → 40K"))
    );
    app.apply(event(
        8,
        "t2",
        "context_compact",
        json!({"reason":"model_request","auto":false,"estimated_before":80000,"estimated_after":20000}),
    ));
    assert!(
        matches!(app.cells.last(), Some(Cell::Compaction(text)) if text.contains("模型请求压缩 · 80K → 20K"))
    );
    app.apply(event(
        9,
        "t2",
        "context_compact",
        json!({"reason":"context_overflow","auto":true,"estimated_before":390000,"estimated_after":50000}),
    ));
    assert!(
        matches!(app.cells.last(), Some(Cell::Compaction(text)) if text.contains("自动压缩 · 上下文溢出 · 390K → 50K"))
    );
    app.apply(event(
        10,
        "t2",
        "context_compact",
        json!({"reason":"manual","auto":false,"estimated_before":60000,"estimated_after":15000}),
    ));
    assert!(
        matches!(app.cells.last(), Some(Cell::Compaction(text)) if text.contains("手动压缩 · 60K → 15K"))
    );
}

#[test]
fn settings_opens_without_starting_a_turn() {
    let mut app = app();
    app.editor.set("/settings");
    assert!(matches!(
        app.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Settings)]
    ));
}

#[test]
fn auth_status_runs_during_a_turn() {
    let mut app = app();
    app.busy = true;
    app.editor.set("/auth status");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Login(crate::auth::AuthCommand::Status))]
    ));
}

#[test]
fn tool_output_shows_control_characters_escaped() {
    let mut app = app();
    let mut screen = Screen::new(70, 24);
    app.apply(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "function_call", "name": "python", "call_id": "c1",
                "arguments": json!({"code": "print(1)"}).to_string()}]),
    ));
    app.apply(event(
        2,
        "t1",
        "execution_started",
        json!({"execution_id": "e1", "call_id": "c1"}),
    ));
    app.apply(event(
        3,
        "t1",
        "execution_finished",
        json!({
            "execution_id": "e1", "call_id": "c1", "duration_ms": 1,
            "output": json!({"exitCode": 0, "output": "safe\x1b[2Jtail \u{202e}txt.exe\nA\tB"}).to_string(),
        }),
    ));
    app.detail = Detail::Full;
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(
        text.contains("safe\\u{1b}[2Jtail \\u{202e}txt.exe") && text.contains("A    B"),
        "{text}"
    );
}

fn click(app: &mut App, kind: MouseEventKind, at: Position) -> Vec<(u64, Effect)> {
    app.mouse(MouseEvent {
        kind,
        column: at.x,
        row: at.y,
        modifiers: KeyModifiers::NONE,
    })
}

#[test]
fn the_full_screen_layout_switches_tabs_on_a_click_and_copies_a_drag() {
    let mut app = app();
    app.cfg.remote = Some("dev".into());
    app.detail = Detail::Folded;
    app.cfg.fullscreen = true;
    app.branch = Some("main".into());
    let mut events = history("run it", "Running it now.");
    events.extend([
        event(
            4,
            "t2",
            "execution_started",
            json!({"call_id": "c1", "command": "echo hi"}),
        ),
        event(
            5,
            "t2",
            "execution_finished",
            json!({"call_id": "c1", "duration_ms": 12,
                   "output": "{\"output\": \"hi\", \"exitCode\": 0}"}),
        ),
        event(
            6,
            "t2",
            "model_usage",
            json!({"input_tokens": 30000, "output_tokens": 100, "cost_usd": 0.25}),
        ),
    ]);
    let id = app.tabs()[0].id;
    app.find(id).unwrap().load(events);
    app.open_tab("s2".into(), (None, None), history("other", "elsewhere"));
    app.switch(0);
    let mut terminal = Terminal::new(TestBackend::new(60, 24)).unwrap();
    let mut draw = |app: &mut App| {
        terminal.draw(|frame| view::fullscreen(app, frame)).unwrap();
        terminal.backend().to_string()
    };
    insta::assert_snapshot!("fullscreen", draw(&mut app));

    let second = app.layout.tabs[1].0.as_position();
    click(&mut app, MouseEventKind::Down(MouseButton::Left), second);
    assert_eq!(app.active(), 1);
    assert!(draw(&mut app).contains("elsewhere"));
    let first = app.layout.tabs[0].0.as_position();
    click(&mut app, MouseEventKind::Down(MouseButton::Left), first);
    draw(&mut app);

    let timeline = app.layout.timeline;
    let row = app
        .layout
        .cells
        .iter()
        .position(|cells| cells.concat().contains("echo hi"))
        .unwrap() as u16;
    let y = timeline.y + row;
    click(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        Position::new(timeline.x, y),
    );
    click(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        Position::new(timeline.right(), y),
    );
    let effects = click(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        Position::new(timeline.right(), y),
    );
    let [(_, Effect::Copy(text))] = effects.as_slice() else {
        panic!("no copy");
    };
    assert!(text.starts_with("✓ Shell  echo hi"), "{text:?}");
    assert_eq!(
        app.hint.as_deref(),
        Some(format!("已复制 {} 个字符", text.chars().count()).as_str())
    );
}

#[test]
fn plan_permissions_are_only_requested_for_execution() {
    use super::popup::{Ask, Question};
    let question = Question::opened(&json!({
        "kind":"question", "questions":[
            {"id":"plan_execution","options":[{"label":"压缩上下文后执行"},{"label":"继续修改"}]},
            {"id":"plan_permissions","options":[{"label":"沿用会话权限"},{"label":"自动"}]}
        ]
    }));
    let mut ask = Ask::new(question.clone());
    assert!(ask.click(0).is_none());
    assert_eq!(ask.item().last_option(), 1);
    let answers = ask.click(1).unwrap().unwrap();
    assert_eq!(answers[0].choices, ["压缩上下文后执行"]);
    assert_eq!(answers[1].choices, ["自动"]);
    let answers = Ask::new(question).click(1).unwrap().unwrap();
    assert!(answers[1].choices.is_empty());
}

#[test]
fn a_question_is_answered_by_click_space_and_typed_text() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.ask(super::popup::Question::opened(&json!({
        "decision_id": "q1", "kind": "question", "summary": "Which?",
        "questions": [
            {"question": "Which?", "options": [{"label": "A"}, {"label": "B", "description": "why"}]},
            {"question": "Which ones?", "multi": true,
             "options": [{"label": "X"}, {"label": "Y"}, {"label": "Z"}]},
            {"question": "Anything else?", "header": "Note", "options": [{"label": "P"}]},
        ],
    })));
    let mut terminal = Terminal::new(TestBackend::new(60, 24)).unwrap();
    let mut draw = |app: &mut App| {
        terminal.draw(|frame| view::fullscreen(app, frame)).unwrap();
        terminal.backend().to_string()
    };
    let screen = draw(&mut app);
    assert!(
        screen.contains("提问 1/3") && screen.contains("( ) B") && screen.contains("      why"),
        "{screen}"
    );

    // A click on an option answers a single choice and shows the next question.
    let (row, _) = app.layout.options[1];
    let effects = click(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        Position::new(4, row),
    );
    assert!(effects.is_empty());
    assert!(draw(&mut app).contains("Which ones?"));

    // Space checks options of a multiple choice; Enter confirms them.
    for code in [
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Enter,
    ] {
        assert!(app.key(key(code)).is_empty());
    }
    let screen = draw(&mut app);
    assert!(screen.contains("提问 3/3 · Note"), "{screen}");

    // "Other" takes typed text.
    for code in [
        KeyCode::Down,
        KeyCode::Enter,
        KeyCode::Char('o'),
        KeyCode::Char('k'),
    ] {
        assert!(app.key(key(code)).is_empty());
    }
    let screen = draw(&mut app);
    assert!(screen.contains("ok"), "{screen}");
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            _,
            Effect::Answer {
                decision,
                accepted: true,
                answers: Some(answers),
                ..
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("no answer");
    };
    assert_eq!(decision, "q1");
    assert_eq!(
        json!(answers),
        json!([
            {"choices": ["B"], "text": null},
            {"choices": ["X", "Z"], "text": null},
            {"choices": [], "text": "ok"},
        ])
    );
    assert!(app.popups.is_empty());
}

fn question_opened(seq: i64, id: &str, questions: Value) -> Event {
    event(
        seq,
        "t1",
        "decision_opened",
        json!({"decision_id": id, "kind": "question", "summary": "q", "questions": questions}),
    )
}

#[test]
fn questions_open_together_are_put_one_after_another() {
    let mut app = app();
    let one = json!([{"question": "First?", "options": [{"label": "A"}]}]);
    let two = json!([{"question": "Second?", "options": [{"label": "B"}]}]);
    // A terminal that comes back shows one of them.
    app.load(vec![
        question_opened(1, "q1", one),
        question_opened(2, "q2", two),
    ]);
    assert_eq!(app.popups.len(), 1);
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Answer { decision, .. })] = effects.as_slice() else {
        panic!("no answer");
    };
    let answered = decision.clone();
    assert!(app.popups.is_empty());
    // When the daemon has its answer, the other one is put.
    app.apply(event(
        3,
        "t1",
        "decision_resolved",
        json!({"decision_id": answered, "accepted": true}),
    ));
    let [super::popup::Popup::Ask(ask)] = app.popups.as_slice() else {
        panic!("the other question is not shown");
    };
    assert_ne!(ask.question.id, answered);
}

#[test]
fn esc_in_other_keeps_the_earlier_choice() {
    let mut app = app();
    app.ask(super::popup::Question::opened(&json!({
        "decision_id": "q1", "kind": "question", "summary": "Which?",
        "questions": [
            {"question": "Which?", "options": [{"label": "A"}]},
            {"question": "Then?", "options": [{"label": "C"}]},
        ],
    })));
    // A is the answer to the first; back to it, a draft for "other" is dropped.
    for code in [
        KeyCode::Enter,
        KeyCode::Left,
        KeyCode::Down,
        KeyCode::Enter,
        KeyCode::Char('x'),
        KeyCode::Esc,
        KeyCode::Right,
    ] {
        assert!(app.key(key(code)).is_empty());
    }
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            _,
            Effect::Answer {
                answers: Some(answers),
                ..
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("no answer");
    };
    assert_eq!(
        json!(answers),
        json!([{"choices": ["A"], "text": null}, {"choices": ["C"], "text": null}])
    );
}

#[test]
fn a_question_without_options_is_a_text_box() {
    let mut app = app();
    app.ask(super::popup::Question::opened(&json!({
        "decision_id": "q1", "kind": "question", "summary": "Name?",
        "questions": [
            {"question": "Name?"},
            {"question": "Then?", "options": [{"label": "C"}]},
        ],
    })));
    // Typing starts at once; Enter on nothing stays.
    for code in [
        KeyCode::Enter,
        KeyCode::Char('h'),
        KeyCode::Char('i'),
        KeyCode::Enter,
    ] {
        assert!(app.key(key(code)).is_empty());
    }
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            _,
            Effect::Answer {
                answers: Some(answers),
                ..
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("no answer");
    };
    assert_eq!(
        json!(answers),
        json!([{"choices": [], "text": "hi"}, {"choices": ["C"], "text": null}])
    );
}

#[test]
fn a_text_question_keeps_a_newline() {
    let mut app = app();
    app.ask(super::popup::Question::opened(&json!({
        "decision_id": "q1", "kind": "question", "summary": "Note?",
        "questions": [{"question": "Note?"}],
    })));
    for key in [
        key(KeyCode::Char('a')),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
        key(KeyCode::Char('b')),
    ] {
        assert!(app.key(key).is_empty());
    }
    let mut screen = Screen::new(40, 16);
    screen.paint(&mut app);
    let text = screen.joined();
    let rows: Vec<_> = text
        .lines()
        .filter(|line| line.contains('a') || line.contains('b'))
        .collect();
    assert!(
        rows.iter().any(|line| line.contains('a'))
            && rows
                .iter()
                .any(|line| line.contains('b') && !line.contains('a')),
        "{text}"
    );
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            _,
            Effect::Answer {
                answers: Some(answers),
                ..
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("no answer");
    };
    assert_eq!(json!(answers), json!([{"choices": [], "text": "a\nb"}]));
}

#[test]
fn a_long_question_wraps_and_scrolls() {
    let mut app = app();
    let long = format!("{} END-OF-QUESTION", "word ".repeat(60));
    app.ask(super::popup::Question::opened(&json!({
        "decision_id": "q1", "kind": "question", "summary": "long",
        "questions": [{"question": long, "options": [
            {"label": "A", "description": format!("{} END-OF-NOTE", "why ".repeat(20))},
        ]}],
    })));
    let mut screen = Screen::new(44, 12);
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(text.contains("提问 1/1") && text.contains("共 "), "{text}");
    assert!(!text.contains("END-OF-NOTE"), "{text}");
    // The rows below come into view; nothing was cut.
    for _ in 0..10 {
        app.key(key(KeyCode::PageDown));
    }
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(
        text.contains("END-OF-NOTE") && text.contains("其他"),
        "{text}"
    );
}

#[test]
fn up_and_down_follow_screen_rows_before_history() {
    let mut app = app();
    let long = "abcdefghij".repeat(8);
    app.editor.remember(&long);
    app.editor.insert("draft");
    let mut screen = Screen::new(24, 20);
    screen.paint(&mut app);
    app.key(key(KeyCode::Up));
    assert_eq!(app.editor.text(), long);
    screen.paint(&mut app);
    assert!(
        screen.joined().contains("abcdefghij"),
        "history is on screen"
    );
    let end = app.editor.cursor();
    app.key(key(KeyCode::Up));
    assert_eq!(app.editor.text(), long);
    assert!(
        app.editor.cursor().1 < end.1,
        "{:?} -> {:?}",
        end,
        app.editor.cursor()
    );
    app.key(key(KeyCode::Down));
    assert_eq!(app.editor.text(), long);
    assert_eq!(app.editor.cursor(), end);
    app.key(key(KeyCode::Down));
    assert_eq!(app.editor.text(), "draft");
    screen.paint(&mut app);
    assert!(screen.joined().contains("draft"));
}

#[test]
fn up_and_down_do_not_get_trapped_in_slash_menu_when_browsing_history() {
    let mut app = app();
    app.editor.remember("hello");
    app.editor.remember("/status");

    app.key(key(KeyCode::Up));
    assert_eq!(app.editor.text(), "/status");
    assert!(app.editor.browsing_history());
    assert!(!app.menu_completing());

    // Pressing Up again continues to older history rather than cycling the menu.
    app.key(key(KeyCode::Up));
    assert_eq!(app.editor.text(), "hello");

    app.key(key(KeyCode::Down));
    assert_eq!(app.editor.text(), "/status");

    // Any non-navigation edit leaves history browsing and re-enables the slash menu.
    app.key(key(KeyCode::Backspace));
    assert_eq!(app.editor.text(), "/statu");
    assert!(!app.editor.browsing_history());
    assert!(app.menu_completing());
}

#[test]
fn at_mention_completes_files_and_history_sessions() {
    let mut app = app();
    app.set_workspace_files(vec![
        "README.md".into(),
        "src/main.rs".into(),
        "src/tui/state.rs".into(),
    ]);
    let summary = |id: &str, name: Option<&str>, title: &str| crate::rpc::types::SessionSummary {
        manual_name: false,
        activity: None,
        bot_scope: None,
        bot_instructions: None,
        interrupted_seq: None,
        can_redo: false,
        own_cost_usd: None,
        first_unread_seq: None,
        unread_count: 0,
        session_id: id.into(),
        workspace: "/tmp/work".into(),
        project: "/tmp/work".into(),
        last_seq: 1,
        last_activity_at: None,
        state: crate::rpc::types::SessionRunState::Idle,
        turn_id: None,
        pending: 0,
        parent: None,
        name: name.map(str::to_owned),
        group: None,
        backend: Some("native".into()),
        backend_profile: None,
        acp_steer: false,
        title: title.into(),
        failed: false,
        children: 0,
        waiting: false,
        depth: 0,
        unattended: 0,
        limited: false,
        blocked: None,
        archived_at: None,
    };
    app.set_mention_sessions(&[
        summary("s1", Some("current"), "current session"),
        summary("sess-auth-99", Some("auth-fix"), "fix login bug"),
    ]);

    // Email addresses do not open the @ mention menu.
    app.editor.set("mail foo@bar.com");
    assert!(!app.menu_completing());

    // Bare `@` offers both history sessions (excluding current `s1`) and workspace files.
    app.editor.set("check @");
    assert!(app.menu_completing());
    let (items, _) = app.menu_items();
    assert!(
        items
            .iter()
            .any(|(item, _)| item == "@session:sess-auth-99")
    );
    assert!(!items.iter().any(|(item, _)| item == "@session:s1"));
    assert!(items.iter().any(|(item, _)| item == "@src/main.rs"));

    // `@f:` filters to files only and completes on Tab.
    app.editor.set("inspect @f:state");
    let (items, _) = app.menu_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].0, "@src/tui/state.rs");
    app.key(key(KeyCode::Tab));
    assert_eq!(app.editor.text(), "inspect @src/tui/state.rs ");

    // `@s:` filters to sessions only and completes on Enter.
    app.editor.set("continue @s:auth");
    let (items, _) = app.menu_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].0, "@session:sess-auth-99");
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert_eq!(app.editor.text(), "continue @session:sess-auth-99 ");
}

#[test]
fn status_bar_distinguishes_thinking_and_tool_calling_from_waiting() {
    let mut app = app();
    let id = app.tabs()[app.active()].id;
    app.find(id).unwrap().begin(Some("t1".into()));

    let mut screen = Screen::new(100, 24);
    screen.paint(&mut app);
    assert!(screen.joined().contains("等待模型"), "{}", screen.joined());

    app.find(id).unwrap().reasoning("checking files");
    screen.paint(&mut app);
    assert!(screen.joined().contains("思考"), "{}", screen.joined());

    app.find(id).unwrap().tool_call_started();
    screen.paint(&mut app);
    assert!(
        screen.joined().contains("生成工具调用"),
        "{}",
        screen.joined()
    );

    app.find(id).unwrap().ended(None);
    assert!(!app.find(id).unwrap().tool_calling());
}

#[test]
fn page_keys_scroll_the_question_while_typing() {
    let mut app = app();
    let long = format!("{} END-OF-QUESTION", "word ".repeat(80));
    app.ask(super::popup::Question::opened(&json!({
        "decision_id": "q1", "kind": "question", "summary": "long",
        "questions": [{"question": long}],
    })));
    app.key(key(KeyCode::Char('z')));
    app.key(key(KeyCode::Left));
    let super::popup::Popup::Ask(ask) = app.popups.last().unwrap() else {
        panic!("no question");
    };
    assert_eq!(ask.editor.cursor(), (0, 0));
    let mut screen = Screen::new(40, 16);
    screen.paint(&mut app);
    assert!(!screen.joined().contains("END-OF-QUESTION"));
    for _ in 0..12 {
        app.key(key(KeyCode::PageDown));
    }
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(text.contains("END-OF-QUESTION"), "{text}");
    assert!(text.contains('z'), "{text}");
}

#[test]
fn ctrl_e_grows_the_question_box() {
    let mut app = app();
    app.ask(super::popup::Question::opened(&json!({
        "decision_id": "q1", "kind": "question", "summary": "Note?",
        "questions": [{"question": "Note?"}],
    })));
    let mut screen = Screen::new(40, 30);
    let gap = |screen: &mut Screen, app: &mut App| {
        screen.paint(app);
        let lines: Vec<_> = screen.joined().lines().map(str::to_owned).collect();
        let from = lines
            .iter()
            .position(|line| line.contains("Note?"))
            .unwrap();
        let to = lines.iter().position(|line| line.contains("空闲")).unwrap();
        to - from
    };
    let auto = gap(&mut screen, &mut app);
    let alt_e = alt('e');
    app.key(alt_e);
    let half = gap(&mut screen, &mut app);
    app.key(alt_e);
    let full = gap(&mut screen, &mut app);
    app.key(alt_e);
    let again = gap(&mut screen, &mut app);
    assert!(
        half > auto && full > half && again == auto,
        "{auto} {half} {full} {again}"
    );
}

#[test]
fn terminal_shortcuts_reach_editor_and_ctrl_d_quits_only_when_empty() {
    let mut app = app();
    app.editor.set("hello world");

    app.key(ctrl('a'));
    assert_eq!(app.editor.cursor(), (0, 0));

    let effects = app.key(ctrl('d'));
    assert!(effects.is_empty());
    assert_eq!(app.editor.text(), "ello world");

    app.key(ctrl('e'));
    assert_eq!(app.editor.cursor(), (0, 10));

    app.key(alt('b'));
    assert_eq!(app.editor.cursor(), (0, 5));
    app.key(alt('f'));
    assert_eq!(app.editor.cursor(), (0, 10));

    app.editor.clear();
    let effects = app.key(ctrl('d'));
    assert_eq!(effects.len(), 1);
    assert!(matches!(effects[0].1, Effect::Quit));
}

#[test]
fn background_jobs_count_in_status_line_and_list_in_jobs_popup() {
    let mut app = app();
    let now = crate::schedule::now_millis();
    app.apply(event(
        1,
        "t1",
        "process_started",
        json!({"id": "p1", "command": "sleep 5", "started_at": now - 2_000}),
    ));
    app.watch(
        "s1",
        None,
        event(
            2,
            "t1",
            "agent_spawned",
            json!({"childSessionId": "c1", "name": "worker-cedar", "detached": true}),
        ),
    );
    app.watch(
        "c1",
        None,
        event(1, "t1", "turn_started", json!({"kind": "message"})),
    );

    let mut screen = Screen::new(90, 20);
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(text.contains("后台 2"), "{text}");

    app.editor.set("/jobs");
    app.key(key(KeyCode::Enter));
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(text.contains("后台任务 · 2 · 2 运行中"), "{text}");
    assert!(text.contains("[进程] sleep 5  运行中"), "{text}");
    assert!(text.contains("[子会话] worker-cedar  运行中"), "{text}");

    app.apply(event(
        3,
        "t1",
        "process_exited",
        json!({"id": "p1", "exitCode": 0, "ended_at": now + 1_000}),
    ));
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(text.contains("后台 1"), "{text}");
    assert!(text.contains("[进程] sleep 5  已退出 (0) · 3s"), "{text}");

    app.watch(
        "c1",
        None,
        event(2, "t1", "turn_finished", json!({"text": "done"})),
    );
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(
        !text.contains("后台 1") && !text.contains("后台 2"),
        "{text}"
    );
    assert!(text.contains("[子会话] worker-cedar  已退出"), "{text}");

    app.key(key(KeyCode::Char('q')));
    assert!(app.popups.is_empty());
}

#[test]
fn jobs_follow_the_selected_id_and_resume_at_the_daemon_offset() {
    use crate::rpc::types::{JobInfo, JobsReadResult};
    use popup::{JobRequest, JobUpdate, JobsView, Popup};

    fn jobs(app: &mut App) -> &mut JobsView {
        let Some(Popup::Jobs(view)) = app.popups.last_mut() else {
            panic!()
        };
        view
    }

    let job = |id: &str, running: bool| -> JobInfo {
        serde_json::from_value(json!({
            "id": id, "name": "训练", "session_id": format!("session-{id}"), "turn_id": "t1",
            "command": "train", "cwd": "/project", "pid": 42, "output_id": id,
            "state": if running { "running" } else { "stopped" }, "running": running,
            "wake": false, "wake_status": "none", "created_at": 1,
        }))
        .unwrap()
    };
    let chunk = |text: &str, next_offset, running, eof| {
        JobUpdate::Log(JobsReadResult {
            text: text.into(),
            next_offset,
            running,
            eof,
            capped: false,
            exit_code: None,
            state: if running { "running" } else { "stopped" }.into(),
        })
    };
    let mut app = app();
    app.editor.set("/jobs");
    app.key(key(KeyCode::Enter));
    let view = jobs(&mut app);
    assert!(matches!(view.begin(1), JobRequest::List));
    view.finish(1, Ok(JobUpdate::List(vec![job("B", true), job("A", true)])));
    let mut screen = Screen::new(40, 16);
    screen.paint(&mut app);
    app.key(key(KeyCode::Down));
    let view = jobs(&mut app);
    view.begin(2);
    view.finish(
        2,
        Ok(JobUpdate::List(vec![job("A", true), job("B", false)])),
    );
    app.key(key(KeyCode::Enter));
    let view = jobs(&mut app);
    assert!(matches!(view.begin(3), JobRequest::Get(id) if id == "A"));
    view.finish(3, Ok(JobUpdate::Info(Box::new(job("A", true)))));
    assert!(
        matches!(view.begin(4), JobRequest::Read(p) if p.job_id == "A" && p.tail_bytes.is_some())
    );
    view.finish(
        4,
        Ok(chunk("旧行\n2\n3\n4\n5\n6\n第一轮\n", 9001, true, true)),
    );
    let render = |app: &mut App| drawn(app, 40, 12).concat().concat().replace(' ', "");
    let text = render(&mut app);
    assert!(
        text.contains("session-A") && text.contains("第一轮") && text.contains("PID42"),
        "{text}"
    );
    app.key(key(KeyCode::PageUp));
    assert!(jobs(&mut app).deadline().is_none());
    assert!(render(&mut app).contains("旧行"));
    app.key(key(KeyCode::End));
    let view = jobs(&mut app);
    assert!(view.deadline().is_some());
    assert!(
        matches!(view.begin(5), JobRequest::Read(p) if p.offset == 9001 && p.tail_bytes.is_none())
    );
    view.finish(5, Ok(chunk("第二", 9007, true, true)));
    app.key(key(KeyCode::Char('s')));
    let view = jobs(&mut app);
    assert!(matches!(view.begin(6), JobRequest::Stop(id) if id == "A"));
    view.finish(6, Ok(JobUpdate::Info(Box::new(job("A", false)))));
    assert!(matches!(view.begin(7), JobRequest::Read(p) if p.offset == 9007));
    view.finish(7, Ok(chunk("轮\n", 9011, false, true)));
    assert!(view.deadline().is_none());
    let text = render(&mut app);
    assert_eq!(text.matches("第一轮").count(), 1);
    assert_eq!(text.matches("第二轮").count(), 1);
    app.key(key(KeyCode::Esc));
    assert!(matches!(jobs(&mut app).begin(8), JobRequest::List));
    app.key(key(KeyCode::Enter));
    let view = jobs(&mut app);
    view.finish(8, Ok(JobUpdate::List(vec![job("B", false)])));
    assert!(matches!(view.begin(9), JobRequest::Get(id) if id == "A"));
}

#[test]
fn reasoning_is_one_folded_line_until_ctrl_o_opens_every_one() {
    let call = |seq: i64, reasoning: &str| {
        event(
            seq,
            "t1",
            "model_output",
            json!([{"type": "function_call", "name": "shell", "call_id": format!("c{seq}"),
                    "arguments": json!({"command": "ls"}).to_string(),
                    "reasoning_content": [reasoning]}]),
        )
    };
    let mut app = app();
    app.detail = Detail::Folded;
    // History keeps reasoning on the first call of a reply.
    app.load(vec![call(1, "stored thought")]);
    // A live reply shows what it streamed, and its stored copy is not shown again.
    let id = app.tabs()[app.active()].id;
    app.find(id).unwrap().reasoning("live thought");
    app.apply(call(2, "live thought"));
    let folded = app
        .cells
        .iter()
        .filter(|cell| matches!(cell, Cell::Reasoning(_)))
        .count();
    assert_eq!(folded, 2);

    let mut screen = Screen::new(60, 24);
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(
        text.contains("▸ 思考 · 14 字") && text.contains("▸ 思考 · 12 字"),
        "{text}"
    );
    assert!(!text.contains("stored thought") && !text.contains("live thought"));

    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert!(app.detail == Detail::Light && app.reflow);
    app.printed = 0;
    let mut screen = Screen::new(60, 24);
    screen.paint(&mut app);
    let text = screen.joined();
    assert!(
        text.contains("▾ 思考 · 14 字")
            && text.contains("  stored thought")
            && text.contains("  live thought"),
        "{text}"
    );
}

#[test]
fn reasoning_after_unfinished_text_stays_below_it() {
    let mut app = app();
    let id = app.tabs()[app.active()].id;
    let tab = app.find(id).unwrap();
    tab.delta("before");
    tab.reasoning("thought");
    tab.delta("\n\nafter\n\nnext");
    let order: Vec<&str> = app
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.trim()),
            Cell::Reasoning(text) => Some(text.trim()),
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .collect();
    assert_eq!(order, ["before", "thought", "after"]);
}

fn image_event(state: &std::path::Path) -> Event {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 30, 30, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let input = crate::images::encode(png.into_inner(), Some("red.png".into())).unwrap();
    let stored = crate::images::store(state, &input).unwrap();
    event(
        1,
        "t1",
        "user_message",
        json!({"role": "user", "content": "look [image #1]", "images": [stored]}),
    )
}

#[test]
fn an_image_is_one_line_inline_and_is_drawn_in_the_full_screen_timeline() {
    let state = tempfile::tempdir().unwrap();
    let mut app = app();
    let shown = image_event(state.path());
    let sha = shown.payload["images"][0]["sha256"].as_str().unwrap();
    // The driver fetches the file through the daemon; here it is read from disk.
    let file = std::fs::read(state.path().join("blobs").join(format!("{sha}.png"))).unwrap();
    app.pictures
        .insert(sha.to_owned(), image::load_from_memory(&file).ok());
    let id = app.tabs()[0].id;
    app.find(id).unwrap().load(vec![shown]);

    // Inline: the scrollback has the line.
    let mut screen = Screen::new(80, 24);
    screen.paint(&mut app);
    let text = screen.text();
    assert!(
        text.iter()
            .any(|row| row.contains("[image #1 · 8×8 · red.png]")),
        "{text:#?}"
    );

    // Full screen: the line, and below it halfblocks in the picture's colour.
    app.cfg.fullscreen = true;
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let screen = terminal.backend().to_string();
    assert!(screen.contains("[image #1 · 8×8 · red.png]"), "{screen}");
    let red = ratatui::style::Color::Rgb(200, 30, 30);
    assert!(
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .any(|c| c.bg == red)
    );
    let at = app.pictures.regions[0].0.as_position();
    click(&mut app, MouseEventKind::Down(MouseButton::Left), at);
    click(&mut app, MouseEventKind::Up(MouseButton::Left), at);
    assert!(app.pictures.preview.is_some());
    app.key(key(KeyCode::Char('+')));
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    assert!(terminal.backend().to_string().contains("缩放"));
    app.key(key(KeyCode::Esc));
    assert!(app.pictures.preview.is_none());
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let text = Position::new(app.layout.timeline.x, at.y - 2);
    click(&mut app, MouseEventKind::Down(MouseButton::Left), text);
    click(&mut app, MouseEventKind::Drag(MouseButton::Left), at);
    let effects = click(&mut app, MouseEventKind::Up(MouseButton::Left), at);
    assert!(matches!(effects.as_slice(),[(_,Effect::Copy(text))] if text.contains("red.png")));
    assert!(app.pictures.preview.is_none());
    app.pictures.set(crate::config::ImageMode::Off);
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    assert!(app.pictures.regions.is_empty());
    assert_eq!(
        terminal.backend().buffer()[(7, 4)].bg,
        ratatui::style::Color::Reset
    );
}

#[test]
fn image_markers_drop_deleted_images_and_number_the_rest_from_one() {
    let mut app = app();
    let image = |name: &str| crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: name.into(),
        name: None,
    };
    for name in ["a", "b", "c"] {
        app.editor.attach(image(name));
    }
    assert_eq!(app.editor.text(), "[image #1][image #2][image #3]");
    app.editor.key(key(KeyCode::Backspace));
    assert_eq!(app.editor.text(), "[image #1][image #2]");
    assert_eq!(app.editor.attached().len(), 2);
    app.editor.key(ctrl('_'));
    assert_eq!(app.editor.attached().len(), 3);
    app.editor.set("[image #1] and [image #3]");
    let attached: Vec<_> = app
        .editor
        .attached()
        .into_iter()
        .map(|i| match i {
            super::editor::EditorImage::Inline(img) => img.data,
            super::editor::EditorImage::Stored(img) => img.sha256,
        })
        .collect();
    assert_eq!(attached, ["a", "c"]);
    assert_eq!(app.editor.expanded(), "[image #1] and [image #2]");

    // An image waits in the queue behind a running turn.
    app.session = Some("s1".into());
    app.busy = true;
    let mut link = Link::Ready;
    app.editor.clear();
    app.editor.attach(image("d"));
    let effects = app.submit(&mut link);
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(
                super::state::InboxAction::Queue { text, images, .. },
                _
            )] if text == "[image #1]" && images.len() == 1
        ),
        "{:?}",
        effects.len()
    );
}

#[test]
fn recalled_history_has_no_attachments_and_the_draft_keeps_its_own() {
    let mut app = app();
    let image = crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: "a".into(),
        name: None,
    };
    app.editor.remember("old message [image #1]");
    app.editor.attach(image);
    app.key(key(KeyCode::Up));
    assert_eq!(app.editor.text(), "old message [image #1]");
    assert!(app.editor.attached().is_empty());
    app.key(key(KeyCode::Down));
    assert_eq!(app.editor.text(), "[image #1]");
    assert_eq!(app.editor.attached().len(), 1);
    // Browsing history again starts from the draft this time, without its image.
    app.key(key(KeyCode::Up));
    assert_eq!(app.editor.text(), "old message [image #1]");
    assert!(app.editor.attached().is_empty());
    app.key(key(KeyCode::Down));
    assert_eq!(app.editor.text(), "[image #1]");
    assert_eq!(app.editor.attached().len(), 1);
}

#[test]
fn restoring_a_queued_message_merges_its_images_before_the_draft_images() {
    let image = |name: &str| crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: name.into(),
        name: None,
    };
    let mut app = app();
    let id = app.tabs()[app.active()].id;
    let tab = app.find(id).unwrap();
    tab.editor.set("draft");
    tab.editor.attach(image("draft-image"));
    tab.editor.set("draft [image #1]");
    let effects = tab.reply(
        Reply::Queued {
            text: "[image #1] queued".into(),
            images: vec![super::editor::EditorImage::Inline(image("queued-image"))],
            replaces: None,
        },
        Err("connection lost".into()),
    );
    assert!(effects.is_empty());
    assert_eq!(tab.editor.text(), "[image #1] queued\n\ndraft [image #2]");
    let attached: Vec<_> = tab
        .editor
        .attached()
        .into_iter()
        .map(|image| match image {
            super::editor::EditorImage::Inline(img) => img.data,
            super::editor::EditorImage::Stored(img) => img.sha256,
        })
        .collect();
    assert_eq!(attached, ["queued-image", "draft-image"]);
    assert_eq!(
        tab.editor.expanded(),
        "[image #1] queued\n\ndraft [image #2]"
    );
    tab.editor.clear();
    tab.editor.prepend(
        "[image #1]",
        vec![super::editor::EditorImage::Inline(image("only"))],
    );
    assert_eq!(tab.editor.text(), "[image #1]");
    assert_eq!(tab.editor.attached().len(), 1);
}

#[test]
fn restoring_images_without_markers_adds_their_markers() {
    let image = |name: &str| crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: name.into(),
        name: None,
    };
    let mut app = app();
    let id = app.tabs()[app.active()].id;
    let tab = app.find(id).unwrap();
    tab.editor.attach(image("draft-image"));
    tab.editor.set("draft [image #1]");
    tab.dismissed(1, "look".into(), true, Ok(vec![image("queued-image")]));
    assert_eq!(tab.editor.text(), "look\n[image #1]\n\ndraft [image #2]");
    let attached: Vec<_> = tab
        .editor
        .attached()
        .into_iter()
        .map(|image| match image {
            super::editor::EditorImage::Inline(img) => img.data,
            super::editor::EditorImage::Stored(img) => img.sha256,
        })
        .collect();
    assert_eq!(attached, ["queued-image", "draft-image"]);
    assert_eq!(
        tab.editor.expanded(),
        "look\n[image #1]\n\ndraft [image #2]"
    );
}

#[test]
fn running_acp_steer_respects_backend_support() {
    let mut a = app();
    a.backend = Some("acp".into());
    a.begin(Some("t1".into()));
    a.apply(event(2, "inbox", "inbox_queued", json!({"text": "first"})));
    for (input, expected, seq) in [
        ("/steer More\nCase", "More\nCase", None),
        ("/steer #2", "first", Some(2)),
        ("/steer #2 revised", "revised", Some(2)),
    ] {
        a.editor.set(input);
        assert!(matches!(a.key(key(KeyCode::Enter)).as_slice(),
            [(_, Effect::Send(super::state::InboxAction::Queue { text, replaces, .. }, super::state::Reply::Queued { .. }))] if text == expected && *replaces == seq));
    }
    a.acp_steer = true;
    a.editor.set("/steer #2 revised");
    assert!(matches!(a.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Send(super::state::InboxAction::Steer { text, turn, replaces: Some(2), .. }, _))] if text == "revised" && turn == "t1"));
}

#[test]
fn dequeue_and_steer_by_seq_operate_on_pending_inbox_items() {
    let mut app = app();
    let id = app.tabs()[app.active()].id;
    app.begin(Some("t1".into()));
    app.apply(event(2, "inbox", "inbox_queued", json!({"text": "first"})));
    app.apply(event(3, "inbox", "inbox_queued", json!({"text": "second"})));

    app.editor.set("/dequeue 2");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Dismiss { seq: 2, text, restore: true, .. })] if text == "first"
    ));

    app.editor.set("/dequeue");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Dismiss { seq: 3, text, restore: true, .. })] if text == "second"
    ));

    app.editor.set("/steer 2");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Send(super::state::InboxAction::Steer { text, replaces, .. }, reply))] =
        effects.as_slice()
    else {
        panic!("expected steer effect");
    };
    assert_eq!(text, "first");
    assert_eq!(*replaces, Some(2));
    assert!(matches!(
        reply,
        super::state::Reply::Steered {
            replaces: Some(2),
            ..
        }
    ));

    app.editor.set("/steer #3 rewritten");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Send(super::state::InboxAction::Steer { text, replaces, .. }, reply))] =
        effects.as_slice()
    else {
        panic!("expected steer replace effect");
    };
    assert_eq!(text, "rewritten");
    assert_eq!(*replaces, Some(3));
    let tab = app.find(id).unwrap();
    tab.reply(
        match reply {
            super::state::Reply::Steered { replaces, .. } => super::state::Reply::Steered {
                replaces: *replaces,
                restore: None,
            },
            _ => unreachable!(),
        },
        Ok(json!({"seq": 4, "retained": false})),
    );
    assert_eq!(tab.inbox.len(), 1);
    assert_eq!(tab.inbox[0].seq, 2);

    app.editor.set("/redirect 2");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Send(super::state::InboxAction::Redirect { text, replaces, .. }, reply))] =
        effects.as_slice()
    else {
        panic!("expected redirect seq effect");
    };
    assert_eq!(text, "first");
    assert_eq!(*replaces, Some(2));
    assert!(matches!(
        reply,
        super::state::Reply::Redirected {
            replaces: Some(2),
            ..
        }
    ));

    app.editor.set("/interrupt #2 redirected");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Send(super::state::InboxAction::Redirect { text, replaces, .. }, reply))] =
        effects.as_slice()
    else {
        panic!("expected interrupt replace effect");
    };
    assert_eq!(text, "redirected");
    assert_eq!(*replaces, Some(2));
    let tab = app.find(id).unwrap();
    tab.reply(
        match reply {
            super::state::Reply::Redirected { replaces, .. } => super::state::Reply::Redirected {
                replaces: *replaces,
                restore: None,
            },
            _ => unreachable!(),
        },
        Ok(json!({"seq": 5})),
    );
    assert!(tab.inbox.is_empty());
}

#[test]
fn model_retry_rolls_back_partial_stream_and_shows_attempt_fraction() {
    let mut app = app();
    let id = app.tabs()[app.active()].id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.reasoning("partial thought");
    tab.delta("partial paragraph\n\n");
    assert!(!tab.cells.is_empty());

    tab.apply(event(
        1,
        "t1",
        "model_retry",
        json!({"attempt": 2, "max_attempts": 5, "delay_ms": 1500, "error": "stream error"}),
    ));
    assert_eq!(tab.cells.len(), 1);
    assert!(matches!(
        &tab.cells[0],
        Cell::Notice(msg) if msg.contains("第 2/5 次重试")
    ));
    assert!(tab.tail().is_empty());
    assert!(tab.thinking().is_empty());

    tab.apply(event(
        2,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "clean answer"}]}]),
    ));
    assert_eq!(tab.cells.len(), 2);
    assert!(matches!(
        &tab.cells[1],
        Cell::Assistant { text, .. } if text == "clean answer"
    ));
}

#[test]
fn quota_parked_and_failover_events_update_notices_and_countdown() {
    let mut app = app();
    let id = app.tabs()[app.active()].id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));

    tab.apply(event(
        1,
        "t1",
        "model_retry",
        json!({"attempt": 1, "max_attempts": 5, "delay_ms": 1000, "error": "http2 error", "http1": true}),
    ));
    tab.apply(event(
        2,
        "t1",
        "model_retry",
        json!({"attempt": 1, "max_attempts": 0, "delay_ms": 0, "error": "HTTP 429", "failover": "切换账号 local@backup"}),
    ));
    tab.apply(event(
        3,
        "t1",
        "context_fold",
        json!({"through": 2, "auto": true}),
    ));
    let resume_at = crate::schedule::now_millis() + 90_000;
    tab.apply(event(
        4,
        "t1",
        "quota_parked",
        json!({"resume_at": resume_at, "reason": "HTTP 429", "schedule_id": "sched-park", "park_count": 1}),
    ));

    assert!(tab.counting_down());
    assert_eq!(tab.park_schedule_id.as_deref(), Some("sched-park"));
    assert!(matches!(&tab.cells[0], Cell::Notice(msg) if msg.contains("降级 HTTP/1.1")));
    assert!(matches!(&tab.cells[1], Cell::Notice(msg) if msg.contains("切换账号 local@backup")));
    assert!(matches!(&tab.cells[2], Cell::Notice(msg) if msg.contains("已自动折叠工具输出")));
    assert!(matches!(&tab.cells[3], Cell::Notice(msg) if msg.contains("模型限流冷却中")));

    app.cfg.fullscreen = true;
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rendered: String = (0..buffer.area.height)
        .map(|y| {
            let mut line = String::new();
            let mut x = 0;
            while x < buffer.area.width {
                let sym = buffer[(x, y)].symbol();
                line.push_str(sym);
                x += ratatui::text::Span::raw(sym).width().max(1) as u16;
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("限流冷却"), "{rendered}");

    let tab = app.find(id).unwrap();
    tab.apply(event(5, "t2", "turn_started", json!({"kind": "message"})));
    assert!(!tab.counting_down());
    assert!(tab.parked_until.is_none());
}

#[test]
fn queue_controls_follow_identity_across_remote_move() {
    let mut app = app();
    app.begin(Some("t1".into()));
    app.apply(event(2, "inbox", "inbox_queued", json!({"text":"A"})));
    app.apply(event(3, "inbox", "inbox_queued", json!({"text":"B"})));
    app.open_inbox();
    app.key(key(KeyCode::Down));
    let up = KeyEvent::new(KeyCode::Up, KeyModifiers::ALT | KeyModifiers::SHIFT);
    for k in [up, key(KeyCode::Char('K'))] {
        assert!(matches!(
            app.key(k).as_slice(),
            [(
                _,
                Effect::Send(
                    super::state::InboxAction::Control {
                        seq: Some(3),
                        before: Some(2),
                        ..
                    },
                    _
                )
            )]
        ));
    }
    app.apply(event(4, "inbox", "inbox_order", json!({"2":3,"3":2})));
    app.apply(event(5, "inbox", "inbox_pause", json!({"paused":true})));
    assert!(matches!(
        app.key(key(KeyCode::Char('p'))).as_slice(),
        [(
            _,
            Effect::Send(
                super::state::InboxAction::Control {
                    action: "inbox/resume",
                    ..
                },
                _
            )
        )]
    ));
    app.key(key(KeyCode::Enter));
    assert_eq!(app.queue_edit.as_ref().unwrap().seq, 3);
    assert_eq!(app.queue_edit_position(), Some((1, 2)));
}

#[test]
fn inline_queue_browse_edit_popup_and_drop_preserve_draft_and_order() {
    let mut app = app();
    let id = app.tabs()[app.active()].id;
    app.begin(Some("t1".into()));
    app.apply(event(2, "inbox", "inbox_queued", json!({"text": "first"})));
    app.apply(event(3, "inbox", "inbox_queued", json!({"text": "second"})));
    app.apply(event(
        4,
        "inbox",
        "inbox_queued",
        json!({"text": "from-agent", "from": "child-1"}),
    ));
    app.apply(event(
        5,
        "t1",
        "inbox_steered",
        json!({"text": "steer-one", "target_turn": "t1"}),
    ));

    // User has an unsent draft in the editor.
    app.editor.set("unsent draft");

    // Alt+Up browses editable pending items without touching the daemon.
    let alt_up = KeyEvent::new(KeyCode::Up, KeyModifiers::ALT);
    let alt_down = KeyEvent::new(KeyCode::Down, KeyModifiers::ALT);
    assert!(app.key(alt_up).is_empty());
    assert_eq!(app.editor.text(), "second");
    assert_eq!(
        app.find(id).unwrap().queue_edit.as_ref().map(|e| e.seq),
        Some(3)
    );
    assert!(app.key(alt_up).is_empty());
    assert_eq!(app.editor.text(), "first");

    // Steer is first in pending_inbox display order (steer-one, first, second, from-agent).
    assert!(app.key(alt_up).is_empty());
    assert_eq!(app.editor.text(), "steer-one");
    assert!(app.key(alt_up).is_empty());
    assert_eq!(app.editor.text(), "steer-one");

    // Dirty guard blocks navigating away silently.
    app.key(key(KeyCode::Char('!')));
    assert!(app.key(alt_down).is_empty());
    assert_eq!(app.editor.text(), "steer-one!");
    assert!(
        app.find(id)
            .unwrap()
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("未保存"))
    );

    // Esc exits queue editing and restores the original draft without cancelling turn.
    assert!(app.key(key(KeyCode::Esc)).is_empty());
    assert_eq!(app.editor.text(), "unsent draft");
    assert!(app.find(id).unwrap().queue_edit.is_none());

    // Alt+Up edits latest queued item (#3), blank Enter refuses silent deletion,
    // typing replacement + Enter submits Reply::Edited and restores draft.
    assert!(
        app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT))
            .is_empty()
    );
    assert_eq!(app.editor.text(), "second");
    app.editor.set("   ");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert!(
        app.find(id)
            .unwrap()
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("/drop #3"))
    );

    app.editor.set("second-edited");
    let effects = app.key(key(KeyCode::Enter));
    assert_eq!(app.editor.text(), "unsent draft");
    let [(_, Effect::Send(super::state::InboxAction::Queue { text, replaces, .. }, reply))] =
        effects.as_slice()
    else {
        panic!("expected queue edit send");
    };
    assert_eq!(text, "second-edited");
    assert_eq!(*replaces, Some(3));
    assert!(matches!(reply, super::state::Reply::Edited { seq: 3, .. }));

    // Simulate in-place replacement event with preserved order_seq: #2 remains before #6 (order_seq 3).
    app.apply(event(
        30,
        "inbox",
        "inbox_dismissed",
        json!({"source_seq": 3}),
    ));
    app.apply(event(
        6,
        "inbox",
        "inbox_queued",
        json!({"text": "second-edited", "order_seq": 3}),
    ));
    let tab = app.find(id).unwrap();
    let seqs: Vec<i64> = tab.pending_inbox().iter().map(|i| i.seq).collect();
    assert_eq!(seqs, vec![5, 2, 6, 4]);

    // /queue opens Popup::Inbox; read-only agent message refuses 'd', editable allows 'd' without restoring draft.
    app.editor.set("/queue");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert!(matches!(
        app.popups.last(),
        Some(super::popup::Popup::Inbox(_))
    ));
    // Move down to #4 (from-agent, index 3)
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    assert!(app.key(key(KeyCode::Char('d'))).is_empty());
    assert!(
        app.find(id)
            .unwrap()
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("只读") || h.contains("不支持"))
    );

    // Move up to #6 (index 2) and press 'd' -> Effect::Dismiss { restore: false }
    app.key(key(KeyCode::Up));
    let effects = app.key(key(KeyCode::Char('d')));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::Dismiss {
                seq: 6,
                restore: false,
                ..
            }
        )]
    ));
    app.find(id)
        .unwrap()
        .dismissed(6, "second-edited".into(), false, Ok(Vec::new()));
    assert_eq!(app.editor.text(), "");
}

#[test]
fn queue_edit_keeps_stored_and_new_images_and_recovers_draft_on_loss() {
    use super::editor::EditorImage;
    use crate::images::ImageRef;

    let stored = ImageRef {
        sha256: "abc123".into(),
        mime: "image/png".into(),
        width: 8,
        height: 8,
        name: Some("old.png".into()),
    };
    let inline_img = |name: &str| crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: name.into(),
        name: Some(format!("{name}.png")),
    };

    let mut app = app();
    let id = app.tabs()[app.active()].id;
    app.begin(Some("t1".into()));
    app.apply(event(
        2,
        "inbox",
        "inbox_queued",
        json!({"text": "queued [image #1]", "images": [stored]}),
    ));
    app.apply(event(
        3,
        "inbox",
        "inbox_queued",
        json!({"text": "from-agent", "from": "child-1"}),
    ));

    app.editor.set("/steer #3");
    assert!(matches!(app.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Send(super::state::InboxAction::Steer { text, replaces: Some(3), .. }, _))] if text == "from-agent"));
    // Routing a peer message does not permit rewriting its body.
    app.editor.set("/steer #3 hijack");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert!(
        app.find(id)
            .unwrap()
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("不支持"))
    );
    app.editor.set("/redirect #3 hijack");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert!(
        app.find(id)
            .unwrap()
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("不支持"))
    );

    // Editing item with stored image preserves it alongside newly pasted image,
    // and losing the target while modified merges modified edit + original draft A.
    app.editor.set("draft-A");
    assert!(
        app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT))
            .is_empty()
    );
    assert_eq!(app.editor.text(), "queued [image #1]");
    app.find(id).unwrap().editor.insert(" ");
    app.find(id).unwrap().editor.attach(inline_img("new"));
    assert_eq!(app.editor.text(), "queued [image #1] [image #2]");
    assert_eq!(app.find(id).unwrap().editor.attached().len(), 2);

    // Target #2 starts delivering while user edited it -> preserves BOTH edit and draft-A.
    app.apply(event(
        10,
        "t1",
        "user_message",
        json!({"source_seq": 2, "text": "queued [image #1]"}),
    ));
    assert!(app.editor.text().contains("queued [image #1] [image #2]"));
    assert!(app.editor.text().contains("draft-A"));
    assert_eq!(app.find(id).unwrap().editor.attached().len(), 2);

    // Editing a stored-image item and deleting all markers emits replace_images: true + empty images.
    app.apply(event(
        11,
        "inbox",
        "inbox_queued",
        json!({"text": "with-img [image #1]", "images": [stored]}),
    ));
    app.editor.clear();
    assert!(
        app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT))
            .is_empty()
    );
    app.editor.set("text-only-now");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::Send(
                super::state::InboxAction::Queue {
                    replaces: Some(11),
                    preserve_paused: true,
                    replace_images: true,
                    images,
                    ..
                },
                _,
            )
        )] if images.is_empty()
    ));
    let _ = EditorImage::Stored(stored);
}

#[test]
fn queue_edit_guards_dirty_switch_async_error_stale_steer_and_schedule_remove() {
    use super::editor::EditorImage;
    use super::popup::{PickerKind, PickerRow, Popup};

    let mut app = app();
    let id = app.tabs()[app.active()].id;
    app.begin(Some("t1".into()));
    app.apply(event(
        2,
        "inbox",
        "inbox_queued",
        json!({"text": "item-two"}),
    ));
    app.apply(event(
        3,
        "inbox",
        "inbox_queued",
        json!({"text": "item-three"}),
    ));
    app.apply(event(
        4,
        "t1",
        "inbox_steered",
        json!({"text": "steer-from-t1", "target_turn": "t1"}),
    ));

    // Dirty inline edit blocks switching to another item via Popup::Inbox.
    app.editor.set("draft-orig");
    assert!(
        app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT))
            .is_empty()
    );
    assert_eq!(app.editor.text(), "item-three");
    app.key(key(KeyCode::Char('!')));
    app.find(id).unwrap().open_inbox();
    assert!(matches!(app.popups.last(), Some(Popup::Inbox(_))));
    app.key(key(KeyCode::Enter));
    assert!(matches!(app.popups.last(), Some(Popup::Inbox(_))));
    assert!(
        app.find(id)
            .unwrap()
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("未保存"))
    );
    app.key(key(KeyCode::Esc));

    // Discard dirty edit, start editing #2, then simulate an async Reply::Edited error
    // for another seq (#3): failed edit must go into edit.draft, not pollute #2's editor.
    assert!(app.key(key(KeyCode::Esc)).is_empty());
    assert_eq!(app.editor.text(), "draft-orig");
    app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT)); // #3
    app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT)); // #2
    assert_eq!(app.editor.text(), "item-two");
    let tab = app.find(id).unwrap();
    tab.reply(
        Reply::Edited {
            seq: 3,
            text: "lost-edit-3".into(),
            images: Vec::<EditorImage>::new(),
        },
        Err("already delivered".into()),
    );
    assert_eq!(tab.editor.text(), "item-two");
    assert!(tab.key(key(KeyCode::Esc), &mut Link::Ready).is_empty());
    assert!(tab.editor.text().contains("lost-edit-3"));
    assert!(tab.editor.text().contains("draft-orig"));

    // Turn t2 starts while #4 (steer from t1) stayed retained. Editing #4 and saving
    // must save as paused Queue rather than injecting into active turn t2.
    app.apply(event(5, "t1", "turn_finished", json!({})));
    app.begin(Some("t2".into()));
    app.editor.clear();
    app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT)); // #3
    app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT)); // #2
    app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT)); // #4 (steer from t1)
    assert_eq!(app.editor.text(), "steer-from-t1");
    app.editor.set("edited-old-steer");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::Send(
                super::state::InboxAction::Queue {
                    text,
                    replaces: Some(4),
                    preserve_paused: true,
                    ..
                },
                _,
            )
        )] if text == "edited-old-steer"
    ));

    // ScheduleRemove only clears countdown/row after RPC succeeds.
    let tab = app.find(id).unwrap();
    let resume_at = crate::schedule::now_millis() + 60_000;
    tab.parked_until = Some(resume_at);
    tab.park_schedule_id = Some("sched-park".into());
    tab.show_picker(
        PickerKind::Schedules,
        "定时任务",
        vec![PickerRow {
            id: "sched-park".into(),
            line: ratatui::text::Line::from("resume"),
            search: "resume".into(),
            group: None,
        }],
        0,
    );
    let effects = tab.key(key(KeyCode::Char('d')), &mut Link::Ready);
    assert!(matches!(
        effects.as_slice(),
        [Effect::ScheduleRemove(id)] if id == "sched-park"
    ));
    assert_eq!(tab.parked_until, Some(resume_at));
    assert_eq!(tab.park_schedule_id.as_deref(), Some("sched-park"));

    tab.schedule_removed("sched-park", Err("timeout".into()));
    assert_eq!(tab.parked_until, Some(resume_at));
    assert!(matches!(tab.popups.last(), Some(Popup::Picker(_))));

    tab.schedule_removed("sched-park", Ok(()));
    assert!(tab.parked_until.is_none());
    assert!(tab.park_schedule_id.is_none());
    assert!(tab.popups.is_empty());

    // Dismissed restore during an active queue edit merges into edit.draft, leaving
    // the currently edited item untouched; and /requeue preserves attached images.
    app.apply(event(
        20,
        "inbox",
        "inbox_queued",
        json!({"text": "withdrawn-A"}),
    ));
    app.apply(event(
        21,
        "inbox",
        "inbox_queued",
        json!({"text": "editing-B"}),
    ));
    app.editor.set("orig-draft");
    assert!(
        app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT))
            .is_empty()
    );
    assert_eq!(app.editor.text(), "editing-B");
    let tab = app.find(id).unwrap();
    tab.dismissed(20, "withdrawn-A".into(), true, Ok(Vec::new()));
    assert_eq!(tab.editor.text(), "editing-B");
    assert!(tab.key(key(KeyCode::Esc), &mut Link::Ready).is_empty());
    assert!(tab.editor.text().contains("withdrawn-A"));
    assert!(tab.editor.text().contains("orig-draft"));

    let requeue_img = crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: "rq-data".into(),
        name: Some("rq.png".into()),
    };
    app.editor.clear();
    app.editor.set("/requeue 21 updated ");
    app.find(id).unwrap().editor.attach(requeue_img);
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::Send(
                super::state::InboxAction::Queue {
                    replaces: Some(21),
                    preserve_paused: false,
                    images,
                    ..
                },
                _,
            )
        )] if images.len() == 1
    ));

    // Inbox popup keeps selected item by seq even when earlier items disappear, and
    // withdrawing the dirty currently-edited item merges once without duplicating raw text.
    let mut app2 = self::app();
    let id = app2.tabs()[app2.active()].id;
    app2.begin(Some("t1".into()));
    app2.apply(event(2, "inbox", "inbox_queued", json!({"text": "item-A"})));
    app2.apply(event(3, "inbox", "inbox_queued", json!({"text": "item-B"})));
    app2.apply(event(4, "inbox", "inbox_queued", json!({"text": "item-C"})));
    app2.find(id).unwrap().open_inbox();
    app2.key(key(KeyCode::Down)); // select item-B (#3)
    app2.apply(event(
        10,
        "inbox",
        "inbox_dismissed",
        json!({"source_seq": 2}),
    ));
    let effects = app2.key(key(KeyCode::Char('d')));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::Dismiss {
                seq: 3,
                restore: false,
                ..
            }
        )]
    ));
    app2.key(key(KeyCode::Esc));

    app2.editor.set("orig-draft");
    assert!(
        app2.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT))
            .is_empty()
    ); // edits item-C (#4)
    app2.editor.set("item-C-dirty");
    app2.find(id).unwrap().open_inbox();
    app2.key(key(KeyCode::Down)); // #3 -> #4 (item-C)
    let effects = app2.key(key(KeyCode::Char('w')));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::Dismiss {
                seq: 4,
                restore: false,
                ..
            }
        )]
    ));
    // Pressing Esc while the Dismiss RPC is in flight cancels the turn cleanly without
    // losing the merged draft (`queue_edit` was already folded back on 'w').
    assert!(matches!(
        app2.key(key(KeyCode::Esc)).as_slice(),
        [(_, Effect::Cancel { .. })]
    ));
    app2.apply(event(
        11,
        "inbox",
        "inbox_dismissed",
        json!({"source_seq": 4}),
    ));
    app2.find(id)
        .unwrap()
        .dismissed(4, "item-C".into(), false, Ok(Vec::new()));
    assert_eq!(app2.editor.text(), "item-C-dirty\n\norig-draft");
}

/// A wide character in the last column is wrapped onto the next row by the
/// terminal, over that row's card bar. ratatui's own wrapping put one there
/// when a long run of Chinese followed a one-column word.
#[test]
fn chinese_text_never_ends_in_the_last_column() {
    let text = "## 第三阶段：重点分析这些场景\n\n> 引用文字：这是一段很长的中文引用内容用来换行测试\n\n| 场景 | 重点检查 |\n| --- | --- |\n| 10_9_77380393650 | 为什么融合之后人数差异这么大 |\n\n这是一段很长的中文段落，包含标点、English words 和数字 12345，用来检查换行是否一致。\n\n- 列表项目一二三四五六七八九十\n\n```\n代码块里的中文内容很长很长很长很长很长\n```\n";
    for width in 20..=41u16 {
        let mut app = app();
        app.cfg.fullscreen = true;
        app.cells.push(Cell::Assistant {
            text: text.into(),
            head: true,
            at: String::new(),
        });
        app.name = Some("会话名称很长很长很长很长很长很长".into());
        let mut terminal = Terminal::new(TestBackend::new(width, 40)).unwrap();
        terminal
            .draw(|frame| view::fullscreen(&mut app, frame))
            .unwrap();
        let buffer = terminal.backend().buffer();
        // The conversation's last column, and the terminal's.
        let timeline = app.layout.timeline;
        for y in timeline.top()..timeline.bottom() {
            let last = buffer[(timeline.right() - 1, y)].symbol();
            assert!(
                ratatui::text::Span::raw(last).width() <= 1,
                "width {width}, row {y}: {last:?} ends in the last column"
            );
        }
        // Every row of the card keeps its bar.
        let rows: Vec<String> = (0..buffer.area.height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        let first = rows.iter().position(|row| row.starts_with("  ┃")).unwrap();
        let last = rows.iter().rposition(|row| row.starts_with("  ┃")).unwrap();
        assert!(
            rows[first..=last].iter().all(|row| row.starts_with("  ┃")),
            "width {width}: {rows:#?}"
        );
    }
}

#[test]
fn emoji_with_a_variation_selector_count_two_columns_when_wrapping() {
    let line = Line::from("⚠️ 注意：这是一段很长的中文内容用来检查换行不丢字。");
    for width in 20..=41u16 {
        let rows = super::cell::rows(std::slice::from_ref(&line), width);
        let text: String = (0..rows.area.height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| rows[(x, y)].symbol().to_owned())
            .filter(|symbol: &String| !symbol.trim().is_empty())
            .collect();
        assert!(
            text.contains("这是一段很长的中文内容用来检查换行不丢字。"),
            "width {width}: {text}"
        );
    }
}

#[test]
fn trailing_spaces_past_the_width_do_not_add_a_row() {
    let line = Line::from("abcd ");
    assert_eq!(
        super::cell::rows(std::slice::from_ref(&line), 4)
            .area
            .height,
        1
    );
}

fn drawn(app: &mut App, width: u16, height: u16) -> Vec<Vec<String>> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| view::fullscreen(app, frame)).unwrap();
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect()
        })
        .collect()
}

#[test]
fn mermaid_pager_keeps_the_conclusion_and_original_source() {
    let source = "flowchart TD\n  A[接收飞书私聊中的图片和文字消息] --> B{发送者是否获准访问}\n  B -->|是| C[下载图片并提取正文]\n  B -->|否| D[记录拒绝原因]\n  C --> E[汇总处理结果]\n  D --> E\n  E --> F[最后节点]\n";
    let mut app = app();
    app.cells.push(Cell::Assistant {
        text: format!("```mermaid\n{source}```\n\n结论仍在这里"),
        head: true,
        at: String::new(),
    });
    let mut inline = Screen::new(80, 16);
    inline.paint(&mut app);
    let history = inline.joined();
    assert!(history.contains("展开") && history.contains("结论仍在这里"));
    app.cfg.fullscreen = true;
    let screen = |app: &mut App, width| drawn(app, width, 16).concat().concat().replace(' ', "");
    for width in [80, 132, 180] {
        let before = screen(&mut app, width);
        assert!(
            before.contains("展开") && before.contains("结论仍在这里"),
            "{before}"
        );
        app.key(ctrl('x'));
        app.key(key(KeyCode::Char('m')));
        assert!(screen(&mut app, width).contains("接收飞书"));
        app.key(key(KeyCode::End));
        assert!(screen(&mut app, width).contains("最后节点"));
        app.key(key(KeyCode::Tab));
        assert!(screen(&mut app, width).contains("A[接收飞书"));
        let copied = app.key(key(KeyCode::Char('c')));
        assert!(matches!(copied.as_slice(), [(_, Effect::Copy(text))] if text == source));
        app.key(key(KeyCode::Tab));
        assert!(screen(&mut app, width).contains("接收飞书"));
        app.key(key(KeyCode::Esc));
        assert_eq!(screen(&mut app, width), before);
    }
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('m')));
    app.key(key(KeyCode::Tab));
    assert!(!screen(&mut app, 32).contains("获准访问"));
    for _ in 0..6 {
        app.key(key(KeyCode::Right));
    }
    assert!(screen(&mut app, 32).contains("获准访问"));
    app.key(key(KeyCode::Esc));

    app.cells.push(Cell::Assistant {
        text: "```mermaid\nnot-a-diagram\n```\n\n正文仍可阅读".into(),
        head: true,
        at: String::new(),
    });
    let invalid = screen(&mut app, 80);
    assert!(
        invalid.contains("解析失败") && invalid.contains("正文仍可阅读"),
        "{invalid}"
    );
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('m')));
    assert!(screen(&mut app, 80).contains("not-a-diagram"));
    app.key(key(KeyCode::Char('[')));
    assert!(screen(&mut app, 80).contains("接收飞书"));
}

#[test]
fn diagram_pager_dispatches_vector_actions_and_guards_stale_preview() {
    use super::{
        popup::{PagerSource, Popup},
        vector_diagram::{self, DiagramAction, DiagramOutput, DiagramResult},
    };
    use crate::images::ImageRef;
    let mut app = app();
    app.cfg.fullscreen = true;
    let first = "flowchart TD\n  A[起始节点] --> B[结束节点]\n";
    let second = "sequenceDiagram\n  用户->>系统: 请求\n";
    app.cells.push(Cell::Assistant {
        text: format!("```mermaid\n{first}```\n\n```mermaid\n{second}```"),
        head: true,
        at: String::new(),
    });
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('m')));
    let tab_a = app.id;

    let png = app.key(key(KeyCode::Char('p')));
    assert!(matches!(
        png.as_slice(),
        [(_, Effect::DiagramRender(job))]
            if job.tab == tab_a && job.action == DiagramAction::SavePng && job.source == second
    ));
    let svg = app.key(key(KeyCode::Char('v')));
    assert!(matches!(
        svg.as_slice(),
        [(_, Effect::DiagramRender(job))]
            if job.tab == tab_a && job.action == DiagramAction::SaveSvg && job.source == second
    ));

    let preview = app.key(key(KeyCode::Enter));
    assert!(matches!(
        preview.as_slice(),
        [(_, Effect::DiagramRender(job))]
            if job.tab == tab_a && job.action == DiagramAction::Preview && job.source == second
    ));
    let dark = !super::theme::is_light();
    let first_key = vector_diagram::render_key("mermaid", first, dark);
    let second_key = vector_diagram::render_key("mermaid", second, dark);
    let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(16, 16));
    let img_ref = ImageRef {
        sha256: second_key.clone(),
        mime: "image/png".into(),
        width: 16,
        height: 16,
        name: None,
    };

    // A stale preview for the other diagram must not hijack the viewer.
    app.diagram_done(DiagramResult {
        tab: tab_a,
        key: first_key,
        action: DiagramAction::Preview,
        outcome: Ok(DiagramOutput::Preview(img_ref.clone(), img.clone())),
    });
    assert!(app.pictures.preview.is_none());

    app.diagram_done(DiagramResult {
        tab: tab_a,
        key: second_key.clone(),
        action: DiagramAction::Preview,
        outcome: Ok(DiagramOutput::Preview(img_ref.clone(), img.clone())),
    });
    assert_eq!(
        app.pictures.preview.as_ref().map(|r| r.sha256.as_str()),
        Some(second_key.as_str())
    );
    app.key(key(KeyCode::Esc));
    assert!(app.pictures.preview.is_none());
    assert!(matches!(
        app.popups.last(),
        Some(Popup::Pager(p)) if matches!(p.source, PagerSource::Diagrams { .. })
    ));

    // Pressing `i` again reuses the cached DynamicImage without re-dispatching.
    assert!(app.key(key(KeyCode::Char('i'))).is_empty());
    assert!(app.pictures.preview.is_some());
    app.key(key(KeyCode::Esc));

    // Switching to tab B keeps tab A's save hint on tab A and blocks tab A's preview from hijacking B.
    app.new_tab(None);
    app.hint = Some("标签 B 提示".into());
    app.diagram_done(DiagramResult {
        tab: tab_a,
        key: second_key.clone(),
        action: DiagramAction::SavePng,
        outcome: Ok(DiagramOutput::Saved("已保存 A.png".into())),
    });
    assert_eq!(app.hint.as_deref(), Some("标签 B 提示"));
    app.diagram_done(DiagramResult {
        tab: tab_a,
        key: second_key.clone(),
        action: DiagramAction::Preview,
        outcome: Ok(DiagramOutput::Preview(img_ref.clone(), img.clone())),
    });
    assert!(app.pictures.preview.is_none());
    assert_eq!(
        app.find(tab_a).unwrap().hint.as_deref(),
        Some("已保存 A.png")
    );
    app.switch(0);

    // Closing the pager before preview arrives discards the preview.
    app.key(key(KeyCode::Esc));
    app.diagram_done(DiagramResult {
        tab: tab_a,
        key: second_key,
        action: DiagramAction::Preview,
        outcome: Ok(DiagramOutput::Preview(img_ref, img)),
    });
    assert!(app.pictures.preview.is_none());
}

#[test]
fn the_conversation_and_the_input_keep_to_max_width_and_a_margin() {
    let text =
        "这是一段很长的中文段落，包含标点、English words 和数字 12345，用来填满每一行。".repeat(8);
    let mut app = app();
    app.cfg.fullscreen = true;
    app.cells.push(Cell::Assistant {
        text,
        head: true,
        at: String::new(),
    });

    // A 300 column terminal: the column is 120 wide and starts at the left margin. The tab
    // bar, the status/info bar and the input span the screen inside the margin.
    // Of 30 rows: 0 tabs, 1..24 conversation, 25 status, 26..28 input, 29 hints.
    let rows = drawn(&mut app, 300, 30);
    let column = |row: &Vec<String>| {
        let first = row.iter().position(|s| s != " ");
        let last = row.iter().rposition(|s| s != " ");
        first.zip(last)
    };
    for (y, row) in rows.iter().enumerate().take(25).skip(1) {
        let body = &row[..123];
        if let Some((first, last)) = column(&body.to_vec()) {
            assert!(first >= 2 && last < 122, "row {y}: {first}..{last}");
        }
    }
    let bar = rows
        .iter()
        .find(|row| row.contains(&"┃".to_owned()))
        .unwrap();
    assert_eq!(bar.iter().position(|s| s == "┃"), Some(2));
    // The input has no border: its prompt sits in the first two columns of
    // its first row, and the row above it is the status bar.
    assert_eq!(rows[27][2], "›");
    assert_eq!(rows[0][2], "1");
    assert_eq!(rows[25][2], "●");

    // Without a limit on a wide terminal, the text stops before the right sidebar divider.
    app.cfg.max_width = 0;
    let rows = drawn(&mut app, 300, 30);
    let widest = rows[1..25]
        .iter()
        .filter_map(|row| column(&row[..258].to_vec()))
        .map(|(_, last)| last)
        .max();
    assert!(
        widest.is_some_and(|last| (246..258).contains(&last)),
        "{widest:?}"
    );

    // On a terminal narrower than the sidebar threshold, the text runs to the right margin.
    let rows = drawn(&mut app, 100, 30);
    let widest = rows[1..25]
        .iter()
        .filter_map(column)
        .map(|(_, last)| last)
        .max();
    assert!(
        widest.is_some_and(|last| (90..98).contains(&last)),
        "{widest:?}"
    );

    // A 40 column terminal keeps two columns free on each side.
    let rows = drawn(&mut app, 40, 30);
    for y in (1..25).chain(25..29) {
        for x in [0, 1, 38, 39] {
            assert_eq!(rows[y][x], " ", "row {y}, column {x}: {:?}", rows[y]);
        }
    }
    assert!(rows[1..25].iter().any(|row| row[2] == "┃"));
    assert_eq!(rows[27][2], "›");
}

#[test]
fn the_overview_shows_running_jobs_beside_the_column_or_over_its_corner() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.changes = Some((12, 3));
    app.context_tokens = 25_000;
    app.apply(event(
        1,
        "t1",
        "process_started",
        json!({"id": "p1", "command": "sleep 5", "started_at": crate::schedule::now_millis()}),
    ));
    let overview_at = |rows: &[Vec<String>]| {
        rows.iter().skip(1).find_map(|row| {
            row.windows(8)
                .position(|w| w.iter().map(String::as_str).collect::<String>() == "Overview")
        })
    };

    // Wide terminal (>= 132): split right sidebar with divider, Overview, context, jobs, and changes.
    let rows = drawn(&mut app, 140, 30);
    let x = overview_at(&rows).expect("sidebar");
    assert!(x >= 104, "{x}");
    assert_eq!(rows[1][x - 2], "│");
    let joined: String = rows.iter().map(|r| r.concat().replace(' ', "")).collect();
    assert!(joined.contains("sleep5"), "{joined}");
    assert!(joined.contains("+12"), "{joined}");
    assert!(joined.contains("25%"), "{joined}");

    // Narrow terminal (< 132): sidebar closes cleanly instead of overlapping conversation.
    assert_eq!(overview_at(&drawn(&mut app, 100, 30)), None);
    assert_eq!(overview_at(&drawn(&mut app, 40, 30)), None);
}

#[test]
fn compact_bar_stays_within_two_lines_and_status_overview_renders_sections() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.branch = Some("main".into());
    app.changes = Some((5, 2));
    app.context_tokens = 12_000;
    app.spent = Some(0.123);
    app.apply(event(
        1,
        "t1",
        "model_usage",
        json!({"input_tokens": 1000, "cached_input_tokens": 600, "output_tokens": 50}),
    ));
    app.apply(event(
        2,
        "t1",
        "todo_updated",
        json!({"items": [{"id": 1, "text": "check bar", "status": "in_progress"}]}),
    ));

    // Quiet: only 1 bar row between timeline and input (row 25 = bar, row 26 = input).
    let rows = drawn(&mut app, 100, 30);
    assert_eq!(rows[25][2], "●");
    assert_eq!(rows[27][2], "›");

    // Dynamic items (hint + job + queued message): at most 2 rows above input box.
    app.hint = Some("已保存".into());
    app.apply(event(
        3,
        "t1",
        "process_started",
        json!({"id": "p1", "command": "cargo test", "started_at": crate::schedule::now_millis()}),
    ));
    app.apply(event(4, "t1", "inbox_queued", json!({"text": "follow up"})));
    let rows = drawn(&mut app, 100, 30);
    let dyn_row = rows[24].concat().replace(' ', "");
    assert!(dyn_row.contains("后台1"), "{dyn_row}");
    assert!(dyn_row.contains("待交付·1"), "{dyn_row}");
    assert_eq!(rows[25][2], "●");
    assert_eq!(rows[27][2], "›");

    // Fullscreen /status Overview includes session, context, todo, jobs, mcp, daemon, and usage windows.
    let overview = super::driver::StatusOverview {
        daemon: crate::rpc::types::DaemonStatusResult {
            pid: 42,
            version: "0.4.2".into(),
            build: "b1".into(),
            build_match: true,
            started_at: 0,
            uptime_ms: 5_000,
            busy_ms: 1_000,
            last_activity_at: None,
            process: Default::default(),
            counts: Default::default(),
            usage: vec![crate::rpc::types::UsageWindow {
                window: "31d".into(),
                requests: 3,
                input_tokens: 2_340_000_000,
                cached_input_tokens: 1_048_576,
                cache_creation_tokens: 0,
                output_tokens: 50,
                cost_usd: Some(0.123),
            }],
            sessions: vec![],
            bridges: vec![crate::rpc::types::BridgeStatusInfo {
                name: "feishu".into(),
                command: "praxis-feishu".into(),
                state: crate::rpc::types::BridgeState::Running,
                pid: Some(1234),
                started_at: Some(0),
                exited_at: None,
                detail: None,
                log_path: "/tmp/bridge-feishu.log".into(),
                log_bytes: 512,
            }],
            logs: crate::rpc::types::DaemonLogStats {
                file: "/tmp/logs/praxis.log".into(),
                file_level: "info".into(),
                stderr_level: "warn".into(),
                stdout_level: "off".into(),
                rotation: "daily".into(),
                max_files: 7,
                files: 2,
                total_bytes: 2048,
                latest_file: Some("/tmp/logs/praxis.2026-12-17.log".into()),
                latest_bytes: 1024,
                daemon_stderr_bytes: 128,
                counts: crate::rpc::types::LogLevelCounts {
                    error: 1,
                    warn: 2,
                    info: 5,
                    debug: 0,
                    trace: 0,
                },
            },
            system: Default::default(),
            runtime: Default::default(),
        },
        show: Some(json!({
            "session_id": "s1",
            "capabilities": [
                {"name":"jobs.start","available":true,"help":"help(praxis.jobs.start)"},
                {"name":"mcp.tools","available":false,"reason":"未授权","help":"await praxis.mcp.servers()"}
            ],
            "model": "local/model",
            "effort": "high",
            "mode": "build",
            "sandbox": "workspace-write",
            "last_seq": 4,
            "pending": 1,
            "goal": null,
            "auto": null,
        })),
        usage: Some(json!({
            "requests": [{}],
            "compactions": 0,
            "input_tokens": 1000,
            "cached_input_tokens": 600,
            "output_tokens": 50,
            "cost_usd": 0.123,
            "unpriced_requests": 0,
            "first_token_ms": 120,
            "tool_calls": 1,
            "tool_ms": 40,
        })),
        context: Some(json!({
            "estimated_tokens": 12000,
            "input_budget": 90000,
            "context_window": 100000,
            "reserve_output_tokens": 10000,
            "compacted_through_seq": null,
            "folded_through_seq": 0,
            "documents": [],
            "pinned": [],
        })),
        mcp: Some(json!({"servers": [{"name": "magpie", "transport": "stdio", "enabled": true}]})),
        quotas: vec![],
    };
    app.capabilities = overview.show.as_ref().unwrap()["capabilities"].clone();
    app.key(key(KeyCode::F(1)));
    let Some(popup::Popup::Pager(pager)) = app.popups.last() else {
        panic!("expected help");
    };
    let popup::PagerSource::Lines(lines) = &pager.source else {
        panic!("expected help text");
    };
    assert!(
        lines
            .iter()
            .any(|line| line.to_string().contains("mcp.tools · 未授权"))
    );
    app.key(key(KeyCode::Esc));
    let rendered: String = view::status_overview_lines(&app, &app.tabs()[app.active()], &overview)
        .into_iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("│ Window ┆"), "{rendered}");
    for needle in [
        "2.34B",
        "1.05M",
        "current session",
        "~12K / 100K window tokens",
        "check bar",
        "cargo test",
        "jobs.start · 可用 · help(praxis.jobs.start)",
        "mcp.tools · 未授权",
        "magpie [stdio, enabled]",
        "Bridge 服务",
        "feishu · running · pid 1234",
        "daemon running · pid 42",
        "日志统计",
        "files 2 (0.0 MiB)",
        "events error=1 · warn=2 · info=5",
        "process:",
        "31d",
    ] {
        assert!(
            rendered.contains(needle),
            "missing {needle} in:\n{rendered}"
        );
    }
}

#[test]
fn esc_closes_the_help_of_a_command_being_typed_before_it_cancels_the_turn() {
    let mut app = app();
    app.busy = true;
    app.turn_id = Some("t1".into());
    app.editor.set("/steer abc");
    assert!(!app.menu_items().0.is_empty());
    assert!(app.key(key(KeyCode::Esc)).is_empty());
    assert!(app.menu_items().0.is_empty());
    // With the help closed, Esc cancels the turn as before.
    assert!(matches!(
        app.key(key(KeyCode::Esc)).as_slice(),
        [(_, Effect::Cancel { .. })]
    ));
    let mut app = self::app();
    app.editor.set("/ver");
    assert_eq!(
        app.menu_items().0[0],
        ("/version".to_owned(), "显示版本".to_owned())
    );
}

#[test]
fn dollar_skill_completion_inserts_skill_without_submitting() {
    let mut app = app();
    app.set_skills(vec![
        (
            "praxis-python".into(),
            "Use the embedded praxis module".into(),
        ),
        ("counterweight".into(), "Proportional edits".into()),
    ]);
    app.editor.set("use $prax");
    let (items, _) = app.menu_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].0, "$praxis-python");

    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert_eq!(app.editor.text(), "use $praxis-python ");
    assert!(app.menu_items().0.is_empty());

    app.editor.set("check $");
    assert_eq!(app.menu_items().0.len(), 2);
    assert!(app.key(key(KeyCode::Esc)).is_empty());
    assert!(app.menu_items().0.is_empty());

    app.set_skills(vec![
        ("review.v2".into(), "Dotted skill".into()),
        ("代码审查".into(), "CJK skill".into()),
    ]);
    app.editor.set("run $re");
    app.key(key(KeyCode::Char('v')));
    assert_eq!(app.menu_items().0.len(), 1);
    assert_eq!(app.menu_items().0[0].0, "$review.v2");
    assert!(
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
            .is_empty()
    );
    assert_eq!(app.editor.text(), "run $rev\n");
}

#[test]
fn narrow_labels_keep_filenames_and_versions() {
    assert_eq!(
        view::elide_middle("C:\\very-long-path\\文件.rs", 10),
        "C:…文件.rs"
    );
    assert!(view::elide_middle("provider/model-name-261214", 16).ends_with("-261214"));
    assert_eq!(view::elide_middle("abc", 0), "");
}

#[test]
fn inline_model_search_keeps_the_draft() {
    let mut app = app();
    app.editor.set("/model");
    assert!(!app.sync_model_preview());
    app.editor.set("/model ");
    assert!(app.sync_model_preview());
    app.model_preview = Some(vec![
        popup::model_row("p/fast", "p/fast", true, false),
        popup::model_row("p/deep", "p/deep", true, false),
    ]);
    assert_eq!(app.menu_items().0.len(), 2);
    for c in "dee".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    assert!(!app.sync_model_preview());
    assert_eq!(app.menu_items().0[0].0, "p/deep");
    app.key(key(KeyCode::Tab));
    assert_eq!(app.editor.text(), "/model p/deep");
    assert!(
        matches!(app.key(key(KeyCode::Enter)).as_slice(), [(_,Effect::Control{op:crate::ControlOp::SetModel(id),..})] if id=="p/deep")
    );
    app.editor.set("/models");
    assert!(!app.sync_model_preview());
    assert!(app.model_preview.is_none());
}

#[test]
fn model_picker_pages_and_ranks_the_search() {
    let mut app = app();
    let mut rows: Vec<PickerRow> = (0..35)
        .map(|n| {
            popup::model_row(
                &format!("p/model-{n}"),
                &format!("p/model-{n}"),
                true,
                n == 23,
            )
        })
        .collect();
    rows.push(popup::model_row(
        "anthropic/claude-sonnet-4",
        "anthropic/claude-sonnet-4 claude-sonnet-4 anthropic",
        true,
        false,
    ));
    rows.push(popup::model_row(
        "anthropic/claude-opus-4",
        "anthropic/claude-opus-4 claude-opus-4 anthropic",
        true,
        false,
    ));
    // 35 models and two more: the model picker opens on the current one.
    app.show_picker(PickerKind::Models, "模型", rows, 23);
    let Some(popup::Popup::Picker(picker)) = app.popups.last_mut() else {
        panic!("no picker");
    };
    picker.page.set(10);
    assert_eq!(super::list::page_of(23, 35, 10), (3, 4));
    assert_eq!(super::list::page(23, 35, 10), 20..30);
    picker.turn(true);
    assert_eq!(picker.selected, 33);
    picker.turn(true);
    assert_eq!(picker.selected, 36);
    picker.filter = "son 4".into();
    assert_eq!(picker.visible()[0].id, "anthropic/claude-sonnet-4");
}

#[test]
fn session_picker_groups_by_workspace_and_selection_skips_headings() {
    let info = |id: &str, title: &str, workspace: &str| popup::SessionInfo {
        unread_count: 0,
        id: id.into(),
        title: title.into(),
        name: None,
        workspace: workspace.into(),
        busy: false,
        waiting: false,
        failed: false,
        pending: 0,
        children: 0,
        backend: None,
        backend_profile: None,
        archived: false,
    };
    // The driver hands the rows over grouped: this workspace first.
    let rows = vec![
        popup::session_row(&info("a1", "fix parser", "/w/here")),
        popup::session_row(&info("a2", "write docs", "/w/here")),
        popup::session_row(&info("b1", "parser bench", "/w/other")),
    ];
    let mut app = app();
    app.show_picker(PickerKind::Sessions, "会话", rows, 0);
    let Some(popup::Popup::Picker(picker)) = app.popups.last_mut() else {
        panic!("no picker");
    };
    let heads = |picker: &popup::Picker| -> Vec<String> {
        picker
            .entries()
            .0
            .iter()
            .map(|entry| match entry {
                popup::Entry::Heading(group, count) => format!("# {group} {count}"),
                popup::Entry::Row(_, row) => row.id.clone(),
            })
            .collect()
    };
    assert_eq!(
        heads(picker),
        ["# /w/here 2", "a1", "a2", "# /w/other 1", "b1"]
    );
    picker.page.set(2);
    picker.step(true);
    picker.step(true);
    assert_eq!(picker.current().unwrap().id, "b1");
    // Pages of two lines: [heading, a1] [a2, heading] [b1]. PgDn that lands
    // on a heading at the end of a page stays on that page.
    picker.selected = 0;
    picker.turn(true);
    assert_eq!(picker.current().unwrap().id, "a2");
    picker.turn(true);
    assert_eq!(picker.current().unwrap().id, "b1");
    // PgUp that lands on a heading goes on backward, not forward again.
    picker.page.set(1);
    picker.selected = 2;
    picker.turn(false);
    assert_eq!(picker.current().unwrap().id, "a2");
    // A query keeps the groups that still have a match.
    picker.filter = "other".into();
    assert_eq!(heads(picker), ["# /w/other 1", "b1"]);
    picker.filter = "parser".into();
    assert_eq!(heads(picker), ["# /w/here 1", "a1", "# /w/other 1", "b1"]);
}

#[test]
fn timeline_keys_jump_to_the_start_the_latest_reply_and_the_end() {
    let mut app = app();
    app.cfg.fullscreen = true;
    let user = |text: &str| Cell::User {
        text: text.into(),
        seq: None,
        at: String::new(),
        sender: None,
        origin: None,
        images: Vec::new(),
    };
    for turn in 0..6 {
        app.cells
            .push(user(&format!("question {turn} keyword{turn}")));
        let text = (0..8)
            .map(|n| format!("line {turn}-{n}"))
            .collect::<Vec<_>>();
        app.cells.push(Cell::Assistant {
            text: text.join("\n\n"),
            head: true,
            at: String::new(),
        });
    }
    let screen = |app: &mut App| {
        drawn(app, 80, 20)
            .iter()
            .map(|row| row.concat())
            .collect::<Vec<_>>()
    };
    let leader = |app: &mut App, ch| {
        app.key(ctrl('x'));
        app.key(key(KeyCode::Char(ch)));
    };
    assert!(screen(&mut app).iter().any(|row| row.contains("line 5-7")));

    leader(&mut app, 'o');
    for ch in "keyword2".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    app.key(key(KeyCode::Enter));
    assert!(
        screen(&mut app)[1..4]
            .iter()
            .any(|row| row.contains("line 2-0"))
    );

    leader(&mut app, 'o');
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    let rows = screen(&mut app);
    assert!(
        rows[1..4].iter().any(|row| row.contains("line 4-0")),
        "{rows:#?}"
    );
    let resized = drawn(&mut app, 50, 20);
    assert!(
        resized[1..4]
            .iter()
            .any(|r| r.concat().contains("line 4-0"))
    );
    app.key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::ALT));
    assert!(
        screen(&mut app)[1..4]
            .iter()
            .any(|row| row.contains("line 3-0"))
    );
    let start = app.timeline.scroll;
    app.key(key(KeyCode::PageUp));
    assert_eq!(
        start - app.timeline.scroll,
        usize::from(app.layout.timeline.height - 1)
    );

    leader(&mut app, 'g');
    let rows = screen(&mut app);
    assert!(
        rows[1..4].iter().any(|row| row.contains("question 0")),
        "{rows:#?}"
    );

    leader(&mut app, 'r');
    let rows = screen(&mut app);
    assert!(
        rows[1..4].iter().any(|row| row.contains("line 5-0")),
        "{rows:#?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains("line 4-7")),
        "{rows:#?}"
    );

    leader(&mut app, 'g');
    leader(&mut app, 'G');
    app.cells.push(user("question 6"));
    assert!(
        screen(&mut app)
            .iter()
            .any(|row| row.contains("question 6"))
    );
}

fn exec_rows(output: &str, detail: Detail) -> Vec<String> {
    let code = (1..=30)
        .map(|n| format!("code {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let payload = json!({
        "duration_ms": 5,
        "output": json!({"exitCode": 0, "output": output}).to_string(),
    });
    let cell = Cell::Exec(Exec::finished("python", code, &payload));
    cell.lines(80, None, detail, false)
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect()
}

/// The fixed input of §2.7: a question, two successful shells, a thought,
/// a successful python, a failed test and a reply, applied as events.
fn four_level_app() -> App {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.apply(event(
        1,
        "t1",
        "user_message",
        json!({"content": "查一下重连后为什么会重复收到回复"}),
    ));
    for (seq, call, command, exit, output) in [
        (2, "c1", "rg -n turn_finished src/tui/state.rs", 0, ""),
        (4, "c2", "sed -n 850,950p src/tui/state.rs", 0, ""),
        (7, "c3", "check_events()", 0, ""),
        (8, "c4", "cargo test --test tui", 1, "expected 1, got 3"),
    ] {
        app.apply(event(
            seq,
            "t1",
            "execution_started",
            json!({"call_id": call, "command": command}),
        ));
        app.apply(event(
            seq + 10,
            "t1",
            "execution_finished",
            json!({
                "call_id": call,
                "duration_ms": 1200,
                "output": json!({"exitCode": exit, "output": output}).to_string(),
            }),
        ));
    }
    app
}

fn timeline_text(app: &mut App, width: u16, height: u16) -> (Vec<String>, usize) {
    let rows = drawn(app, width, height);
    let text = rows.iter().map(|row| row.concat()).collect::<Vec<_>>();
    let used = text
        .iter()
        .position(|row| row[2..].starts_with("●"))
        .unwrap_or(text.len());
    (text, used - 1)
}

/// The rows without the placeholder spaces behind wide characters.
fn dense(rows: &[String]) -> String {
    rows.join("\n").replace(' ', "")
}

/// The rows of the timeline that hold something.
fn inked(rows: &[String]) -> usize {
    rows.iter().filter(|row| !row.trim().is_empty()).count()
}

#[test]
fn keyboard_selection_uses_screen_rows_after_wrapped_text() {
    let mut app = four_level_app();
    app.cells.insert(
        0,
        Cell::Assistant {
            text: "长段文字".repeat(200),
            head: true,
            at: String::new(),
        },
    );
    timeline_text(&mut app, 80, 30);
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('v')));
    app.key(key(KeyCode::Enter));
    let (rows, _) = timeline_text(&mut app, 80, 30);
    assert!(
        rows.iter()
            .any(|row| row.contains("›") && row.contains("cargo test"))
    );
}

#[test]
fn one_call_opens_on_its_own_and_stays_open_after_the_level_changes() {
    let mut app = four_level_app();
    // Summary: one group of three, the failure on its own with its reason.
    let (text, used) = timeline_text(&mut app, 80, 30);
    let (raw, body) = (text[1..used].join("\n"), dense(&text[1..used]));
    assert_eq!(body.matches("次调用").count(), 1, "{raw}");
    assert!(body.contains("3次调用·最近Shell"), "{raw}");
    assert!(raw.contains("! Shell"), "{raw}");
    assert!(raw.contains("expected 1, got 3"), "{raw}");
    assert!(!raw.contains("rg -n"), "{raw}");
    let summary_rows = inked(&text[1..used]);

    // Ctrl+X v selects a call on screen; Enter opens it.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('v')));
    let selected = app.body.expect("a call is selected");
    assert!(
        matches!(app.cells.get(selected), Some(Cell::Exec(_))),
        "{selected}"
    );
    app.key(key(KeyCode::Enter));
    let (text, used) = timeline_text(&mut app, 80, 30);
    let (raw, body) = (text[1..used].join("\n"), dense(&text[1..used]));
    // The open call shows its code; the success group is still one line.
    assert!(raw.contains("cargo test --test tui"), "{raw}");
    assert_eq!(body.matches("次调用").count(), 1, "{raw}");
    assert!(inked(&text[1..used]) > summary_rows, "{raw}");
    assert!(body.contains("结果"), "{raw}");
    // The selected record's bar is a `›` on every row it takes.
    assert!(
        raw.lines().filter(|line| line.starts_with("  ›")).count() >= 4,
        "{raw}"
    );
    // It stays open after the call is finished again and the level cycles.
    app.key(key(KeyCode::Esc));
    assert_eq!(app.body, None);
    for _ in 0..4 {
        app.key(ctrl('o'));
    }
    assert_eq!(app.detail, Detail::Summary);
    // Ctrl+O clears the local override, so the group is whole again.
    let (text, used) = timeline_text(&mut app, 80, 30);
    assert_eq!(inked(&text[1..used]), summary_rows, "{:?}", &text[1..used]);
}

#[test]
fn body_selection_without_calls_keeps_the_input_and_says_so() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.editor.set("typing");
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('v')));
    assert_eq!(app.body, None);
    assert_eq!(
        app.tabs()[app.active()].hint.as_deref(),
        Some("没有可展开的记录")
    );
    // The keys keep going to the input.
    app.key(key(KeyCode::Char('!')));
    assert_eq!(app.editor.text(), "typing!");
    // Body selection never reaches the editor: Esc leaves the turn alone.
    let mut app = four_level_app();
    app.busy = true;
    app.turn_id = Some("t1".into());
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('v')));
    let first = app.body.expect("a call is selected");
    app.key(key(KeyCode::Up));
    let moved = app.body.expect("still selected");
    assert!(moved < first, "{first} -> {moved}");
    assert!(matches!(app.cells.get(moved), Some(Cell::Exec(_))));
    app.key(key(KeyCode::Esc));
    assert!(app.busy, "Esc left the turn running");
    assert_eq!(app.body, None);
}

#[test]
fn a_click_opens_the_call_under_it_and_a_drag_does_not() {
    let mut app = four_level_app();
    let (text, _) = timeline_text(&mut app, 80, 30);
    let row = text
        .iter()
        .position(|row| dense(std::slice::from_ref(row)).contains("3次调用"))
        .unwrap();
    let area = app.layout.timeline;
    // A click (down and up at the same cell) on the group opens its last call.
    let at = Position::new(area.x + 4, row as u16);
    click(&mut app, MouseEventKind::Down(MouseButton::Left), at);
    click(&mut app, MouseEventKind::Up(MouseButton::Left), at);
    let (text, _) = timeline_text(&mut app, 80, 30);
    assert!(
        text.iter().any(|row| row.contains("check_events()")),
        "{text:#?}"
    );
    // A drag from the group to the right edge copies instead.
    let row = text
        .iter()
        .position(|row| dense(std::slice::from_ref(row)).contains("3次调用"))
        .unwrap();
    let from = Position::new(area.x + 2, row as u16);
    let to = Position::new(area.right() - 1, row as u16);
    click(&mut app, MouseEventKind::Down(MouseButton::Left), from);
    click(&mut app, MouseEventKind::Drag(MouseButton::Left), to);
    let effects = click(&mut app, MouseEventKind::Up(MouseButton::Left), to);
    assert!(
        effects
            .iter()
            .any(|(_, effect)| matches!(effect, Effect::Copy(_))),
        "{:#?}",
        effects
            .iter()
            .map(|(id, effect)| (*id, matches!(effect, Effect::Copy(_))))
            .collect::<Vec<_>>()
    );
    // Still exactly one call open.
    assert_eq!(app.tabs()[app.active()].exec_open.len(), 1);
}

#[test]
fn scrolling_away_keeps_the_view_and_counts_what_arrives_until_the_end() {
    let mut app = app();
    app.cfg.fullscreen = true;
    let user = |text: &str| Cell::User {
        text: text.into(),
        seq: None,
        at: String::new(),
        sender: None,
        origin: None,
        images: Vec::new(),
    };
    for turn in 0..6 {
        app.cells.push(user(&format!("question {turn}")));
        app.cells.push(Cell::Assistant {
            text: (0..8)
                .map(|n| format!("line {turn}-{n}"))
                .collect::<Vec<_>>()
                .join("\n\n"),
            head: true,
            at: String::new(),
        });
    }
    // Away from the end: one page up from the last page.
    drawn(&mut app, 80, 20);
    app.key(key(KeyCode::PageUp));
    let before = app.timeline.scroll;
    assert_ne!(before, usize::MAX);
    // Two replies and three calls finish: the view does not move, the count is five.
    for n in 6..8 {
        app.apply(event(
            i64::from(n) * 100,
            &format!("t{n}"),
            "model_output",
            json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": format!("reply {n}")}]}]),
        ));
    }
    for n in 0..3 {
        app.apply(event(
            900 + n,
            "t6",
            "execution_finished",
            json!({"call_id": format!("c{n}"), "output": json!({"exitCode": 0}).to_string()}),
        ));
    }
    let (text, _) = timeline_text(&mut app, 80, 20);
    assert_eq!(app.timeline.scroll, before);
    assert_eq!(app.tabs()[app.active()].unread, 5, "{text:#?}");
    assert!(dense(&text).contains("5条新内容"), "{text:#?}");
    // Resize: the same record stays at the top of the view.
    drawn(&mut app, 50, 20);
    assert!(
        timeline_text(&mut app, 50, 20)
            .0
            .iter()
            .any(|row| row.contains("line 4-7")),
        "{:?}",
        app.timeline.scroll
    );
    // Back to the end settles the count and shows what arrived.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('G')));
    let (text, _) = timeline_text(&mut app, 80, 20);
    assert_eq!(app.timeline.scroll, usize::MAX);
    assert_eq!(app.tabs()[app.active()].unread, 0);
    assert!(text.iter().any(|row| row.contains("reply 7")), "{text:#?}");
    assert!(!dense(&text).contains("条新内容"));
}

#[test]
fn a_draft_with_images_and_cursor_comes_back_when_the_session_is_reopened() {
    let mut app = app();
    app.editor.set("first line\nsecond");
    app.editor.attach(crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: "AAAA".into(),
        name: Some("a.png".into()),
    });
    let id = app.tabs()[app.active()].id;
    let tab = app.find(id).unwrap();
    let mut snapshot = tab.editor.snapshot();
    snapshot.cursor = (1, 4);
    tab.editor.restore_snapshot(snapshot);
    let cursor = tab.editor.cursor();
    app.key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT));
    assert_eq!(app.tabs().len(), 1);
    assert!(app.tabs()[app.active()].editor.is_blank());
    app.open_tab("s1".into(), (None, None), Vec::new());
    let tab = &app.tabs()[app.active()];
    assert_eq!(tab.session.as_deref(), Some("s1"));
    assert!(
        tab.editor.text().contains("[image #1]"),
        "{}",
        tab.editor.text()
    );
    assert_eq!(tab.editor.attached().len(), 1);
    assert_eq!(tab.editor.cursor(), cursor, "{cursor:?}");
}

#[test]
fn inline_expand_shows_the_latest_call_in_a_pager_and_keeps_the_draft() {
    let mut app = four_level_app();
    app.cfg.fullscreen = false;
    app.key(key(KeyCode::Char('/')));
    for ch in "expand".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    app.key(key(KeyCode::Enter));
    let text = |app: &mut App| {
        drawn(app, 80, 24)
            .iter()
            .map(|row| row.concat())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let shown = text(&mut app);
    assert!(
        dense(std::slice::from_ref(&shown)).contains("执行记录"),
        "{shown}"
    );
    assert!(shown.contains("cargo test"), "{shown}");
    assert!(shown.contains("expected 1, got 3"), "{shown}");
    assert!(app.editor.text().is_empty(), "the command was consumed");
    // A draft that arrives while the pager is open is left alone by Esc.
    app.editor.set("draft stays");
    app.key(key(KeyCode::Esc));
    assert!(app.tabs()[app.active()].popups.is_empty());
    assert_eq!(app.editor.text(), "draft stays");
    assert!(!app.busy, "Esc closed the pager only");
}

#[test]
fn fullscreen_stream_is_visible_before_the_turn_finishes() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.busy = true;
    delta(&mut app, "STREAM-IN-PROGRESS");
    let (rows, _) = timeline_text(&mut app, 80, 30);
    assert!(dense(&rows).contains("STREAM-IN-PROGRESS"), "{rows:?}");
}

#[test]
fn a_trailing_success_group_opens_its_calls_and_each_call_is_found_on_its_own() {
    // The group before the reply is the last one, so it is the "open" group
    // the timeline keeps rebuilding; then a reply follows and a new group
    // starts, which is the tail the layout used to draw without `starts`.
    let mut app = app();
    app.cfg.fullscreen = true;
    app.apply(event(
        1,
        "t1",
        "user_message",
        json!({"content": "question"}),
    ));
    for (seq, call, command) in [
        (2, "c1", "first-command"),
        (4, "c2", "second-command"),
        (6, "c3", "third-command"),
    ] {
        app.apply(event(
            seq,
            "t1",
            "execution_started",
            json!({"call_id": call, "command": command}),
        ));
        app.apply(event(
            seq + 10,
            "t1",
            "execution_finished",
            json!({"call_id": call, "output": json!({"exitCode": 0, "output": format!("out {call}")}).to_string()}),
        ));
    }
    // A folded thought after the third success must not take the heading's click.
    app.cells.push(Cell::Reasoning("next step".into()));
    app.busy = true;
    let (text, _) = timeline_text(&mut app, 80, 30);
    assert!(dense(&text).contains("3次调用"), "{text:#?}");
    // Open the first of the three by keyboard: Enter on the selected one.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('v')));
    let selected = app.body.expect("a call is selected");
    assert_eq!(
        selected, 3,
        "the latest call on screen is the last of the group"
    );
    // Move up twice to the first call of the group and open it.
    app.key(key(KeyCode::Up));
    app.key(key(KeyCode::Up));
    assert_eq!(app.body, Some(1));
    app.key(key(KeyCode::Enter));
    let tab = &app.tabs()[app.active()];
    let keys: Vec<_> = tab.exec_open.iter().cloned().collect();
    assert_eq!(
        keys,
        vec![(12, Some("c1".into()))],
        "exactly the first call"
    );
    let (text, _) = timeline_text(&mut app, 80, 30);
    // The group is still one line; the open call is drawn under it.
    assert_eq!(dense(&text).matches("次调用").count(), 1, "{text:#?}");
    assert!(
        text.iter().any(|row| row.contains("first-command")),
        "{text:#?}"
    );
    assert!(
        !text.iter().any(|row| row.contains("second-command")),
        "{text:#?}"
    );
    // Every cell has its own span: the open call by its rows, the folded
    // ones by the line of the group. A click on the open call's rows finds
    // that call, not the last one of the group.
    let spans = app.tabs()[app.active()].rendered.spans.clone();
    assert_eq!(spans.len(), app.tabs()[app.active()].cells.len());
    let (_, open_rows) = spans[1];
    assert!(open_rows > 0, "{spans:?}");
    assert_ne!((spans[1].0, spans[1].1), (spans[3].0, spans[3].1));
    let row_of = |app: &mut App, needle: &str| {
        let (text, _) = timeline_text(app, 80, 30);
        text.iter()
            .position(|row| dense(std::slice::from_ref(row)).contains(needle))
            .unwrap_or_else(|| panic!("{needle} in {text:#?}"))
    };
    let area = app.layout.timeline;
    let at = |row: usize| Position::new(area.x + 6, row as u16);
    // A click on the open call's header closes exactly that call.
    let first_row = row_of(&mut app, "first-command");
    assert_eq!(area.y, 1, "the timeline starts under the tab bar");
    let spans = app.tabs()[app.active()].rendered.spans.clone();
    let top = app.timeline.scroll.min(app.timeline.max);
    let at_cell = app.tabs()[app.active()]
        .rendered
        .cell_at(first_row - 1 + top, &app.cells);
    click(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        at(first_row),
    );
    let after_down = app.tabs()[app.active()].exec_open.len();
    click(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        at(first_row),
    );
    assert!(
        app.tabs()[app.active()].exec_open.is_empty(),
        "screen row {first_row} top {top} cell {at_cell:?} spans {spans:?} after down {after_down} drag {:?} at {:?} area {:?}",
        app.drag,
        at(first_row),
        app.layout.timeline
    );
    // The group line opens the call it names: the latest of the group.
    let group_row = row_of(&mut app, "3次调用");
    click(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        at(group_row),
    );
    click(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        at(group_row),
    );
    let keys: Vec<_> = app.tabs()[app.active()].exec_open.iter().cloned().collect();
    assert_eq!(
        keys,
        vec![(16, Some("c3".into()))],
        "the group's latest call"
    );
    // A click on the third call's own rows then closes it; the group is
    // still one line and no other call opened.
    let third_row = row_of(&mut app, "third-command");
    let top = app.timeline.scroll.min(app.timeline.max);
    click(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        at(third_row),
    );
    click(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        at(third_row),
    );
    assert!(
        app.tabs()[app.active()].exec_open.is_empty(),
        "row {third_row} top {top}"
    );
    // Clean the debugging aids: the assertions above already name the row.
    let _ = (at_cell, after_down);
    // The keyboard opens the second call from the group: it is selected by
    // index and Enter opens that one, the one in the middle.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('v')));
    app.body = Some(2);
    app.key(key(KeyCode::Enter));
    let keys: Vec<_> = app.tabs()[app.active()].exec_open.iter().cloned().collect();
    assert_eq!(
        keys,
        vec![(14, Some("c2".into()))],
        "exactly the second call"
    );
    // The middle call is drawn under the group line, after a blank row and
    // its own header; its rows are between the group and nothing else.
    let (text, _) = timeline_text(&mut app, 80, 30);
    let group_row = text
        .iter()
        .position(|row| dense(std::slice::from_ref(row)).contains("3次调用"))
        .unwrap();
    let own_row = text
        .iter()
        .position(|row| row.contains("second-command"))
        .unwrap();
    assert!(own_row > group_row, "{text:#?}");
    // A click on the middle call's output row ("结果" is two rows under its
    // header) closes it, not the last call of the group.
    let result_row = text
        .iter()
        .position(|row| dense(std::slice::from_ref(row)).contains("结果"))
        .unwrap();
    click(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        at(result_row),
    );
    click(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        at(result_row),
    );
    assert!(
        app.tabs()[app.active()].exec_open.is_empty(),
        "the middle call closed by a click on its own rows"
    );
}

#[test]
fn execution_detail_levels_cut_code_and_output() {
    let output = (1..=50)
        .map(|n| format!("out {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let count = |rows: &[String], prefix: &str| rows.iter().filter(|r| r.contains(prefix)).count();

    let folded = exec_rows(&output, Detail::Folded);
    assert_eq!(count(&folded, "code "), 1, "{folded:#?}");
    assert_eq!(count(&folded, "out "), 0);

    let light = exec_rows(&output, Detail::Light);
    // The header holds the first code line, so 12 code rows plus the header.
    assert_eq!(count(&light, "code "), 13, "{light:#?}");
    assert_eq!(count(&light, "out "), 20);
    assert!(light.iter().any(|r| r.contains("省略 18 行")));
    assert!(light.iter().any(|r| r.contains("省略 30 行")));
    assert!(
        light.iter().any(|r| r.contains("out 50")) && !light.iter().any(|r| r.contains("out 30"))
    );

    let full = exec_rows(&output, Detail::Full);
    assert_eq!(count(&full, "code "), 31);
    assert_eq!(count(&full, "out "), 50);
    assert_eq!(count(&full, "省略"), 0);
}

#[test]
fn light_and_dark_themes_pair_every_surface_with_a_readable_foreground() {
    use crate::config::TuiTheme;
    use ratatui::style::Color;
    let answer = "看 `src/tui/state.rs` 和 [文档](docs/cli-and-tui.md)。\n\n## 重连时序\n\n1. 订阅端读取已保存的回复。\n\n$$\n\\sum_{k=1}^{n} \\frac{1}{k^2} = \\frac{\\pi^2}{6}\n$$\n\n```rust\nfn append_delta(&mut self, turn: &str, text: &str) {}\n```\n\n```mermaid\nflowchart LR\nA[开始] --> B[结束]\n```\n\n| 验证项 | 修复前 | 修复后 |\n|---|---|---|\n| 同一回复出现次数 | 3 | 1 |\n\n路径 `~/Source/langs/rust/praxis/src/tui/state.rs` 很长。";
    let failed = json!({
        "duration_ms": 2600,
        "output": json!({"exitCode": 1, "output": "expected 1, got 3"}).to_string(),
    });
    let exec = Cell::Exec(Exec::finished(
        "shell",
        "cargo test --test tui".into(),
        &failed,
    ));
    // (theme, secondary, identifier, accent, ok, error, body on surface)
    for (theme, secondary, identifier, accent, ok, error, body, surface, selected) in [
        (
            TuiTheme::Dark,
            Color::Rgb(0xA2, 0xAD, 0xBD),
            Color::Rgb(0xC3, 0xAF, 0xFC),
            Color::Rgb(0x70, 0xD8, 0xDC),
            Color::Rgb(0x7A, 0xDA, 0xA4),
            Color::Rgb(0xFF, 0x94, 0x9A),
            Color::Rgb(0xE3, 0xE8, 0xEF),
            Color::Rgb(0x20, 0x26, 0x30),
            Color::Rgb(0x19, 0x3B, 0x43),
        ),
        (
            TuiTheme::Light,
            Color::Rgb(0x56, 0x62, 0x73),
            Color::Rgb(0x64, 0x44, 0x9D),
            Color::Rgb(0x00, 0x68, 0x73),
            Color::Rgb(0x14, 0x68, 0x39),
            Color::Rgb(0xAC, 0x30, 0x39),
            Color::Rgb(0x20, 0x28, 0x32),
            Color::Rgb(0xEE, 0xF2, 0xF6),
            Color::Rgb(0xE2, 0xF1, 0xF2),
        ),
    ] {
        super::theme::init(theme);
        let palette = super::theme::palette();
        assert_eq!(palette.accent, accent, "{theme:?}");
        assert_eq!(palette.violet, identifier, "{theme:?}");
        assert_eq!(palette.ok, ok, "{theme:?}");
        assert_eq!(palette.error, error, "{theme:?}");
        assert_eq!(super::theme::muted().fg, Some(secondary), "{theme:?}");
        assert_eq!(super::theme::selected().bg, Some(selected), "{theme:?}");
        assert_eq!(super::theme::selected().fg, Some(body), "{theme:?}");

        let rows = super::markdown::render(answer, 80, None);
        let code = rows
            .iter()
            .flat_map(|line| &line.spans)
            .find(|span| span.content.contains("state.rs"))
            .unwrap();
        // Inline code: identifier colour on the terminal background.
        assert_eq!(code.style.fg, Some(identifier), "{theme:?}");
        assert_eq!(code.style.bg, None, "{theme:?}");
        let fenced = rows
            .iter()
            .find(|line| line.to_string().contains("fn append_delta"))
            .unwrap();
        // Fenced code: the surface under the whole row, syntax colours on it.
        assert_eq!(fenced.style.bg, Some(surface), "{theme:?}");
        let math_row = rows
            .iter()
            .find(|line| line.to_string().contains('∑'))
            .unwrap();
        assert_eq!(math_row.style.bg, None, "{theme:?}");
        assert!(
            math_row.spans.iter().all(|s| s.style.bg.is_none()),
            "{theme:?}"
        );
        let mermaid = rows
            .iter()
            .find(|line| line.spans.iter().any(|s| s.content.contains("开始")))
            .unwrap();
        assert_eq!(mermaid.style.bg, None, "{theme:?}");
        assert!(
            mermaid.spans.iter().all(|s| s.style.bg.is_none()),
            "{theme:?}"
        );
        let table = rows
            .iter()
            .find(|line| line.spans.iter().any(|s| s.content.contains("修复前")))
            .unwrap();
        assert!(
            table.spans.iter().all(|s| s.style.bg.is_none()),
            "{theme:?}"
        );

        // A failure keeps its exit code in the error colour; its time is secondary.
        let head = exec
            .lines(80, None, Detail::Folded, false)
            .into_iter()
            .find(|line| line.to_string().contains("cargo test"))
            .unwrap();
        let spans: Vec<_> = head.spans.iter().skip(1).collect();
        assert_eq!(spans[0].content.trim(), "!", "{theme:?}");
        assert_eq!(spans[0].style.fg, Some(error), "{theme:?}");
        assert!(
            head.spans
                .iter()
                .any(|s| s.content.contains("exit 1") && s.style.fg == Some(error)),
            "{theme:?}: {head:?}"
        );
        let time = head.spans.last().unwrap();
        assert!(
            time.content.contains("2.6s") && time.style.fg == Some(secondary),
            "{theme:?}"
        );
        assert!(spans.iter().all(|s| s.style.bg.is_none()), "{theme:?}");
    }
    super::theme::init(TuiTheme::Dark);
}

#[test]
fn light_detail_keeps_the_head_of_a_diff_in_diff_colours() {
    let mut diff = vec![
        "diff --git a/f b/f".to_owned(),
        "@@ -1,60 +1,60 @@".to_owned(),
    ];
    diff.extend((1..=60).map(|n| format!("+added {n}")));
    let code = "git diff".to_owned();
    let payload = json!({
        "duration_ms": 5,
        "output": json!({"exitCode": 0, "output": diff.join("\n")}).to_string(),
    });
    let lines =
        Cell::Exec(Exec::finished("shell", code, &payload)).lines(80, None, Detail::Light, false);
    let text: Vec<String> = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();
    assert!(text.iter().any(|r| r.contains("diff --git")), "{text:#?}");
    assert!(
        text.iter().any(|r| r.contains("+added 38"))
            && !text.iter().any(|r| r.contains("+added 39"))
    );
    assert!(text.iter().any(|r| r.contains("省略 22 行")));
    let added = lines
        .iter()
        .find(|l| l.to_string().contains("+added 1"))
        .unwrap();
    assert_eq!(added.style, super::theme::diff_color("+added 1"));
}

#[test]
fn changed_files_show_a_line_folded_and_a_capped_diff_when_light() {
    let mut diff = String::from("--- a/f.rs\n+++ b/f.rs\n@@ -0,0 +1,60 @@\n");
    diff.extend((1..=60).map(|n| format!("+row {n}\n")));
    let payload = json!({"turn_id": "t1", "files": [
        {"path": "f.rs", "status": "added", "added": 60, "removed": 0, "binary": false, "diff": diff},
        {"path": "img.png", "status": "modified", "added": 0, "removed": 0, "binary": true, "diff": null},
    ]});
    let mut app = app();
    app.apply(event(1, "t1", "workspace_changed", payload));
    let rows = |detail| -> Vec<String> {
        app.cells[0]
            .lines(80, None, detail, false)
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect()
    };
    let folded = rows(Detail::Folded);
    assert!(
        folded
            .iter()
            .any(|r| r.contains("✎ 改动 2 个文件  +60 −0  f.rs img.png")),
        "{folded:#?}"
    );
    assert!(!folded.iter().any(|r| r.contains("+row 1")));
    let light = rows(Detail::Light);
    assert!(light.iter().any(|r| r.contains("f.rs  +60 −0  added")));
    assert!(
        light
            .iter()
            .any(|r| r.contains("img.png") && r.contains("二进制"))
    );
    assert!(
        light.iter().any(|r| r.contains("+row 37")) && !light.iter().any(|r| r.contains("+row 38"))
    );
    assert!(light.iter().any(|r| r.contains("省略 23 行")));
    assert!(rows(Detail::Full).iter().any(|r| r.contains("+row 60")));
}

#[test]
fn permissions_command_sets_a_preset_and_the_info_bar_shows_it() {
    let mut app = app();
    app.editor.set("/permissions 自动");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Control { op, .. })] = effects.as_slice() else {
        panic!("no control effect");
    };
    assert!(matches!(
        op,
        crate::ControlOp::SetPermissions {
            sandbox: crate::config::SandboxMode::WorkspaceWrite,
            approval: crate::config::Approval::Auto,
            network: None,
            gpu: None,
            writable_roots: None,
        }
    ));
    app.apply(event(
        1,
        "sandbox",
        "sandbox_changed",
        json!({
            "mode": "workspace-write",
            "approval": "auto",
            "network": true,
            "gpu": true,
            "writable_roots": ["/tmp/data"]
        }),
    ));
    assert_eq!(
        popup::permissions_label(&app.effective_permissions()),
        "自动 · 网络 · GPU · +1目录"
    );
}

#[test]
fn permissions_picker_auto_opens_capability_grants_and_applies() {
    let mut app = app();
    app.permissions_default = crate::config::Permissions {
        sandbox: crate::config::SandboxMode::WorkspaceWrite,
        approval: crate::config::Approval::OnRequest,
        network: Some(false),
        gpu: Some(false),
        writable_roots: Some(vec![std::path::PathBuf::from("/tmp/existing")]),
    };

    app.editor.set("/permissions");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    let Some(popup::Popup::Picker(picker)) = app.popups.last_mut() else {
        panic!("expected permissions picker");
    };
    assert!(picker.kind == popup::PickerKind::Permissions);
    // Select "auto" (index 2: read-only, low, auto, full-access).
    picker.selected = 2;
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    let Some(popup::Popup::Permissions(edit)) = app.popups.last() else {
        panic!("expected Popup::Permissions after choosing auto");
    };
    assert!(!edit.network);
    assert!(!edit.gpu);
    assert_eq!(edit.writable, "/tmp/existing");

    // Toggle network, move to GPU and toggle it, move to writable and append another path.
    assert!(app.key(key(KeyCode::Char(' '))).is_empty());
    assert!(app.key(key(KeyCode::Down)).is_empty());
    assert!(app.key(key(KeyCode::Char(' '))).is_empty());
    assert!(app.key(key(KeyCode::Down)).is_empty());
    app.paste(", /tmp/extra");

    let effects = app.key(key(KeyCode::Enter));
    assert!(app.popups.is_empty());
    let [(_, Effect::Control { op, .. })] = effects.as_slice() else {
        panic!("expected SetPermissions control effect");
    };
    assert!(matches!(
        op,
        crate::ControlOp::SetPermissions {
            sandbox: crate::config::SandboxMode::WorkspaceWrite,
            approval: crate::config::Approval::Auto,
            network: Some(true),
            gpu: Some(true),
            writable_roots: Some(roots),
        } if roots == &[
            std::path::PathBuf::from("/tmp/existing"),
            std::path::PathBuf::from("/tmp/extra")
        ]
    ));
}

#[test]
fn btw_overlay_supports_follow_ups_reopen_cancel_and_clear() {
    let mut app = app();
    app.cfg.fullscreen = true;
    let session_id = app.session.clone().unwrap();

    // Bare `/btw` opens the interactive overlay without sending an RPC.
    app.editor.set("/btw");
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(matches!(app.popups.last(), Some(popup::Popup::Btw(_))));

    // Ask the first question from inside the overlay.
    for ch in "first question".chars() {
        assert!(app.key(key(KeyCode::Char(ch))).is_empty());
    }
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            tab_id,
            Effect::Btw {
                session,
                req_id,
                question,
                history,
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("expected Effect::Btw, got {} effects", effects.len());
    };
    assert_eq!(session, &session_id);
    assert_eq!(question, "first question");
    assert!(history.is_empty());
    assert_eq!(app.btw.pending.as_deref(), Some("first question"));

    let rendered = drawn(&mut app, 100, 30)
        .into_iter()
        .map(|row| row.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("/btw first question"), "{rendered}");
    assert!(rendered.replace(' ', "").contains("思考中"), "{rendered}");

    // Deliver answer, close overlay with Esc, then reopen with `/btw` and ask a follow-up.
    let req_1 = *req_id;
    let tab_id = *tab_id;
    app.find(tab_id)
        .unwrap()
        .finish_btw(req_1, Ok("**first** answer".into()));
    let rendered = drawn(&mut app, 100, 30)
        .into_iter()
        .map(|row| row.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("first answer"), "{rendered}");

    app.key(key(KeyCode::Esc));
    assert!(app.popups.is_empty());
    assert_eq!(app.btw.turns.len(), 1);

    app.editor.set("/btw");
    app.key(key(KeyCode::Enter));
    assert!(matches!(app.popups.last(), Some(popup::Popup::Btw(_))));
    for ch in "follow up".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            _,
            Effect::Btw {
                req_id: req_2,
                question: q2,
                history: h2,
                ..
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("expected second Effect::Btw, got {} effects", effects.len());
    };
    assert_eq!(q2, "follow up");
    assert_eq!(h2.len(), 1);
    assert_eq!(h2[0].question, "first question");
    assert_eq!(h2[0].answer, "**first** answer");

    // Ctrl+C cancels the in-flight request, keeps failed question for retry, and leaves editor untouched.
    let req_2 = *req_2;
    let cancel_effects = app.key(ctrl('c'));
    assert!(matches!(
        cancel_effects.as_slice(),
        [(_, Effect::CancelBtw)]
    ));
    assert!(app.btw.pending.is_none());
    assert_eq!(app.btw.failed.as_deref(), Some("follow up"));
    let Some(popup::Popup::Btw(view)) = app.popups.last() else {
        panic!("overlay should stay open after cancelling pending request");
    };
    assert_eq!(view.editor.text(), "");

    // Late frames for cancelled req_2 are ignored.
    let tab = app.find(tab_id).unwrap();
    tab.btw_delta(req_2, "late delta");
    tab.btw_reset(req_2);
    tab.btw_cancelled(req_2);
    tab.finish_btw(req_2, Ok("stale".into()));
    assert!(app.btw.streaming.is_empty());
    assert_eq!(app.btw.turns.len(), 1);
    assert_eq!(app.btw.failed.as_deref(), Some("follow up"));

    // Ctrl+N clears conversation and editor.
    app.key(ctrl('n'));
    assert!(app.btw.turns.is_empty());
    let Some(popup::Popup::Btw(view)) = app.popups.last() else {
        panic!("overlay should stay open after Ctrl+N");
    };
    assert!(view.editor.is_blank());
}

#[test]
fn btw_promotes_conversation_to_new_tab_via_ctrl_t_and_commands() {
    let mut app = app();
    let session_id = app.session.clone().unwrap();
    let tab_id = app.id;

    // Seed one completed btw turn and a pending question.
    app.editor.set("/btw side-q1");
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Btw { req_id, .. })] = effects.as_slice() else {
        panic!("expected Effect::Btw");
    };
    let req_1 = *req_id;
    app.find(tab_id)
        .unwrap()
        .finish_btw(req_1, Ok("side-a1".into()));

    // Pending question blocks promotion with a hint.
    for ch in "in-flight".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    app.key(key(KeyCode::Enter));
    assert!(app.key(ctrl('t')).is_empty());
    assert!(
        app.hint
            .as_deref()
            .is_some_and(|h| h.contains("等待当前旁路答复"))
    );
    assert!(matches!(app.popups.last(), Some(popup::Popup::Btw(_))));

    // Cancel in-flight request (keeps failed question without overwriting editor), then type a draft and Ctrl+T promotes with it.
    app.key(ctrl('c'));
    assert_eq!(app.btw.failed.as_deref(), Some("in-flight"));
    for ch in "follow-up draft".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    let effects = app.key(ctrl('t'));
    assert!(app.popups.is_empty());
    let [
        (
            _,
            Effect::Fork {
                session,
                prompt,
                btw_turns,
                draft,
                from_btw,
                ..
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("expected Effect::Fork, got {} effects", effects.len());
    };
    assert_eq!(session, &session_id);
    assert_eq!(*prompt, None);
    assert_eq!(btw_turns.len(), 1);
    assert_eq!(btw_turns[0].question, "side-q1");
    assert_eq!(btw_turns[0].answer, "side-a1");
    assert_eq!(draft.as_deref(), Some("follow-up draft"));
    assert!(*from_btw);

    // Inside the overlay, `/tab <prompt>` promotes and forwards the initial prompt.
    app.editor.set("/btw");
    app.key(key(KeyCode::Enter));
    for ch in "/tab expand this".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            _,
            Effect::Fork {
                prompt,
                btw_turns,
                draft,
                from_btw,
                ..
            },
        ),
    ] = effects.as_slice()
    else {
        panic!(
            "expected Effect::Fork from /tab, got {} effects",
            effects.len()
        );
    };
    assert_eq!(prompt.as_deref(), Some("expand this"));
    assert_eq!(btw_turns.len(), 1);
    assert_eq!(*draft, None);
    assert!(*from_btw);

    // Main editor `/btw tab` works even when the overlay is closed.
    assert!(app.popups.is_empty());
    app.editor.set("/btw tab");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::Fork {
                prompt: None,
                from_btw: true,
                btw_req_id: Some(_),
                ..
            }
        )]
    ));

    // If a newer /btw starts while an older fork is in flight, its req_id changes.
    let tab = app.find(tab_id).unwrap();
    let old_req_id = tab.btw.req_id;
    tab.open_btw();
    let next_effects = tab.submit_btw("newer question".into()).unwrap();
    assert!(matches!(next_effects.as_slice(), [Effect::Btw { .. }]));
    assert_ne!(tab.btw.req_id, old_req_id);

    // Restoring an unsent draft on fork failure reopens the /btw overlay with the draft,
    // and preserves both drafts if another draft was typed while the fork was in flight.
    tab.popups.clear();
    tab.btw.pending = None;
    tab.restore_btw_draft("unsent follow-up".into(), "rpc offline".into());
    assert_eq!(tab.btw.error.as_deref(), Some("rpc offline"));
    match tab.popups.last() {
        Some(popup::Popup::Btw(view)) => assert_eq!(view.editor.text(), "unsent follow-up"),
        _ => panic!("expected Popup::Btw after restore_btw_draft"),
    }
    if let Some(popup::Popup::Btw(view)) = tab.popups.last_mut() {
        view.editor.set("draft B");
    }
    tab.restore_btw_draft("draft A".into(), "rpc offline".into());
    match tab.popups.last() {
        Some(popup::Popup::Btw(view)) => {
            assert_eq!(view.editor.text(), "draft A\n\ndraft B");
        }
        _ => panic!("expected Popup::Btw with both drafts"),
    }

    // Closing a tab (via /close or Alt+w) while /btw is running emits (tab_id, Effect::CancelBtw).
    tab.popups.clear();
    tab.open_btw();
    let _ = tab.submit_btw("background question".into()).unwrap();
    tab.popups.clear();
    app.editor.set("/close");
    let close_effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        close_effects.as_slice(),
        [(id, Effect::CancelBtw)] if *id == tab_id
    ));

    let tab2 = app.tabs()[app.active()].id;
    let t2 = app.find(tab2).unwrap();
    t2.session = Some("sess-2".into());
    t2.open_btw();
    let _ = t2.submit_btw("another background question".into()).unwrap();
    let alt_w_effects = app.key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT));
    assert!(matches!(
        alt_w_effects.as_slice(),
        [(id, Effect::CancelBtw)] if *id == tab2
    ));
}

#[test]
fn btw_streaming_persistence_leader_dynamic_line_retry_tabs_and_short_screens() {
    let render = |app: &mut App, w: u16, h: u16| {
        drawn(app, w, h)
            .into_iter()
            .map(|row| row.concat())
            .collect::<Vec<_>>()
            .join("\n")
    };

    let mut app = app();
    app.cfg.fullscreen = true;
    let tab_0 = app.id;
    app.begin(Some("t1".into()));
    app.editor.set("main draft");

    // Baseline dynamic_line height with a hint present.
    let quiet_height = view::plan(&app, Size::new(100, 30)).height;
    app.hint = Some("h".into());
    let dyn_height = view::plan(&app, Size::new(100, 30)).height;
    assert_eq!(dyn_height, quiet_height + 1);
    app.hint = None;

    // Leader hint includes b旁路 and Ctrl+X b opens btw without touching main draft.
    app.key(ctrl('x'));
    let leader_screen = render(&mut app, 100, 30);
    assert!(
        leader_screen.replace(' ', "").contains("b旁路"),
        "{leader_screen}"
    );
    assert!(app.key(key(KeyCode::Char('b'))).is_empty());
    assert!(matches!(app.popups.last(), Some(popup::Popup::Btw(_))));
    assert_eq!(app.editor.text(), "main draft");

    let empty_screen = render(&mut app, 100, 30);
    assert!(
        empty_screen
            .replace(' ', "")
            .contains("继承当前上下文（含运行中回合，仅供参考）·不调用工具·不写入主历史"),
        "{empty_screen}"
    );

    // Ask question 1, stream deltas, reset rollback, and drop stale frames.
    for ch in "q1".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Btw { req_id, .. })] = effects.as_slice() else {
        panic!("expected Effect::Btw");
    };
    let req_1 = *req_id;
    app.find(tab_0).unwrap().btw_delta(req_1, "wrong partial");
    let stream_screen = render(&mut app, 100, 30);
    assert!(stream_screen.contains("wrong partial"), "{stream_screen}");
    assert!(
        stream_screen.replace(' ', "").contains("输出中"),
        "{stream_screen}"
    );

    app.find(tab_0).unwrap().btw_reset(req_1);
    assert!(app.btw.streaming.is_empty());
    let reset_screen = render(&mut app, 100, 30);
    assert!(!reset_screen.contains("wrong partial"), "{reset_screen}");
    assert!(
        reset_screen.replace(' ', "").contains("思考中"),
        "{reset_screen}"
    );

    app.find(tab_0).unwrap().btw_delta(req_1, "good ");
    app.find(tab_0).unwrap().btw_delta(req_1, "stream");
    let stale_id = req_1 + 99;
    app.find(tab_0).unwrap().btw_delta(stale_id, "STALE");
    app.find(tab_0).unwrap().btw_reset(stale_id);
    app.find(tab_0).unwrap().btw_cancelled(stale_id);
    app.find(tab_0)
        .unwrap()
        .finish_btw(stale_id, Ok("STALE".into()));
    assert_eq!(app.btw.streaming, "good stream");
    assert_eq!(app.btw.pending.as_deref(), Some("q1"));

    // Type draft, move cursor away from end, test Ctrl+X non-b clears leader and types normally.
    for ch in "draft-keep".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('!')));
    assert!(matches!(app.popups.last(), Some(popup::Popup::Btw(_))));
    app.key(key(KeyCode::Left));
    app.key(key(KeyCode::Left));
    let expected_cursor = match app.popups.last() {
        Some(popup::Popup::Btw(view)) => view.editor.cursor(),
        _ => panic!("expected btw"),
    };

    // Collapse with Ctrl+X b: does not cancel pending, saves draft/cursor, shows dynamic_line without extra row.
    app.key(ctrl('x'));
    assert!(app.key(key(KeyCode::Char('b'))).is_empty());
    assert!(app.popups.is_empty());
    assert_eq!(app.editor.text(), "main draft");
    assert_eq!(app.btw.pending.as_deref(), Some("q1"));
    assert_eq!(view::plan(&app, Size::new(100, 30)).height, dyn_height);
    let collapsed_stream = render(&mut app, 100, 30);
    assert!(
        collapsed_stream.replace(' ', "").contains("btw输出中·^Xb"),
        "{collapsed_stream}"
    );

    // hint + btw still shares the single dynamic_line row.
    app.hint = Some("h".into());
    assert_eq!(view::plan(&app, Size::new(100, 30)).height, dyn_height);
    app.hint = None;

    // Reset while collapsed shows thinking state.
    app.find(tab_0).unwrap().btw_reset(req_1);
    let collapsed_think = render(&mut app, 100, 30);
    assert!(
        collapsed_think.replace(' ', "").contains("btw思考中·^Xb"),
        "{collapsed_think}"
    );

    // Finishing while collapsed marks unread.
    let long_answer = (1..=20)
        .map(|i| format!("answer line {i}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    app.find(tab_0)
        .unwrap()
        .finish_btw(req_1, Ok(long_answer.clone()));
    assert!(app.btw.unread);
    assert!(app.btw.streaming.is_empty());
    let collapsed_done = render(&mut app, 100, 30);
    assert!(
        collapsed_done
            .replace(' ', "")
            .contains("btw新回复·^Xb查看"),
        "{collapsed_done}"
    );

    // Reopen with Ctrl+X b restores draft + cursor and clears unread.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('b')));
    assert!(!app.btw.unread);
    match app.popups.last() {
        Some(popup::Popup::Btw(view)) => {
            assert_eq!(view.editor.text(), "draft-keep!");
            assert_eq!(view.editor.cursor(), expected_cursor);
        }
        _ => panic!("expected btw"),
    }

    // Verify reading position persists across Esc and Ctrl+X b.
    let _ = render(&mut app, 100, 14);
    app.key(key(KeyCode::PageUp));
    let saved_scroll = match app.popups.last() {
        Some(popup::Popup::Btw(view)) => {
            assert!(!view.stick_bottom);
            view.scroll
        }
        _ => panic!("expected btw"),
    };
    app.key(key(KeyCode::Esc));
    assert!(app.popups.is_empty());
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('b')));
    match app.popups.last() {
        Some(popup::Popup::Btw(view)) => {
            assert!(!view.stick_bottom);
            assert_eq!(view.scroll, saved_scroll);
        }
        _ => panic!("expected btw"),
    }

    // Ctrl+Y copies last answer.
    let copy_effects = app.key(ctrl('y'));
    assert!(matches!(
        copy_effects.as_slice(),
        [(_, Effect::Copy(text))] if text == &long_answer
    ));

    // Error while closed keeps saved draft, sets failed, and shows error in dynamic_line.
    app.key(ctrl('u'));
    if let Some(popup::Popup::Btw(view)) = app.popups.last_mut() {
        view.editor.set("q2");
    }
    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::Btw { req_id: req_2, .. })] = effects.as_slice() else {
        panic!("expected second Effect::Btw");
    };
    let req_2 = *req_2;
    for ch in "follow-draft".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('b')));
    app.find(tab_0)
        .unwrap()
        .finish_btw(req_2, Err("boom".into()));
    assert_eq!(app.btw.error.as_deref(), Some("boom"));
    assert_eq!(app.btw.failed.as_deref(), Some("q2"));
    assert_eq!(
        app.btw.draft.as_ref().map(|d| d.text.as_str()),
        Some("follow-draft")
    );
    let collapsed_err = render(&mut app, 100, 30);
    assert!(
        collapsed_err.replace(' ', "").contains("btw出错·^Xb重试"),
        "{collapsed_err}"
    );

    // Tab isolation: a second tab must not show tab 0's btw state or dynamic_line badge.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('n')));
    app.session = Some("s2".into());
    assert!(app.btw.turns.is_empty());
    assert!(app.btw.draft.is_none());
    assert!(app.btw.failed.is_none());
    let tab1_screen = render(&mut app, 100, 30);
    assert!(
        !tab1_screen.replace(' ', "").contains("btw出错"),
        "{tab1_screen}"
    );
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('1')));
    assert_eq!(app.id, tab_0);

    // Reopen tab 0 btw: error line shows failed summary + Ctrl+R hint, draft intact.
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('b')));
    let err_screen = render(&mut app, 100, 30);
    assert!(err_screen.contains("boom"), "{err_screen}");
    assert!(err_screen.contains("q2"), "{err_screen}");
    assert!(
        err_screen.replace(' ', "").contains("Ctrl+R重试"),
        "{err_screen}"
    );
    match app.popups.last() {
        Some(popup::Popup::Btw(view)) => assert_eq!(view.editor.text(), "follow-draft"),
        _ => panic!("expected btw"),
    }

    // Ctrl+R retries failed question with original history without overwriting follow-up draft.
    let retry_effects = app.key(ctrl('r'));
    let [
        (
            _,
            Effect::Btw {
                req_id: req_3,
                question: rq3,
                history: rh3,
                ..
            },
        ),
    ] = retry_effects.as_slice()
    else {
        panic!("expected Effect::Btw from Ctrl+R");
    };
    assert_eq!(rq3, "q2");
    assert_eq!(rh3.len(), 1);
    assert_ne!(*req_3, req_2);
    match app.popups.last() {
        Some(popup::Popup::Btw(view)) => assert_eq!(view.editor.text(), "follow-draft"),
        _ => panic!("expected btw"),
    }

    // Short screens (60x8, 40x6) render without panic and keep footer + input usable.
    let _ = render(&mut app, 60, 8);
    let short_pending = render(&mut app, 40, 6);
    assert!(short_pending.contains("Ctrl+C"), "{short_pending}");

    // Cancel keeps draft and failed, then `/retry` retries with empty editor after clearing command.
    let cancel_effects = app.key(ctrl('c'));
    assert!(matches!(
        cancel_effects.as_slice(),
        [(_, Effect::CancelBtw)]
    ));
    assert_eq!(app.btw.failed.as_deref(), Some("q2"));
    match app.popups.last() {
        Some(popup::Popup::Btw(view)) => assert_eq!(view.editor.text(), "follow-draft"),
        _ => panic!("expected btw"),
    }
    let short_idle = render(&mut app, 40, 6);
    assert!(short_idle.contains("Enter"), "{short_idle}");
    assert!(short_idle.contains("follow-draft"), "{short_idle}");

    if let Some(popup::Popup::Btw(view)) = app.popups.last_mut() {
        view.editor.set("/retry");
    }
    let slash_retry = app.key(key(KeyCode::Enter));
    assert!(matches!(
        slash_retry.as_slice(),
        [(_, Effect::Btw { question, history, .. })] if question == "q2" && history.len() == 1
    ));
    match app.popups.last() {
        Some(popup::Popup::Btw(view)) => assert!(view.editor.is_blank()),
        _ => panic!("expected btw"),
    }

    // Clear resets every persisted field.
    let clear_effects = app.key(ctrl('n'));
    assert!(matches!(clear_effects.as_slice(), [(_, Effect::CancelBtw)]));
    assert!(app.btw.turns.is_empty());
    assert!(app.btw.streaming.is_empty());
    assert!(app.btw.failed.is_none());
    assert!(app.btw.error.is_none());
    assert!(!app.btw.unread);
    assert!(app.btw.draft.is_none());
    assert_eq!(app.btw.scroll, 0);
    assert!(app.btw.stick_bottom);
    assert_eq!(app.editor.text(), "main draft");
}

#[test]
fn interleaved_watch_turn_finished_before_model_output_renders_answer_once() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.delta("REPLY-ONE");
    // Workspace watch delivers turn_finished before session subscription delivers model_output.
    let effects = tab.watch(event(
        2,
        "t1",
        "turn_finished",
        json!({"text": "REPLY-ONE"}),
    ));
    assert!(effects.is_empty());
    assert!(!tab.busy);

    // Later model_output and turn_finished from session subscription must not duplicate the answer.
    tab.apply(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "REPLY-ONE"}]}]),
    ));
    tab.apply(event(
        2,
        "t1",
        "turn_finished",
        json!({"text": "REPLY-ONE"}),
    ));

    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answers, vec!["REPLY-ONE"]);
}

#[test]
fn tui_revert_on_blank_tab_late_queued_steer_restore_and_drop_paused_foreign() {
    // 1. Blank tab /revert fails cleanly without leaving tab.busy = true.
    let mut blank = app();
    blank.session = None;
    blank.editor.set("/revert");
    let effects = blank.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(!blank.tabs()[blank.active()].busy);
    assert_eq!(
        blank.tabs()[blank.active()].hint.as_deref(),
        Some("没有活动会话")
    );

    // 2. Late Reply::Queued with an already ended turn_id must not re-mark busy.
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.apply(event(10, "t9", "turn_finished", json!({"text": "done"})));
    let follow = tab.reply(
        Reply::Queued {
            text: "hi".into(),
            images: Vec::new(),
            replaces: None,
        },
        Ok(json!({"seq": 11, "turn_id": "t9"})),
    );
    assert!(follow.is_empty());
    assert!(!tab.busy);

    // 3. Failed /steer restores text and attached images.
    let image = |name: &str| crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: name.into(),
        name: None,
    };
    tab.begin(Some("t10".into()));
    tab.editor.attach(image("steer-img"));
    tab.editor.set("/steer extra info [image #1]");
    let effects = tab.submit(&mut Link::Ready);
    let [Effect::Send(_, reply)] = effects.as_slice() else {
        panic!("expected Effect::Send for /steer");
    };
    let reply = match reply {
        Reply::Steered { replaces, restore } => Reply::Steered {
            replaces: *replaces,
            restore: restore.clone(),
        },
        _ => unreachable!(),
    };
    assert!(tab.editor.is_blank());
    tab.reply(reply, Err("turn ended".into()));
    assert_eq!(tab.editor.text(), "extra info [image #1]");
    assert_eq!(tab.editor.attached().len(), 1);

    // 4. /drop #<seq> allows dropping retained foreign items via real inbox events, rejects active foreign item.
    tab.apply(event(
        50,
        "inbox",
        "inbox_queued",
        json!({"text": "from-other-active", "from": "child", "target_turn": "t10"}),
    ));
    tab.apply(event(
        51,
        "inbox",
        "inbox_queued",
        json!({"text": "from-other-paused", "from": "child", "target_turn": "inbox", "paused": true}),
    ));
    tab.apply(event(
        52,
        "inbox",
        "inbox_queued",
        json!({"text": "from-other-legacy", "from": "child", "target_turn": "inbox"}),
    ));
    app.editor.set("/drop #50");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    app.editor.set("/drop #51");
    let drop_effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        drop_effects.as_slice(),
        [(
            _,
            Effect::Dismiss {
                seq: 51,
                restore: false,
                ..
            }
        )]
    ));
    app.editor.set("/drop #52");
    let legacy_drop_effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        legacy_drop_effects.as_slice(),
        [(
            _,
            Effect::Dismiss {
                seq: 52,
                restore: false,
                ..
            }
        )]
    ));

    // 5. /steer #<seq> <text> and /redirect #<seq> <text> (InboxTarget::Replace) restore text and images on failure.
    let tab = app.find(id).unwrap();
    tab.apply(event(
        60,
        "inbox",
        "inbox_queued",
        json!({"text": "queued-60"}),
    ));
    tab.begin(Some("t11".into()));
    tab.editor.attach(image("replace-steer-img"));
    tab.editor.set("/steer #60 rewritten [image #1]");
    let effects = tab.submit(&mut Link::Ready);
    let [Effect::Send(_, reply)] = effects.as_slice() else {
        panic!("expected Effect::Send for /steer #60");
    };
    let reply = match reply {
        Reply::Steered { replaces, restore } => Reply::Steered {
            replaces: *replaces,
            restore: restore.clone(),
        },
        _ => unreachable!(),
    };
    assert!(tab.editor.is_blank());
    tab.reply(reply, Err("turn ended".into()));
    assert_eq!(tab.editor.text(), "rewritten [image #1]");
    assert_eq!(tab.editor.attached().len(), 1);
    tab.editor.clear();

    tab.editor.attach(image("replace-redirect-img"));
    tab.editor.set("/redirect #60 redirected [image #1]");
    let effects = tab.submit(&mut Link::Ready);
    let [Effect::Send(_, reply)] = effects.as_slice() else {
        panic!("expected Effect::Send for /redirect #60");
    };
    let reply = match reply {
        Reply::Redirected { replaces, restore } => Reply::Redirected {
            replaces: *replaces,
            restore: restore.clone(),
        },
        _ => unreachable!(),
    };
    assert!(tab.editor.is_blank());
    tab.reply(reply, Err("turn ended".into()));
    assert_eq!(tab.editor.text(), "redirected [image #1]");
    assert_eq!(tab.editor.attached().len(), 1);
}

#[test]
fn watch_turn_finished_rejects_late_delta_and_duplicate_model_output_discards_stream() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    assert!(tab.accepts_delta(Some("t1")));

    // watch delivers turn_finished before late SubDelta / subscription model_output.
    let effects = tab.watch(event(
        2,
        "t1",
        "turn_finished",
        json!({"text": "REPLY-RACE"}),
    ));
    assert!(effects.is_empty());
    assert!(!tab.busy);
    assert!(!tab.accepts_delta(Some("t1")));
    assert!(!tab.accepts_delta(None));

    // Even if a stale stream existed before duplicate model_output, model_output discards it.
    tab.delta("REPLY-RACE");
    tab.apply(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "REPLY-RACE"}]}]),
    ));
    tab.apply(event(
        2,
        "t1",
        "turn_finished",
        json!({"text": "REPLY-RACE"}),
    ));
    tab.ended(None);

    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answers, vec!["REPLY-RACE"]);
}

#[test]
fn multi_round_tool_call_watch_turn_finished_before_final_model_output_renders_once() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));

    // Round 1: assistant text A followed by a tool call.
    tab.apply(event(
        1,
        "t1",
        "model_output",
        json!([
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "STEP-A"}]},
            {"type": "function_call", "call_id": "c1", "name": "execute", "arguments": "{\"command\":\"echo ok\"}"}
        ]),
    ));
    tab.apply(event(
        2,
        "t1",
        "execution_started",
        json!({"call_id": "c1", "command": "echo ok"}),
    ));
    tab.apply(event(
        3,
        "t1",
        "execution_finished",
        json!({"call_id": "c1", "exit_code": 0}),
    ));

    // Round 2 streams B, then watch delivers turn_finished before round-2 model_output arrives.
    tab.delta("FINAL-B");
    let _ = tab.watch(event(5, "t1", "turn_finished", json!({"text": "FINAL-B"})));
    assert!(!tab.busy);

    // Late subscription events for round 2 must not render FINAL-B again.
    tab.apply(event(
        4,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "FINAL-B"}]}]),
    ));
    tab.apply(event(5, "t1", "turn_finished", json!({"text": "FINAL-B"})));

    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answers, vec!["STEP-A", "FINAL-B"]);
}

#[test]
fn cancelled_turn_allows_live_tui_drop_of_foreign_steer() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.apply(event(
        20,
        "t1",
        "inbox_steered",
        json!({"text": "foreign-steer", "from": "child", "target_turn": "t1"}),
    ));

    app.editor.set("/drop #20");
    assert!(app.key(key(KeyCode::Enter)).is_empty());

    let tab = app.find(id).unwrap();
    tab.apply(event(
        21,
        "t1",
        "turn_cancelled",
        json!({"reason": "cancelled"}),
    ));
    tab.ended(None);

    app.editor.set("/drop #20");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::Dismiss {
                seq: 20,
                restore: false,
                ..
            }
        )]
    ));
}

#[test]
fn watch_turn_finished_before_all_multi_round_model_outputs_does_not_duplicate() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));

    // watch delivers turn_finished(FINAL-B) before subscription delivers either model_output(A) or model_output(B).
    let _ = tab.watch(event(5, "t1", "turn_finished", json!({"text": "FINAL-B"})));
    assert!(!tab.busy);

    tab.apply(event(
        1,
        "t1",
        "model_output",
        json!([
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "STEP-A"}]},
            {"type": "function_call", "call_id": "c1", "name": "execute", "arguments": "{\"command\":\"echo ok\"}"}
        ]),
    ));
    tab.apply(event(
        2,
        "t1",
        "execution_started",
        json!({"call_id": "c1", "command": "echo ok"}),
    ));
    tab.apply(event(
        3,
        "t1",
        "execution_finished",
        json!({"call_id": "c1", "exit_code": 0}),
    ));
    tab.apply(event(
        4,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "FINAL-B"}]}]),
    ));
    tab.apply(event(5, "t1", "turn_finished", json!({"text": "FINAL-B"})));

    let timeline: Vec<String> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(format!("A:{text}")),
            Cell::Exec(_) => Some("EXEC".into()),
            _ => None,
        })
        .collect();
    assert_eq!(timeline, vec!["A:STEP-A", "EXEC", "A:FINAL-B"]);
}

#[test]
fn consecutive_watch_turn_finished_before_model_outputs_does_not_duplicate() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.delta("A");
    let _ = tab.watch(event(2, "t1", "turn_finished", json!({"text": "A"})));
    assert!(!tab.busy);

    tab.begin(Some("t2".into()));
    let _ = tab.watch(event(4, "t2", "turn_finished", json!({"text": "B"})));
    assert!(!tab.busy);

    tab.apply(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "A"}]}]),
    ));
    tab.apply(event(2, "t1", "turn_finished", json!({"text": "A"})));
    tab.apply(event(
        3,
        "t2",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "B"}]}]),
    ));
    tab.apply(event(4, "t2", "turn_finished", json!({"text": "B"})));

    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answers, vec!["A", "B"]);
}

#[test]
fn retained_foreign_steer_and_redirect_show_retained_inbox_state() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.apply(event(
        30,
        "inbox",
        "inbox_steered",
        json!({"text": "retained-steer", "from": "child", "target_turn": "inbox", "paused": true}),
    ));
    tab.apply(event(
        31,
        "inbox",
        "inbox_redirected",
        json!({"text": "retained-redirect", "from": "child", "target_turn": "inbox", "paused": true}),
    ));

    let steer = tab.inbox.iter().find(|item| item.seq == 30).unwrap();
    let redirect = tab.inbox.iter().find(|item| item.seq == 31).unwrap();
    assert_eq!(tab.inbox_state(steer), "补充 保留");
    assert_eq!(tab.inbox_state(redirect), "改向 保留");
}

#[test]
fn partial_delta_before_watch_turn_finished_does_not_duplicate() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.delta("HEL");

    // watch arrives ahead of model_output(seq=1) when only partial delta "HEL" has arrived.
    let _ = tab.watch(event(2, "t1", "turn_finished", json!({"text": "HELLO"})));
    assert!(!tab.busy);
    assert!(!tab.accepts_delta(Some("t1")));

    // Subscription then replays complete model_output("HELLO") and turn_finished("HELLO").
    let _ = tab.sub_event(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "HELLO"}]}]),
    ));
    let _ = tab.sub_event(event(2, "t1", "turn_finished", json!({"text": "HELLO"})));

    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answers, vec!["HELLO"]);
}

#[test]
fn late_sub_turn_finished_for_previous_turn_does_not_end_active_next_turn() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    let _ = tab.watch(event(2, "t1", "turn_finished", json!({"text": "T1-DONE"})));
    assert!(!tab.busy);

    // Next turn t2 starts before t1's subscription events finish arriving.
    let attach = tab.watch(event(3, "t2", "turn_started", json!({"kind": "message"})));
    assert_eq!(attach.len(), 1);
    assert!(tab.busy);
    assert_eq!(tab.turn_id.as_deref(), Some("t2"));
    tab.delta("T2-LIVE");

    // Subscription delivers t1's model_output and turn_finished: must not end t2 or clobber t2's stream.
    let _ = tab.sub_event(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "T1-DONE"}]}]),
    ));
    let (fresh, over) = tab.sub_event(event(2, "t1", "turn_finished", json!({"text": "T1-DONE"})));
    assert!(fresh);
    assert!(over);
    assert!(tab.busy);
    assert_eq!(tab.turn_id.as_deref(), Some("t2"));
    assert!(tab.accepts_delta(Some("t2")));

    // t2 completes cleanly and renders both T1-DONE and T2-LIVE once.
    let _ = tab.sub_event(event(3, "t2", "turn_started", json!({"kind": "message"})));
    let _ = tab.sub_event(event(
        4,
        "t2",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "T2-LIVE"}]}]),
    ));
    let _ = tab.sub_event(event(5, "t2", "turn_finished", json!({"text": "T2-LIVE"})));
    assert!(!tab.busy);

    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answers, vec!["T1-DONE", "T2-LIVE"]);
}

#[test]
fn printed_stream_prefix_does_not_duplicate_across_turn_boundary() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.delta("P1\n\nHEL");
    // Simulate inline scrollback flush of the already committed P1 paragraph.
    tab.printed = tab.cells.len();

    let _ = tab.watch(event(
        2,
        "t1",
        "turn_finished",
        json!({"text": "P1\n\nHELLO"}),
    ));
    assert!(!tab.busy);

    // t2 begins cleanly with no leaked stream from t1.
    let _ = tab.watch(event(3, "t2", "turn_started", json!({"kind": "message"})));
    assert!(tab.busy);
    assert_eq!(tab.turn_id.as_deref(), Some("t2"));
    tab.delta("T2");

    // Late t1 model_output and turn_finished must emit only the uncommitted "HELLO" suffix once.
    let _ = tab.sub_event(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "P1\n\nHELLO"}]}]),
    ));
    let _ = tab.sub_event(event(
        2,
        "t1",
        "turn_finished",
        json!({"text": "P1\n\nHELLO"}),
    ));
    let _ = tab.sub_event(event(3, "t2", "turn_started", json!({"kind": "message"})));
    let _ = tab.sub_event(event(
        4,
        "t2",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "T2"}]}]),
    ));
    let _ = tab.sub_event(event(5, "t2", "turn_finished", json!({"text": "T2"})));

    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answers, vec!["P1\n\n", "HELLO", "T2"]);
}

#[test]
fn late_normal_turn_finished_does_not_clobber_active_plain_turn() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    let _ = tab.watch(event(
        2,
        "t1",
        "turn_finished",
        json!({"text": "T1-ANSWER"}),
    ));

    // Next turn t2 is a non-message (plain_turn) turn.
    let _ = tab.watch(event(3, "t2", "turn_started", json!({"kind": "refine"})));
    assert!(tab.busy);
    assert_eq!(tab.turn_id.as_deref(), Some("t2"));

    // Late subscription events for t1 must render t1 as an Assistant answer (not Notice) and preserve t2's plain_turns entry.
    let _ = tab.sub_event(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "T1-ANSWER"}]}]),
    ));
    let _ = tab.sub_event(event(
        2,
        "t1",
        "turn_finished",
        json!({"text": "T1-ANSWER"}),
    ));
    assert!(tab.busy);

    // When t2 completes, it must still emit its report as Notice.
    let _ = tab.sub_event(event(3, "t2", "turn_started", json!({"kind": "refine"})));
    let _ = tab.sub_event(event(
        4,
        "t2",
        "turn_finished",
        json!({"text": "REFINE-REPORT"}),
    ));
    assert!(!tab.busy);

    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let notices: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Notice(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answers, vec!["T1-ANSWER"]);
    assert_eq!(notices, vec!["REFINE-REPORT"]);
}

#[test]
fn partial_delta_before_watch_turn_cancelled_and_turn_failed_does_not_duplicate() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.delta("HEL");

    // watch delivers turn_cancelled ahead of persisted model_output("HELLO") + tool execution.
    let _ = tab.watch(event(
        3,
        "t1",
        "turn_cancelled",
        json!({"reason": "cancelled"}),
    ));
    assert!(!tab.busy);

    let _ = tab.sub_event(event(
        1,
        "t1",
        "model_output",
        json!([
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "HELLO"}]},
            {"type": "function_call", "call_id": "c1", "name": "execute", "arguments": "{\"command\":\"sleep 1\"}"}
        ]),
    ));
    let _ = tab.sub_event(event(
        2,
        "t1",
        "execution_started",
        json!({"call_id": "c1", "command": "sleep 1"}),
    ));
    let _ = tab.sub_event(event(
        3,
        "t1",
        "turn_cancelled",
        json!({"reason": "cancelled"}),
    ));

    // t2 fails mid-stream with no model_output persisted: partial delta must flush once before the error.
    tab.begin(Some("t2".into()));
    tab.delta("PARTIAL");
    let _ = tab.watch(event(5, "t2", "turn_failed", json!({"reason": "boom"})));
    assert!(!tab.busy);
    let _ = tab.sub_event(event(5, "t2", "turn_failed", json!({"reason": "boom"})));

    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answers, vec!["HELLO", "PARTIAL"]);
}

#[test]
fn early_watch_turn_cancelled_does_not_duplicate_reasoning() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.reasoning("THINK");

    let _ = tab.watch(event(
        3,
        "t1",
        "turn_cancelled",
        json!({"reason": "cancelled"}),
    ));
    assert!(!tab.busy);

    let _ = tab.sub_event(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "function_call", "call_id": "c1", "name": "execute", "arguments": "{\"command\":\"ls\"}", "reasoning_content": ["THINK"]}]),
    ));
    let _ = tab.sub_event(event(
        2,
        "t1",
        "execution_started",
        json!({"call_id": "c1", "command": "ls"}),
    ));
    let _ = tab.sub_event(event(
        3,
        "t1",
        "turn_cancelled",
        json!({"reason": "cancelled"}),
    ));

    let reasonings: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Reasoning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasonings, vec!["THINK"]);
}

#[test]
fn early_watch_turn_failed_after_model_retry_does_not_resurface_discarded_stream() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.delta("OLD");

    let _ = tab.watch(event(3, "t1", "turn_failed", json!({"reason": "boom"})));
    assert!(!tab.busy);

    let _ = tab.sub_event(event(
        1,
        "t1",
        "model_retry",
        json!({"error": "timeout", "attempt": 1, "max_attempts": 3, "delay_ms": 1000}),
    ));
    let _ = tab.sub_event(event(3, "t1", "turn_failed", json!({"reason": "boom"})));

    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(answers.is_empty(), "{answers:?}");
}

#[test]
fn tool_call_started_reasoning_before_watch_cancel_does_not_duplicate() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.reasoning("THINK");
    tab.tool_call_started();

    let _ = tab.watch(event(
        3,
        "t1",
        "turn_cancelled",
        json!({"reason": "cancelled"}),
    ));
    assert!(!tab.busy);

    let _ = tab.sub_event(event(
        1,
        "t1",
        "model_output",
        json!([{"type": "function_call", "call_id": "c1", "name": "execute", "arguments": "{\"command\":\"ls\"}", "reasoning_content": ["THINK"]}]),
    ));
    let _ = tab.sub_event(event(
        2,
        "t1",
        "execution_started",
        json!({"call_id": "c1", "command": "ls"}),
    ));
    let _ = tab.sub_event(event(
        3,
        "t1",
        "turn_cancelled",
        json!({"reason": "cancelled"}),
    ));

    let reasonings: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Reasoning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasonings, vec!["THINK"]);
}

#[test]
fn partial_reasoning_before_watch_cancel_uses_complete_model_output_reasoning() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.reasoning("TH");

    let _ = tab.watch(event(
        3,
        "t1",
        "turn_cancelled",
        json!({"reason": "cancelled"}),
    ));
    assert!(!tab.busy);

    let _ = tab.sub_event(event(
        1,
        "t1",
        "model_output",
        json!([
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "HELLO"}]},
            {"type": "function_call", "call_id": "c1", "name": "execute", "arguments": "{\"command\":\"ls\"}", "reasoning_content": ["THINK"]}
        ]),
    ));
    let _ = tab.sub_event(event(
        2,
        "t1",
        "execution_started",
        json!({"call_id": "c1", "command": "ls"}),
    ));
    let _ = tab.sub_event(event(
        3,
        "t1",
        "turn_cancelled",
        json!({"reason": "cancelled"}),
    ));

    let reasonings: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Reasoning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasonings, vec!["THINK"]);
    assert_eq!(answers, vec!["HELLO"]);
}

#[test]
fn interleaved_reasoning_preserves_trailing_buffered_segment() {
    let mut app = app();
    let id = app.id;
    let tab = app.find(id).unwrap();
    tab.begin(Some("t1".into()));
    tab.reasoning("R1");
    tab.delta("A");
    tab.reasoning("R2");

    let _ = tab.sub_event(event(
        1,
        "t1",
        "model_output",
        json!([
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "A"}], "reasoning_content": ["R1", "R2"]}
        ]),
    ));

    let reasonings: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Reasoning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let answers: Vec<&str> = tab
        .cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasonings, vec!["R1", "R2"]);
    assert_eq!(answers, vec!["A"]);
}

#[test]
fn sidebar_breakpoints_and_overrides_preserve_the_input() {
    let mut app = app();
    app.cfg.fullscreen = true;
    let overview_x = |rows: &[Vec<String>]| {
        rows.iter().find_map(|row| {
            row.windows(8)
                .position(|cells| cells.concat() == "Overview")
        })
    };
    for (width, sidebar) in [(131, 0), (132, 26), (179, 26), (180, 38)] {
        let rows = drawn(&mut app, width, 40);
        assert_eq!(
            overview_x(&rows),
            (sidebar > 0).then_some(usize::from(width - 2 - sidebar))
        );
    }
    for (mode, width, expected) in [
        ("off", 180, None),
        ("compact", 180, Some(152)),
        ("full", 132, Some(92)),
    ] {
        app.sidebar_mode = mode.into();
        assert_eq!(overview_x(&drawn(&mut app, width, 40)), expected);
    }
}

#[test]
fn sidebar_details_and_bottom_bar_follow_actual_visibility() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.model = Some("provider/unique-model".into());
    app.git_commit = Some("abc1234".into());
    app.git_subject = Some("unique-commit-title".into());
    app.set_skills(vec![("skill".into(), String::new()); 17]);
    app.mcp_count = Some((2, 3));
    let text = |rows: Vec<Vec<String>>| {
        rows.into_iter()
            .map(|r| r.concat())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let wide = text(drawn(&mut app, 180, 50));
    assert!(wide.contains("unique-commit-title"), "{wide}");
    assert!(wide.contains("abc1234"), "{wide}");
    assert!(wide.contains("Skills 17"), "{wide}");
    assert!(wide.contains("MCP 2/3"), "{wide}");
    assert_eq!(wide.matches("unique-model").count(), 1, "{wide}");
    let compact = text(drawn(&mut app, 132, 50));
    assert!(!compact.contains("unique-commit-title"));
    assert!(compact.contains("abc1234"));
    app.sidebar_mode = "off".into();
    let hidden = text(drawn(&mut app, 180, 50));
    assert!(!hidden.contains("Overview"));
    assert!(hidden.contains("unique-model"), "{hidden}");
    app.sidebar_mode = "auto".into();
    let narrow = text(drawn(&mut app, 131, 50));
    assert!(narrow.contains("unique-model"), "{narrow}");
    app.cfg.fullscreen = false;
    let inline = text(drawn(&mut app, 180, 50));
    assert!(inline.contains("unique-model"), "{inline}");
}

/// The body's first column and the sidebar divider's column, read from
/// where the first assistant card's bar and the divider are.
fn geometry(rows: &[Vec<String>]) -> (usize, Option<usize>) {
    let body_x = rows[1..6]
        .iter()
        .find_map(|row| row.iter().position(|s| s == "┃"))
        .unwrap_or(0);
    let divider = rows[1..6]
        .iter()
        .find_map(|row| row.iter().position(|s| s == "│"));
    (body_x, divider)
}

#[test]
fn the_layout_matrix_gives_the_body_the_rows_the_status_bar_and_the_input_leave() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.cfg.max_width = 0;
    app.cells.push(Cell::Assistant {
        text: "正文".into(),
        head: true,
        at: String::new(),
    });
    // (width, height, sidebar x or hidden, body rows, body rows with a
    // dynamic line)
    for (width, height, sidebar, rows, rows_dyn) in [
        (80, 24, None, 20, 19),
        (110, 28, None, 22, 21),
        (131, 32, None, 26, 25),
        (132, 32, Some(104), 26, 25),
        (179, 40, Some(151), 34, 33),
        (180, 40, Some(140), 34, 33),
    ] {
        let drawn_rows = drawn(&mut app, width, height);
        let (x, divider) = geometry(&drawn_rows);
        assert_eq!(x, 2, "{width}x{height}");
        assert_eq!(divider.map(|d| d + 2), sidebar, "{width}x{height}: sidebar");
        // The body's last row is the one above the status bar.
        let status = drawn_rows.iter().position(|row| row[2] == "●").unwrap();
        assert_eq!(status - 1, rows, "{width}x{height}: body rows");
        assert!(
            drawn_rows[usize::from(height) - 1][2] == "F",
            "{width}x{height}: hint row"
        );
        // A dynamic line takes one of the body's rows.
        app.hint = Some("已保存".into());
        let drawn_rows = drawn(&mut app, width, height);
        let status = drawn_rows.iter().position(|row| row[2] == "●").unwrap();
        assert_eq!(
            status - 2,
            rows_dyn,
            "{width}x{height}: body rows with dynamic line"
        );
        app.hint = None;
    }
}

#[test]
fn the_input_is_one_row_when_compact_and_three_when_normal() {
    let mut app = app();
    app.cfg.fullscreen = true;
    // 24 rows: auto picks compact, the empty input is one row with the prompt.
    let rows = drawn(&mut app, 80, 24);
    assert_eq!(rows[22][2], "›", "{rows:#?}");
    assert_eq!(rows[21][2], "●");
    // 25 rows: normal, three rows with the prompt and the text on the
    // middle one, then the hint line.
    let rows = drawn(&mut app, 80, 25);
    assert_eq!(rows[21][2], " ");
    assert_eq!(rows[22][2], "›", "{rows:#?}");
    assert_eq!(rows[23][2], " ");
    assert_eq!(rows[20][2], "●");
    // A typed line that wraps grows the input; the cap stays at 10 rows.
    app.editor.set(&"字".repeat(800));
    let rows = drawn(&mut app, 80, 25);
    let status = rows.iter().position(|row| row[2] == "●").unwrap();
    assert_eq!(status, 25 - 1 - 10 - 1, "{rows:#?}");
    // Half and full screen keep a border so they can be told apart.
    app.editor.set("");
    app.key(alt('e'));
    let rows = drawn(&mut app, 80, 25);
    assert_eq!(rows[12][2], "╭", "{rows:#?}");
    assert_eq!(rows[23][2], "╰", "{rows:#?}");
}

#[test]
fn sidebar_resize_keeps_the_editor_and_status_visible() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.editor.set("sidebar-resize-draft");
    for (width, height) in [(180, 40), (132, 20), (80, 20), (180, 40)] {
        let rows = drawn(&mut app, width, height);
        let joined = rows
            .iter()
            .map(|row| row.concat())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("sidebar-resize-draft"),
            "{width}x{height}: {joined}"
        );
        // The last row is the hint line, the input is one row above it at
        // 20 rows (compact) or three at 40 (normal, prompt on the middle
        // row), and the status bar sits right above the input.
        let normal = usize::from(height > 24);
        let input = usize::from(height) - 2 - normal * 2;
        assert!(
            rows[input - 1].concat().replace(' ', "").contains("空闲"),
            "{width}x{height}: {joined}"
        );
        assert_eq!(rows[input + normal][2], "›", "{width}x{height}: {joined}");
    }
}

#[test]
fn progress_replay_snapshot_and_terminal_events() {
    use crate::rpc::types::{RetryProgress, TurnProgress};
    let mut app = app();
    app.begin(Some("t1".into()));
    app.apply(event(
        1,
        "t1",
        "execution_started",
        json!({"execution_id":"a"}),
    ));
    for n in 1..=10 {
        app.apply(event(
            n + 1,
            "t1",
            "progress_updated",
            json!({"execution_id":"a","label":"处理","current":n,"total":10,"updated_at":n}),
        ));
    }
    app.apply(event(
        12,
        "t1",
        "progress_updated",
        json!({"execution_id":"old","label":"过期","updated_at":12}),
    ));
    let notice = || {
        event(
            13,
            "t1",
            "session_notice",
            json!({"level":"warn","text":"仅一次"}),
        )
    };
    app.apply(notice());
    let usage = || event(14, "t1", "model_usage", json!({"input_tokens":8}));
    app.apply(usage());
    app.load(vec![notice(), usage()]);
    assert_eq!(app.usage.input, 8);
    let mut screen = Screen::new(100, 24);
    screen.paint(&mut app);
    let text = screen.joined();
    assert_eq!(text.matches("仅一次").count(), 1, "{text}");
    assert_eq!(text.matches("处理 10/10").count(), 1, "{text}");
    app.link = Link::Offline("断线".into());
    screen.paint(&mut app);
    assert!(!screen.joined().contains("处理 10/10"));
    app.link = Link::Ready;
    app.activity.restore(
        Some(Box::new(TurnProgress {
            turn_id: "t1".into(),
            execution_id: Some("b".into()),
            progress: Some(crate::rpc::types::ProgressItem {
                execution_id: Some("b".into()),
                label: "校验".into(),
                current: Some(2),
                ..Default::default()
            }),
            ..Default::default()
        })),
        Some("t1"),
    );
    assert_eq!(app.activity.line(0).as_deref(), Some("校验"));
    app.begin(Some("t2".into()));
    assert!(app.activity.line(0).is_none());
    app.begin(Some("t1".into()));
    let now = crate::schedule::now_millis();
    app.activity.restore(
        Some(Box::new(TurnProgress {
            turn_id: "t1".into(),
            retry: Some(RetryProgress {
                attempt: 2,
                max_attempts: 5,
                delay_ms: 30000,
                retry_at: Some(now + 3500),
                ..Default::default()
            }),
            ..Default::default()
        })),
        Some("t1"),
    );
    assert_eq!(app.activity.line(now).as_deref(), Some("重试 2/5 · 4s"));
    assert_eq!(app.activity.line(now + 3500), None);
    for (i, kind) in ["turn_cancelled", "turn_failed", "turn_finished"]
        .into_iter()
        .enumerate()
    {
        let seq = 15 + i as i64 * 2;
        app.begin(Some("t1".into()));
        app.apply(event(
            seq,
            "t1",
            "model_retry",
            json!({"attempt":1,"retry_at":now+10000}),
        ));
        assert!(app.activity.line(now).is_some());
        app.sub_event(event(seq + 1, "t1", kind, json!({})));
        assert!(app.activity.line(now).is_none());
    }
}

#[test]
fn historical_fork_preview_keeps_source_draft() {
    use crate::rpc::types::ForkBoundary;
    let mut app = app();
    app.load(history("original", "reply"));
    app.editor.set("unsent");
    app.open_outline();
    assert!(app.key(ctrl('f')).is_empty());
    let Some(popup::Popup::Picker(p)) = app.popups.last() else {
        panic!()
    };
    assert!(p.title.contains("新会话，文件不回退"));
    assert!(
        matches!(app.key(key(KeyCode::Enter)).as_slice(),[(_,Effect::Fork{target:Some((turn,ForkBoundary::After)),..})] if turn=="t1")
    );
    assert_eq!(app.editor.expanded(), "unsent");
    app.editor.set("/rewind");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert!(
        matches!(app.key(key(KeyCode::Enter)).as_slice(),[(_,Effect::Fork{target:Some((turn,ForkBoundary::Before)),prompt:None,..})] if turn=="t1")
    );
}

#[test]
fn recap_routes_only_deep_to_the_side_conversation() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.load(history("task", "answer"));
    for command in ["/recap", "/recap s1", "/context history"] {
        app.editor.set(command);
        assert!(matches!(
            app.key(key(KeyCode::Enter)).as_slice(),
            [(_, Effect::Query(_))]
        ));
    }
    app.editor.set("/source 1");
    app.key(key(KeyCode::Enter));
    assert_eq!(app.jump_cell, Some(0));
    app.editor.set("/timeline");
    app.key(key(KeyCode::Enter));
    assert!(matches!(app.popups.last(), Some(popup::Popup::Picker(_))));
    app.key(key(KeyCode::Esc));
    app.editor.set("/recap deep");
    assert!(
        matches!(app.key(key(KeyCode::Enter)).as_slice(), [(_, Effect::Btw{question,..})] if question.contains("来源"))
    );
}

#[test]
fn session_picker_preview_is_read_only_and_follows_selection() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.editor.attach(crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: "a".into(),
        name: None,
    });
    app.editor.insert("ab");
    app.key(key(KeyCode::Left));
    let rows = || {
        ["B", "C"]
            .map(|id| {
                popup::session_row(&popup::SessionInfo {
                    unread_count: 1,
                    id: id.into(),
                    title: id.into(),
                    workspace: "/project".into(),
                    name: None,
                    busy: false,
                    waiting: false,
                    failed: false,
                    pending: 1,
                    children: 0,
                    backend: None,
                    backend_profile: None,
                    archived: false,
                })
            })
            .to_vec()
    };
    app.pending_read = 3;
    app.show_picker(PickerKind::Sessions, "会话", rows(), 0);
    app.key(key(KeyCode::Char('p')));
    let (_, b) = app.sync_session_preview().unwrap();
    assert!(app.visible_read().is_none());
    assert_eq!(app.pending_read, 3);
    app.key(key(KeyCode::Down));
    let (id, c) = app.sync_session_preview().unwrap();
    assert_eq!(id, "C");
    app.finish_preview(
        &c,
        Ok(crate::rpc::types::SessionHistoryPageResult {
            events: vec![crate::rpc::types::SessionEvent {
                seq: 1,
                cursor: 1,
                at: String::new(),
                turn_id: "t".into(),
                kind: "user_message".into(),
                payload: json!({"content":"check-C"}),
            }],
            has_more: false,
        }),
    );
    app.finish_preview(&b, Err("late".into()));
    for (w, h, wide) in [
        (120, 30, true),
        (110, 18, true),
        (109, 18, false),
        (110, 17, false),
        (80, 24, false),
    ] {
        let screen = drawn(&mut app, w, h).concat().concat();
        assert_eq!(screen.contains("check-C"), wide, "{w}x{h}");
    }
    app.key(key(KeyCode::Tab));
    assert!(
        drawn(&mut app, 80, 24)
            .concat()
            .concat()
            .contains("check-C")
    );
    app.key(key(KeyCode::Up));
    app.key(key(KeyCode::Esc));
    assert!(
        matches!(app.popups.last(),Some(popup::Popup::Picker(p)) if p.filter=="p" && p.current().unwrap().id=="C")
    );
    app.key(key(KeyCode::Esc));
    app.finish_preview(&c, Err("closed".into()));
    assert!(app.popups.is_empty());
    assert_eq!(app.session.as_deref(), Some("s1"));
    app.key(key(KeyCode::Char('x')));
    assert!(app.editor.text().ends_with("axb"));
    assert_eq!(app.editor.attached().len(), 1);
    app.show_picker(PickerKind::Sessions, "会话", rows(), 1);
    assert!(
        matches!(app.key(key(KeyCode::Enter)).as_slice(), [(_,Effect::Open(Some(id)))] if id=="C")
    );
}

#[test]
fn artifacts_publication_shows_report_and_file_reference() {
    let mut app = app();
    let tab = app.find(app.tabs()[app.active()].id).unwrap();
    tab.apply(event(
        1,
        "t1",
        "result_published",
        json!({"title":"实验报告","text":"测量完成","artifacts":[{
            "id":"file1","session_id":"s1","turn_id":"t1","name":"指标.csv","size":12
        }]}),
    ));
    assert!(matches!(&tab.cells[0], Cell::Notice(msg)
        if ["实验报告", "测量完成", "file1", "指标.csv"].iter().all(|s| msg.contains(s))));
}

#[test]
fn inline_panel_refresh_shows_the_latest_revision_without_replaying_history() {
    let mut app = app();
    let mut screen = Screen::new(80, 24);
    for revision in 1..=3 {
        app.apply(event(
            revision,
            "t1",
            "ui_panel",
            json!({"id":"p","revision":revision,"title":"metrics","body":format!("score-{revision}")}),
        ));
        if revision != 2 {
            screen.paint(&mut app);
        }
    }
    screen.paint(&mut app);
    let text = screen.joined();
    assert_eq!(text.matches("score-3").count(), 1, "{text}");
    assert!(!text.contains("score-2"), "{text}");
    assert_eq!(text.matches("score-1").count(), 1, "{text}");
}

#[test]
fn i1_form_keeps_focus_across_panel_updates_validates_and_handles_external_resolve() {
    use super::popup::Popup;
    let mut app = app();
    let id = app.tabs()[app.active()].id;
    let tab = app.find(id).unwrap();
    tab.apply(event(
        1,
        "t1",
        "ui_table",
        json!({"title":"指标对比","columns":["方案","得分"],"rows":[["A",0.91],["B",0.96]]}),
    ));
    tab.apply(event(
        2,
        "t1",
        "ui_panel",
        json!({
            "id":"p1","revision":1,"title":"实验面板","body":"v1 metrics",
            "actions":[{"name":"approve","label":"采用"}]
        }),
    ));
    let mut terminal = Terminal::new(TestBackend::new(80, 28)).unwrap();
    let mut draw = |app: &mut App| {
        terminal.draw(|frame| view::fullscreen(app, frame)).unwrap();
        terminal.backend().to_string()
    };
    let s1 = draw(&mut app);
    assert!(s1.contains("指标对比") && s1.contains("0.96"), "{s1}");
    assert!(
        s1.contains("实验面板") && s1.contains("r1") && s1.contains("v1 metrics"),
        "{s1}"
    );
    assert!(s1.contains("[采用]"), "{s1}");

    // Open a form question.
    let form_payload = |decision_id: &str| {
        json!({
            "decision_id": decision_id,
            "kind": "question",
            "summary": "参数表单",
            "questions": [{
                "type": "form",
                "question": "请填写训练参数",
                "fields": [
                    {"name": "epochs", "label": "轮数", "type": "number", "required": true},
                    {"name": "mode", "label": "模式", "type": "select", "required": true,
                     "options": [{"value": "fast", "label": "快速"}, {"value": "acc", "label": "精准"}]},
                    {"name": "note", "label": "备注", "type": "text"},
                ]
            }]
        })
    };
    let tab = app.find(id).unwrap();
    tab.apply(event(3, "t1", "decision_opened", form_payload("d-form")));

    // Type invalid number, cycle select to "acc", move to note and type "keep-me".
    let tab = app.find(id).unwrap();
    for ch in "abc".chars() {
        tab.key(key(KeyCode::Char(ch)), &mut Link::Ready);
    }
    tab.key(key(KeyCode::Down), &mut Link::Ready);
    tab.key(key(KeyCode::Right), &mut Link::Ready);
    tab.key(key(KeyCode::Down), &mut Link::Ready);
    for ch in "keep-me".chars() {
        tab.key(key(KeyCode::Char(ch)), &mut Link::Ready);
    }

    // Update panel to r2 and push a second decision WHILE the form is half-filled.
    let tab = app.find(id).unwrap();
    tab.apply(event(
        4,
        "t1",
        "ui_panel",
        json!({
            "id":"p1","revision":2,"title":"实验面板","body":"v2 live update",
            "actions":[{"name":"approve","label":"采用"}]
        }),
    ));
    tab.apply(event(5, "t1", "decision_opened", form_payload("d-second")));
    let s2 = draw(&mut app);
    assert!(
        s2.contains("r2") && s2.contains("v2 live update") && !s2.contains("v1 metrics"),
        "{s2}"
    );
    let tab = app.find(id).unwrap();
    let Some(Popup::Ask(ask)) = tab.popups.last() else {
        panic!("form popup closed on panel update");
    };
    assert_eq!(ask.question.id, "d-form", "second decision stole focus");
    assert_eq!(ask.pick().focus, 2, "focus drifted after panel update");
    assert_eq!(ask.pick().form_values, vec!["abc", "acc", "keep-me"]);

    // Submit invalid number: stays open, preserves all fields, shows inline error, focuses field 0.
    let effects = tab.key(ctrl('s'), &mut Link::Ready);
    assert!(effects.is_empty(), "invalid form must not submit");
    let Some(Popup::Ask(ask)) = tab.popups.last() else {
        panic!("invalid submit closed form");
    };
    assert_eq!(ask.pick().focus, 0);
    assert_eq!(ask.pick().form_values, vec!["abc", "acc", "keep-me"]);
    assert!(
        ask.pick()
            .form_error
            .as_deref()
            .is_some_and(|e| e.contains("数字"))
    );

    // Fix epochs to 60 and submit.
    for _ in 0..3 {
        tab.key(key(KeyCode::Backspace), &mut Link::Ready);
    }
    for ch in "60".chars() {
        tab.key(key(KeyCode::Char(ch)), &mut Link::Ready);
    }
    let effects = tab.key(ctrl('s'), &mut Link::Ready);
    let answered = effects.into_iter().find_map(|eff| match eff {
        Effect::Answer {
            decision,
            accepted,
            answers,
            ..
        } => Some((decision, accepted, answers)),
        _ => None,
    });
    let (decision, accepted, answers) = answered.expect("valid form did not emit Effect::Answer");
    assert_eq!(decision, "d-form");
    assert!(accepted);
    let vals = answers.unwrap()[0].values.clone().unwrap();
    assert_eq!(vals["epochs"], json!(60));
    assert_eq!(vals["mode"], json!("acc"));
    assert_eq!(vals["note"], json!("keep-me"));

    // Resolve d-form and ensure queued d-second opens, then resolve d-second externally and moot d-third.
    tab.apply(event(
        6,
        "t1",
        "decision_resolved",
        json!({"decision_id":"d-form","accepted":true}),
    ));
    let Some(Popup::Ask(ask2)) = tab.popups.last() else {
        panic!("queued second decision did not open");
    };
    assert_eq!(ask2.question.id, "d-second");
    tab.apply(event(
        7,
        "t1",
        "decision_resolved",
        json!({"decision_id":"d-second","accepted":true,"origin":{"channel":"feishu"}}),
    ));
    assert!(
        tab.popups.is_empty(),
        "external resolve did not close popup"
    );
    assert_eq!(tab.hint.as_deref(), Some("已由别处接受"));

    tab.apply(event(8, "t1", "decision_opened", form_payload("d-third")));
    assert_eq!(tab.popups.len(), 1);
    tab.moot("d-third");
    assert!(tab.popups.is_empty(), "moot did not close popup");
    assert_eq!(tab.hint.as_deref(), Some("问题已失效"));
}

#[test]
fn board_keeps_action_identity_and_counts_each_session_once() {
    use super::state::InboxAction;
    use praxis_store::BoardSession;
    let row = |id: &str, parent: Option<&str>, cost: f64| BoardSession {
        id: id.into(),
        name: Some(id.into()),
        workspace: format!("/work/{id}"),
        parent: parent.map(str::to_owned),
        group: Some("team".into()),
        waiting: id == "beta",
        unread: usize::from(id == "beta"),
        own_cost_usd: Some(cost),
        ..Default::default()
    };
    let mut rows = vec![
        row("root", None, 1.),
        row("alpha", Some("root"), 2.),
        row("beta", Some("root"), 3.),
        row("other", None, 0.),
    ];
    let busy = || {
        vec![
            ("beta".into(), Some("turn-b".into())),
            ("other".into(), Some("turn-o".into())),
        ]
    };
    let mut app = app();
    app.pending_read = 9;
    app.key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    app.board_data(rows.clone(), busy());
    app.key(key(KeyCode::Left));
    let screen = drawn(&mut app, 80, 16).concat().concat().replace(' ', "");
    assert!(
        screen.contains("1待决定")
            && screen.contains("自身$1.000")
            && screen.contains("子树$6.000"),
        "{screen}"
    );
    assert!(app.visible_read().is_none());
    assert_eq!(app.pending_read, 9);
    app.key(key(KeyCode::Right));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Char('p')));
    let board = app.board.as_ref().unwrap();
    assert_eq!(board.total, Some(6.));
    assert_eq!(board.selected, 0);
    assert_eq!(board.current(), Some("beta"));
    assert_eq!(
        board.rows[0].session.as_ref().unwrap().group.as_deref(),
        Some("team")
    );
    assert!(
        drawn(&mut app, 80, 16)
            .concat()
            .concat()
            .replace(' ', "")
            .contains("1未读")
    );
    let type_line = |app: &mut App, text: &str| {
        for ch in text.chars() {
            assert!(app.key(key(KeyCode::Char(ch))).is_empty());
        }
        app.key(key(KeyCode::Enter))
    };
    type_line(&mut app, "tred");
    type_line(&mut app, "#red");
    assert_eq!(app.board.as_ref().unwrap().total, Some(3.));
    app.key(key(KeyCode::Esc));
    type_line(&mut app, "//work/beta");
    assert!(
        matches!(type_line(&mut app,"mgo").as_slice(),[(_,Effect::Send(InboxAction::Queue{session,..},_))] if session=="beta")
    );
    assert!(
        matches!(type_line(&mut app,"snow").as_slice(),[(_,Effect::Send(InboxAction::Steer{session,turn,..},_))] if session=="beta" && turn=="turn-b")
    );
    app.key(key(KeyCode::Esc));
    rows.reverse();
    app.board_data(rows.clone(), busy());
    assert!(
        matches!(app.key(key(KeyCode::Char('x'))).as_slice(),[(_,Effect::Cancel{session,turn})] if session=="beta" && turn=="turn-b")
    );
    rows.retain(|s| s.id != "beta");
    app.board_data(rows, busy());
    assert!(app.key(key(KeyCode::Char('x'))).is_empty());
    assert_eq!(app.session.as_deref(), Some("s1"));
}

#[test]
fn palette_search_pages_and_returns_the_image_draft() {
    let mut app = app();
    app.editor.attach(crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: "a".into(),
        name: None,
    });
    app.editor.insert("draft");
    app.key(key(KeyCode::Left));
    let saved = app.editor.snapshot();
    let open = |app: &mut App, query: &str| {
        app.key(ctrl('x'));
        app.key(key(KeyCode::Char('k')));
        for ch in query.chars() {
            app.key(key(KeyCode::Char(ch)));
        }
        let Some(popup::Popup::Picker(p)) = app.popups.last() else {
            panic!("missing palette")
        };
        p.current().unwrap().id.clone()
    };
    for query in ["模型", "model", "/model"] {
        assert_eq!(open(&mut app, query), "/model");
        app.key(key(KeyCode::Esc));
        assert_eq!(app.editor.text(), saved.text);
        assert_eq!(app.editor.cursor(), saved.cursor);
        assert_eq!(app.editor.attached(), saved.images);
    }
    assert_eq!(open(&mut app, "Ctrl+T"), "Ctrl+T");
    app.key(key(KeyCode::Enter));
    assert!(matches!(app.popups.last(), Some(popup::Popup::Pager(_))));
    app.key(key(KeyCode::Esc));
    assert_eq!(open(&mut app, "Ctrl+P"), "/sessions");
    assert!(matches!(
        app.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Sessions)]
    ));
    assert_eq!(open(&mut app, "name"), "/name");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert_eq!(app.editor.text(), "/name ");
    assert!(app.editor.attached().is_empty());
    app.key(key(KeyCode::Esc));
    assert_eq!(app.editor.cursor(), saved.cursor);
    assert_eq!(app.editor.attached(), saved.images);
    open(&mut app, "sidebar");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    app.editor.insert("off");
    assert!(
        matches!(app.key(key(KeyCode::Enter)).as_slice(),[(_,Effect::Sidebar(mode))] if mode=="off")
    );
    assert_eq!(app.editor.text(), saved.text);
    assert_eq!(app.editor.attached(), saved.images);
    open(&mut app, "");
    drawn(&mut app, 60, 5);
    app.key(key(KeyCode::PageDown));
    let screen = drawn(&mut app, 60, 5).concat().concat();
    let Some(popup::Popup::Picker(p)) = app.popups.last() else {
        panic!()
    };
    assert_eq!(p.page.get(), 2);
    assert!(
        screen.contains(&p.current().unwrap().id) && screen.contains('›'),
        "{screen}"
    );
}

#[test]
fn palette_uses_live_command_guards_and_never_auto_runs_mutations() {
    let mut app = app();
    app.busy = true;
    app.sidebar_mode = "off".into();
    app.editor.set("/palette");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    app.paste("compact");
    let screen = drawn(&mut app, 80, 8).concat().concat().replace(' ', "");
    assert!(screen.contains("等待当前回合结束"), "{screen}");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert!(
        matches!(app.popups.last(),Some(popup::Popup::Picker(p)) if p.kind==PickerKind::Palette)
    );
    app.busy = false;
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert_eq!(app.editor.text(), "/compact ");
    app.editor.clear();
    app.busy = true;
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('k')));
    app.paste("model");
    assert!(matches!(
        app.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Models { preview: false, .. })]
    ));
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('k')));
    app.paste("status");
    assert!(matches!(
        app.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Query(super::commands::Query::Status))]
    ));
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('k')));
    app.paste("cancel");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert_eq!(app.editor.text(), "/cancel ");
    assert!(app.key(key(KeyCode::Esc)).is_empty());
    assert!(app.busy);
}

#[test]
fn quick_mode_hides_tabs_and_hints_and_avoids_reflow() {
    let mut app = app();
    app.cfg.quick = true;
    app.density = crate::config::Density::Normal;
    let mut screen = Screen::new(80, 30);
    screen.paint(&mut app);
    let plan = view::plan(&app, Size::new(80, 30));
    assert_eq!(plan.height, 2);
    let text = screen.joined();
    assert!(!text.contains("1 新会话"), "{text}");
    assert!(!text.contains("F1 / ? 帮助"), "{text}");
    assert!(
        text.contains("● 空闲") && text.contains("输入消息"),
        "{text}"
    );

    app.printed = 3;
    app.key(ctrl('o'));
    assert_eq!(app.detail, Detail::Folded);
    assert!(!app.reflow);
    assert_eq!(app.printed, 3);
    assert_eq!(app.hint.as_deref(), Some("详情：折叠（仅影响后续输出）"));
    let plan = view::plan(&app, Size::new(80, 30));
    assert_eq!(plan.height, 3);

    app.key(ctrl('x'));
    assert!(app.leader);
    let plan = view::plan(&app, Size::new(80, 30));
    assert_eq!(plan.height, 3);
    app.key(key(KeyCode::Char('n')));
    assert_eq!(app.tabs().len(), 2);
    assert!(!app.reflow);
    screen.paint(&mut app);
    let plan = view::plan(&app, Size::new(80, 30));
    assert_eq!(plan.height, 3); // tab bar + status + input
    app.switch(0);
    assert!(!app.reflow);
    assert_eq!(app.printed, 3);

    app.key(ctrl('g'));
    app.key(key(KeyCode::Esc));
    assert!(!app.reflow);
    assert_eq!(app.printed, 3);
}

#[test]
fn quick_resume_command_quotes_special_chars_and_omits_secrets() {
    use std::path::Path;

    assert_eq!(super::driver::shell_quote("plain"), "'plain'");
    assert_eq!(
        super::driver::shell_quote("a'b $HOME `id`; rm"),
        "'a'\\''b $HOME `id`; rm'"
    );
    assert_eq!(
        super::driver::quick_resume_command("   ", Path::new("/tmp/ws"), None, None, None, None),
        None
    );

    let local = super::driver::quick_resume_command(
        "sess-123",
        Path::new("/tmp/my work's dir/$x"),
        None,
        Some(Path::new("/tmp/cfg's dir/config.toml")),
        Some(Path::new("/tmp/state dir")),
        Some("gpt-5"),
    )
    .unwrap();
    assert_eq!(
        local,
        "praxis chat --session 'sess-123' --workspace '/tmp/my work'\\''s dir/$x' --config '/tmp/cfg'\\''s dir/config.toml' --state-dir '/tmp/state dir' --model 'gpt-5'"
    );

    let minimal = super::driver::quick_resume_command(
        "sess-123",
        Path::new("/tmp/ws"),
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        minimal,
        "praxis chat --session 'sess-123' --workspace '/tmp/ws'"
    );

    let remote = super::driver::quick_resume_command(
        "sess-456",
        Path::new("/srv/app's dir"),
        Some("user@host;echo"),
        Some(Path::new("remote.toml")),
        Some(Path::new("/local/state/ignored")),
        None,
    )
    .unwrap();
    assert_eq!(
        remote,
        "praxis chat --session 'sess-456' --remote 'user@host;echo' --workspace '/srv/app'\\''s dir' --config 'remote.toml'"
    );
    assert!(!remote.contains("--state-dir"));
    assert!(!remote.contains("--base-url"));
    assert!(!remote.contains("--model"));

    let normal = super::driver::resume_command(
        "praxis",
        false,
        "sess-789",
        Path::new("/tmp/ws dir"),
        None,
        None,
        Some(Path::new("/tmp/st")),
        None,
    )
    .unwrap();
    assert_eq!(
        normal,
        "praxis --session 'sess-789' --workspace '/tmp/ws dir' --state-dir '/tmp/st'"
    );

    let slim = super::driver::resume_command(
        "praxis-remote",
        false,
        "sess-789",
        Path::new("/srv/ws"),
        Some("dev@box"),
        Some(Path::new("cfg.toml")),
        Some(Path::new("/ignored")),
        None,
    )
    .unwrap();
    assert_eq!(
        slim,
        "praxis-remote --session 'sess-789' --remote 'dev@box' --workspace '/srv/ws' --config 'cfg.toml'"
    );
}

#[test]
fn rich_inline_is_viewport_bounded_stabilizes_keeps_anchor_and_copies_source() {
    use super::vector_diagram::{DiagramAction, DiagramOutput, DiagramResult};
    let mut app = app();
    app.cfg.fullscreen = true;
    app.pictures.set(crate::config::ImageMode::Kitty);
    app.hint = Some("keep-hint".into());
    for i in 1..=150 {
        app.cells.push(Cell::Assistant {
            text: format!("条目 {i}\n\n$$\nx_{{{i}}} = \\frac{{{i}}}{{2}}\n$$"),
            head: true,
            at: String::new(),
        });
    }
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    let mut draw = |app: &mut App| {
        terminal.draw(|frame| view::fullscreen(app, frame)).unwrap();
    };

    // Streaming tail must not queue partial formulas.
    app.busy = true;
    app.delta("$$\n\\frac{1}{");
    draw(&mut app);
    let mut pending = app.pictures.take_rich_pending();
    assert!(
        !pending.is_empty() && pending.len() < 15,
        "{}",
        pending.len()
    );
    assert!(pending.iter().all(|r| !r.source.contains("\\frac{1}{")));

    // Completing inline results ignores tab id, keeps hint/preview, and stabilizes
    // (a height change may reveal a neighbor row, still strictly viewport-bounded).
    let mut total_completed = 0usize;
    for _ in 0..4 {
        if pending.is_empty() {
            break;
        }
        total_completed += pending.len();
        for req in pending {
            app.diagram_done(DiagramResult {
                tab: 999,
                key: req.key.clone(),
                action: DiagramAction::Inline,
                outcome: Ok(DiagramOutput::Preview(
                    crate::images::ImageRef {
                        sha256: req.key,
                        mime: "image/png".into(),
                        width: 240,
                        height: 80,
                        name: None,
                    },
                    image::DynamicImage::new_rgba8(240, 80),
                )),
            });
        }
        draw(&mut app);
        pending = app.pictures.take_rich_pending();
    }
    assert!(
        pending.is_empty(),
        "viewport did not stabilize: {}",
        pending.len()
    );
    assert!(total_completed < 15, "queued too many: {total_completed}");
    assert_eq!(app.hint.as_deref(), Some("keep-hint"));
    assert!(app.pictures.preview.is_none());
    draw(&mut app);
    assert!(app.pictures.take_rich_pending().is_empty());

    // Scrolled viewport keeps its anchored cell across a rich image revision bump.
    let target_cell = 10usize;
    app.timeline.scroll = app.rendered.starts[target_cell];
    draw(&mut app);
    let before_anchor = app.rendered.anchor(app.timeline.scroll);
    let reqs = app.pictures.take_rich_pending();
    assert!(!reqs.is_empty());
    let first = reqs[0].clone();
    app.diagram_done(DiagramResult {
        tab: 999,
        key: first.key.clone(),
        action: DiagramAction::Inline,
        outcome: Ok(DiagramOutput::Preview(
            crate::images::ImageRef {
                sha256: first.key,
                mime: "image/png".into(),
                width: 240,
                height: 120,
                name: None,
            },
            image::DynamicImage::new_rgba8(240, 120),
        )),
    });
    draw(&mut app);
    assert_eq!(
        app.rendered.anchor(app.timeline.scroll).map(|(c, _)| c),
        before_anchor.map(|(c, _)| c)
    );

    // Selecting over a rendered rich formula placeholder copies its LaTeX source.
    let top = app.timeline.scroll.min(app.timeline.max);
    let (slot_row, _) = (top..top + usize::from(app.layout.timeline.height))
        .find_map(|r| app.rendered.rich_sha_in(r, r).map(|s| (r, s.to_owned())))
        .expect("visible rich formula slot");
    let y = app.layout.timeline.y + (slot_row - top) as u16;
    let mouse = |kind, column, row| crossterm::event::MouseEvent {
        kind,
        column,
        row,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    let x = app.layout.timeline.x + 5;
    app.mouse(mouse(
        crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
        x,
        y,
    ));
    app.mouse(mouse(
        crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
        x + 5,
        y,
    ));
    let effects = app.mouse(mouse(
        crossterm::event::MouseEventKind::Up(crossterm::event::MouseButton::Left),
        x + 5,
        y,
    ));
    let copied = effects
        .into_iter()
        .find_map(|(_, eff)| match eff {
            Effect::Copy(text) => Some(text),
            _ => None,
        })
        .expect("copy effect for rich formula");
    assert!(copied.contains("= \\frac{"), "{copied}");
}

#[test]
fn open_file_tab_preserves_busy_draft_stream_and_deduplicates() {
    let mut app = app();
    app.cfg.fullscreen = true;
    let session_id = app.id;
    app.begin(Some("t1".into()));
    app.editor.set("keep my draft");

    // Open a Chinese/space path with :42 while the session turn is running.
    // Exact literal is probed first; on NotFound it falls back to path + line 42.
    let effects = app.open_file("笔记 目录/测试 计划.md:42");
    let (file_id, probe_req) = match effects.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile effect, got {} effects", other.len()),
    };
    assert_eq!(probe_req.path, "笔记 目录/测试 计划.md:42");
    assert_eq!(
        probe_req.fallback.as_deref(),
        Some("笔记 目录/测试 计划.md")
    );
    assert_eq!(probe_req.fallback_line, Some(42));
    let fb_effects = app.file_read_fallback(
        file_id,
        probe_req.epoch,
        probe_req.workspace.clone(),
        probe_req.fallback.clone().unwrap(),
        probe_req.fallback_line,
    );
    let (_, req) = match fb_effects.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected fallback ReadFile, got {} effects", other.len()),
    };
    assert_eq!(req.path, "笔记 目录/测试 计划.md");
    assert_eq!(app.active_file, Some(file_id));
    assert_eq!(app.entries().len(), 2);
    assert_eq!(app.open_sessions().0, vec!["s1".to_owned()]);

    // Deliver a simulated background stream delta to the hidden session.
    let is_active = app.active_file.is_none() && app.id == session_id;
    assert!(!is_active);
    if let Some(tab) = app.find(session_id) {
        tab.delta("后台流式内容");
        tab.unseen = Some(super::state::Unseen::Done);
    }

    // Complete the file read with 60 lines; Preview keeps target_line 42 until rendered.
    let body: String = (1..=60).map(|i| format!("第 {i} 行内容\n")).collect();
    app.finish_file_read(
        file_id,
        req.epoch,
        req.base_edit_gen,
        Ok((
            req.path.clone(),
            "abcdef0123456789".into(),
            body.into_bytes(),
        )),
    );
    assert_eq!(
        app.file(file_id).unwrap().mode,
        super::files::ViewMode::Preview
    );
    assert_eq!(app.file(file_id).unwrap().target_line, Some(42));

    // Reopening with :10 probes exact literal first, then reuses the open tab at line 10.
    let dup = app.open_file("./笔记 目录/测试 计划.md:10");
    let (dup_id, dup_req) = match dup.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!(
            "expected literal probe ReadFile, got {} effects",
            other.len()
        ),
    };
    assert_eq!(dup_req.path, "笔记 目录/测试 计划.md:10");
    let reuse = app.file_read_fallback(
        dup_id,
        dup_req.epoch,
        dup_req.workspace,
        dup_req.fallback.unwrap(),
        dup_req.fallback_line,
    );
    assert!(reuse.is_empty());
    assert_eq!(app.entries().len(), 2);
    assert_eq!(app.active_file, Some(file_id));
    assert_eq!(app.file(file_id).unwrap().target_line, Some(10));

    // Outside absolute paths keep their leading `/` so the daemon rejects them.
    assert_eq!(super::files::normalize_rel("/tmp/x", "/tmp/work"), "/tmp/x");
    assert_eq!(
        super::files::normalize_rel("/tmp/work/a.md", "/tmp/work"),
        "a.md"
    );
    assert_eq!(
        super::files::normalize_rel("/tmp/work2/a.md", "/tmp/work"),
        "/tmp/work2/a.md"
    );

    // Render the file view in Source mode with tab bar and verify header + line 10 appear.
    app.file_mut(file_id).unwrap().mode = super::files::ViewMode::Source;
    app.file_mut(file_id).unwrap().target_line = Some(10);
    let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let buf = terminal.backend().buffer();
    let rendered: String = (0..buf.area.height)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                row.push_str(sym);
                x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
            }
            row
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("测试 计划.md"), "{rendered}");
    assert!(rendered.contains("10  第 10 行内容"), "{rendered}");

    // Returning via Esc restores the session draft and shows streamed output.
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.active_file, None);
    assert_eq!(app.editor.text(), "keep my draft");
    assert!(app.tail().contains("后台流式内容"));
    assert_eq!(app.tabs().len(), 1);
}

#[test]
fn f1b_click_drag_diff_cite_and_readonly_artifact() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.set_workspace_files(vec!["笔记 目录/测试 计划.md".into(), "src/main.rs".into()]);
    app.editor.set("已有草稿");
    app.cells.push(Cell::Assistant {
        text: "请查看 笔记 目录/测试 计划.md:2".into(),
        head: true,
        at: String::new(),
    });

    // Render fullscreen to populate layout.timeline and layout.cells.
    let mut terminal = Terminal::new(TestBackend::new(80, 14)).unwrap();
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let row_y = (0..app.layout.cells.len())
        .find(|&y| app.layout.cells[y].concat().contains("测试 计划.md"))
        .expect("path row in timeline");
    let col_x = app.layout.cells[row_y]
        .iter()
        .position(|s| s == "测")
        .expect("chinese filename column") as u16;
    let pos = Position::new(
        app.layout.timeline.x + col_x,
        app.layout.timeline.y + row_y as u16,
    );
    let mouse = |kind, p: Position| MouseEvent {
        kind,
        column: p.x,
        row: p.y,
        modifiers: KeyModifiers::NONE,
    };

    // Drag across the path copies text instead of opening a peek.
    app.mouse(mouse(MouseEventKind::Down(MouseButton::Left), pos));
    app.mouse(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        Position::new(pos.x + 6, pos.y),
    ));
    let drag_effects = app.mouse(mouse(
        MouseEventKind::Up(MouseButton::Left),
        Position::new(pos.x + 6, pos.y),
    ));
    assert!(
        drag_effects
            .iter()
            .any(|(_, e)| matches!(e, Effect::Copy(_))),
        "drag must copy"
    );
    assert!(app.file_peek.is_none());

    // Plain click opens peek overlay and probes exact literal first before fallback.
    app.mouse(mouse(MouseEventKind::Down(MouseButton::Left), pos));
    let click_effects = app.mouse(mouse(MouseEventKind::Up(MouseButton::Left), pos));
    let (peek_id, probe) = match click_effects.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    assert_eq!(probe.path, "笔记 目录/测试 计划.md:2");
    let fb = app.file_read_fallback(
        peek_id,
        probe.epoch,
        probe.workspace,
        probe.fallback.unwrap(),
        probe.fallback_line,
    );
    let (_, req) = match fb.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected fallback ReadFile, got {} effects", other.len()),
    };
    assert_eq!(req.path, "笔记 目录/测试 计划.md");
    app.finish_file_read(
        peek_id,
        req.epoch,
        req.base_edit_gen,
        Ok((
            req.path.clone(),
            "rev12345".into(),
            b"l1\nl2\nl3\n".to_vec(),
        )),
    );
    assert_eq!(app.peek_doc().unwrap().target_line, Some(2));

    // Enter promotes peek to a tab without re-reading.
    let promote = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(promote.is_empty());
    assert!(app.file_peek.is_none());
    assert_eq!(app.active_file, Some(peek_id));
    assert_eq!(app.file(peek_id).unwrap().text, "l1\nl2\nl3");
    assert_eq!(app.file(peek_id).unwrap().current_bytes(), b"l1\nl2\nl3\n");

    // Re-previewing the open file borrows Existing(id) without re-reading.
    assert!(app.open_file_peek("笔记 目录/测试 计划.md").is_empty());
    assert!(matches!(
        app.file_peek,
        Some(super::files::PeekTarget::Existing(id)) if id == peek_id
    ));

    // `@` inside peek cites the path and keeps the existing draft.
    app.key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::NONE));
    assert!(app.file_peek.is_none());
    assert!(
        app.editor
            .text()
            .starts_with("已有草稿 @\"笔记 目录/测试 计划.md\"")
    );

    // Read-only artifact with the same name never aliases the workspace file tab.
    let art_eff = app.open_artifact_peek("art-1");
    let (art_id, art_req) = match art_eff.as_slice() {
        [(id, Effect::ReadArtifact(req))] => (*id, req.clone()),
        other => panic!("expected ReadArtifact, got {} effects", other.len()),
    };
    assert_ne!(art_id, peek_id);
    app.finish_artifact_read(
        art_id,
        art_req.epoch,
        Ok((
            Some("笔记 目录/测试 计划.md".into()),
            Some("sha999".into()),
            b"artifact body".to_vec(),
            true,
        )),
    );
    let art_doc = app.peek_doc().unwrap();
    assert_eq!(art_doc.artifact_id.as_deref(), Some("art-1"));
    assert!(art_doc.text.contains("归档只读"));
    app.close_file_peek();
    assert_eq!(app.file(peek_id).unwrap().text, "l1\nl2\nl3");

    // Diff browser `o` opens peek on the selected file.
    let mut browser = super::diff::Browser::new(None);
    browser.result = Some(Ok(Box::new(crate::rpc::types::WorkspaceDiffResult {
        branch: "main".into(),
        base: "HEAD".into(),
        target: "working".into(),
        files: vec![crate::rpc::types::DiffFile {
            kind: "M".into(),
            path: "src/main.rs".into(),
            added: 1,
            removed: 0,
            binary: false,
        }],
        remaining_bytes: 0,
        diff: String::new(),
        status: crate::rpc::types::WorkspaceDiffStatus::Changes,
    })));
    app.active_file = None;
    app.popups
        .push(super::popup::Popup::Pager(super::popup::Pager::new(
            "差异",
            super::popup::PagerSource::Diff(Box::new(browser)),
        )));
    let diff_eff = app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
    assert!(matches!(
        diff_eff.as_slice(),
        [(_, Effect::ReadFile(r))] if r.path == "src/main.rs"
    ));
}

#[test]
fn f2a_markdown_preview_outline_links_mode_memory_and_fallback() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.pictures.set(crate::config::ImageMode::Off);
    let md = concat!(
        "# 概述\n\n中文段落说明。\n\n",
        "| 指标 | 值 |\n| --- | --- |\n| loss | 0.42 |\n\n",
        "$$E = mc^2$$\n\n",
        "```mermaid\nflowchart LR\n  A[开始] --> B[结束]\n```\n\n",
        "```vega-lite\n{\"mark\":\"bar\",\"data\":{\"values\":[{\"x\":\"a\",\"y\":1},{\"x\":\"b\",\"y\":3}]},\"encoding\":{\"x\":{\"field\":\"x\"},\"y\":{\"field\":\"y\"}}}\n```\n\n",
        "参见 [说明](../other.md#sec) 与 [回概述](#概述)。\n\n",
        "\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n",
        "## 附录\n\n末尾内容。\n"
    );

    let eff = app.open_file("docs/计划.md");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok((req.path, "rev2a".into(), md.as_bytes().to_vec())),
    );
    assert_eq!(app.file(fid).unwrap().mode, super::files::ViewMode::Preview);

    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let buf = terminal.backend().buffer();
    let rendered: String = (0..buf.area.height)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                row.push_str(sym);
                x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
            }
            row
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("概述"), "{rendered}");
    assert!(rendered.contains("loss"), "{rendered}");
    assert!(rendered.contains("E=mc²"), "{rendered}");
    assert!(rendered.contains("Vega-Lite"), "{rendered}");
    assert!(
        rendered.contains("开始") || rendered.contains("mermaid"),
        "{rendered}"
    );
    assert!(rendered.contains("[预览]"), "{rendered}");

    // Jump to `附录` via outline picker, render, then press `b` to return.
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let jumped = app.file(fid).unwrap().scroll;
    assert!(jumped > 0, "expected scroll jump to 附录, got {jumped}");
    app.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().scroll, 0);

    // Relative link resolution keeps `..` escapes for daemon rejection.
    assert_eq!(
        super::files::resolve_relative_link("docs/计划.md", "../other.md#sec"),
        Some((Some("other.md".into()), Some("sec".into())))
    );
    assert_eq!(
        super::files::resolve_relative_link("docs/计划.md", "../../etc/passwd"),
        Some((Some("../etc/passwd".into()), None))
    );
    assert_eq!(
        super::files::resolve_relative_link("docs/计划.md", "https://example.com"),
        None
    );

    // Toggle Preview -> Source, close tab, reopen and confirm mode memory persists.
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().mode, super::files::ViewMode::Source);
    app.close();
    let reopen = app.open_file("docs/计划.md");
    let (fid2, _) = match reopen.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    assert_eq!(app.file(fid2).unwrap().mode, super::files::ViewMode::Source);
}

#[test]
fn f2a_symlink_peek_dedups_and_truncated_utf8_artifact_renders_prefix() {
    let mut app = app();
    let eff = app.open_file("real.md");
    let (real_id, real_req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        real_id,
        real_req.epoch,
        real_req.base_edit_gen,
        Ok((
            "real.md".into(),
            "r1".into(),
            b"line1\nline2\nline3\n".to_vec(),
        )),
    );

    // `/preview alias.md` canonicalizes to `real.md` -> converts to Existing(real_id), no duplicate tab.
    let peek_eff = app.open_file_peek("alias.md:2");
    let (peek_id, probe) = match peek_eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    let fb = app.file_read_fallback(
        peek_id,
        probe.epoch,
        probe.workspace,
        probe.fallback.unwrap(),
        probe.fallback_line,
    );
    let (_, alias_req) = match fb.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected fallback ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        peek_id,
        alias_req.epoch,
        alias_req.base_edit_gen,
        Ok((
            "real.md".into(),
            "r1".into(),
            b"line1\nline2\nline3\n".to_vec(),
        )),
    );
    assert!(matches!(
        app.file_peek,
        Some(super::files::PeekTarget::Existing(id)) if id == real_id
    ));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.files.len(), 1);
    assert_eq!(app.active_file, Some(real_id));
    assert_eq!(app.file(real_id).unwrap().target_line, Some(2));

    // Truncated 65536-byte read across 22000 Chinese chars keeps the valid prefix.
    let full = "中".repeat(22_000);
    let cut = full.as_bytes()[..65_536].to_vec();
    let art_eff = app.open_artifact_peek("art-utf8");
    let (art_id, art_req) = match art_eff.as_slice() {
        [(id, Effect::ReadArtifact(req))] => (*id, req.clone()),
        other => panic!("expected ReadArtifact, got {} effects", other.len()),
    };
    app.finish_artifact_read(
        art_id,
        art_req.epoch,
        Ok((Some("real.md".into()), None, cut, true)),
    );
    let doc = app.peek_doc().unwrap();
    assert!(
        matches!(doc.state, super::files::FileState::Ready),
        "{:?}",
        doc.state
    );
    assert!(doc.text.starts_with("中中中"));
    assert!(doc.text.contains("归档只读"));
    assert_eq!(app.files.len(), 1);
}

#[test]
fn f2b_split_width_gate_follow_anchor_and_stop_polling_on_close() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.pictures.set(crate::config::ImageMode::Off);
    let eff = app.open_file("run.log");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    let initial: String = (1..=30).map(|i| format!("log line {i}\n")).collect();
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok(("run.log".into(), "r1".into(), initial.into_bytes())),
    );

    // 100 columns cannot split (needs >= 125 for 60 + 1 + 60 + margins).
    let mut narrow = Terminal::new(TestBackend::new(100, 16)).unwrap();
    narrow
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    app.key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE));
    assert_eq!(app.split_doc, None);
    assert_eq!(app.layout.file_pane.width, 0);

    // 130 columns enables side-by-side chat + file, both >= 60 cols.
    let mut wide = Terminal::new(TestBackend::new(130, 16)).unwrap();
    wide.draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    app.key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE));
    assert_eq!(app.split_doc, Some(fid));
    wide.draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    assert!(app.layout.timeline.width >= 60, "{:?}", app.layout.timeline);
    assert!(
        app.layout.file_pane.width >= 60,
        "{:?}",
        app.layout.file_pane
    );

    // Away from bottom: external appends keep scroll position; single-flight blocks duplicates.
    app.key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().scroll, 2);
    assert!(!app.file(fid).unwrap().follow);
    let r1 = app.request_file_refresh(fid, true);
    assert_eq!(r1.len(), 1);
    assert!(app.request_file_refresh(fid, true).is_empty());
    let grown: String = (1..=60).map(|i| format!("log line {i}\n")).collect();
    app.finish_file_read(
        fid,
        req.epoch,
        0,
        Ok(("run.log".into(), "r2".into(), grown.as_bytes().to_vec())),
    );
    assert_eq!(app.file(fid).unwrap().scroll, 2);

    // Enable follow (`f`): shows the tail page (multiple trailing lines + last line).
    app.key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().follow);
    wide.draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let tail_text = {
        let buf = wide.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(tail_text.contains("log line 60"), "{tail_text}");
    assert!(tail_text.contains("log line 55"), "{tail_text}");
    let grown2: String = (1..=80).map(|i| format!("log line {i}\n")).collect();
    app.finish_file_read(
        fid,
        req.epoch,
        0,
        Ok(("run.log".into(), "r3".into(), grown2.into_bytes())),
    );
    wide.draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let tail_text2 = {
        let buf = wide.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(tail_text2.contains("log line 80"), "{tail_text2}");
    assert!(tail_text2.contains("log line 75"), "{tail_text2}");

    // Non-UTF-8 refresh clears `refreshing` so pressing `r` recovers valid text.
    app.finish_file_read(
        fid,
        req.epoch,
        0,
        Ok(("run.log".into(), "r-bad".into(), vec![0xff, 0xfe])),
    );
    assert!(matches!(
        app.file(fid).unwrap().state,
        super::files::FileState::Error(_)
    ));
    assert!(!app.file(fid).unwrap().refreshing);
    let retry = app.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    assert_eq!(retry.len(), 1);
    app.finish_file_read(
        fid,
        req.epoch,
        0,
        Ok(("run.log".into(), "r4".into(), b"recovered\n".to_vec())),
    );
    assert!(matches!(
        app.file(fid).unwrap().state,
        super::files::FileState::Ready
    ));
    assert_eq!(app.file(fid).unwrap().text, "recovered");
    assert_eq!(app.file(fid).unwrap().current_bytes(), b"recovered\n");

    // Closing the file tab stops polling and clears split_doc.
    app.close();
    assert_eq!(app.split_doc, None);
    assert!(app.visible_file_ids().is_empty());
    assert!(app.next_file_poll_delay().is_none());
}

#[test]
fn f2_audit_duplicate_headings_source_anchor_offset_images_and_linear_links() {
    // 1. O(N) line indexing handles 50k links swiftly.
    let many: String = (0..50_000).map(|i| format!("[l{i}](a.md)\n")).collect();
    let t0 = std::time::Instant::now();
    let links = super::markdown::links(&many);
    assert_eq!(links.len(), 50_000);
    assert_eq!(links.last().unwrap().source_line, 50_000);
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        t0.elapsed()
    );

    // 2. Duplicate headings + TOC link + relative image preview + heading-relative offset.
    let mut md =
        String::from("目录：[安装](#安装)\n\n## 安装\n\n第一处安装说明。\n\n![图](图.png)\n\n");
    for i in 1..=60 {
        md.push_str(&format!("第一段第 {i} 行内容\n\n"));
    }
    md.push_str("## 安装\n\n第二处安装说明。\n");

    let mut app = app();
    app.cfg.fullscreen = true;
    app.pictures.set(crate::config::ImageMode::Off);
    let eff = app.open_file("docs/guide.md");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok((req.path, "g1".into(), md.as_bytes().to_vec())),
    );
    let mut term = Terminal::new(TestBackend::new(80, 14)).unwrap();
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();

    // When ImageMode::Off, relative images are NOT fetched or decoded; placeholder shows.
    let img_reqs = app.take_doc_image_requests();
    assert!(img_reqs.is_empty(), "Off mode must not fetch doc images");
    let img_rendered: String = {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(
        img_rendered.contains("图.png") || img_rendered.contains("图片"),
        "{img_rendered}"
    );

    // Jump to the SECOND `## 安装` (`#安装-1`) via anchor — must skip TOC and 1st heading.
    assert!(app.file_mut(fid).unwrap().jump_to_anchor("安装-1"));
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let second_text: String = {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(second_text.contains("第二处安装说明"), "{second_text}");
    assert!(!second_text.contains("第一处安装说明"), "{second_text}");

    // Long single section offset preserved across external append.
    app.file_mut(fid).unwrap().scroll = 50;
    let grown = format!("{md}\n追加末尾行。\n");
    app.finish_file_read(
        fid,
        req.epoch,
        0,
        Ok(("docs/guide.md".into(), "g2".into(), grown.into_bytes())),
    );
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    assert_eq!(app.file(fid).unwrap().scroll, 50);

    // 3. Cross-document `#anchor` jumps in Source mode too.
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().mode, super::files::ViewMode::Source);
    app.file_mut(fid).unwrap().pending_anchor = Some("安装-1".into());
    app.file_mut(fid).unwrap().scroll = 0;
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    assert!(
        app.file(fid).unwrap().scroll > 50,
        "expected source anchor jump"
    );
}

#[test]
fn f3a_edit_save_snapshot_undo_conflict_and_dirty_guards() {
    let mut app = app();
    app.cfg.fullscreen = true;
    let eff = app.open_file("note.txt");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    let initial = b"\xef\xbb\xbfhello\r\n".to_vec();
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok(("note.txt".into(), "rev0".into(), initial.clone())),
    );
    assert_eq!(app.file(fid).unwrap().current_bytes(), initial);
    assert!(!app.file(fid).unwrap().is_dirty());

    // Enter edit mode, type 'A', and start saving snapshot A.
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().editing);
    app.key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().is_dirty());
    let save_eff = app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let write_req = match save_eff.as_slice() {
        [(id, Effect::WriteFile(req))] if *id == fid => req.clone(),
        other => panic!("expected WriteFile, got {} effects", other.len()),
    };
    assert_eq!(write_req.expected_revision.as_deref(), Some("rev0"));
    assert_eq!(write_req.bytes, b"\xef\xbb\xbfAhello\r\n");

    // While save A is in flight, type 'B' and receive a stale external refresh.
    app.key(KeyEvent::new(KeyCode::Char('B'), KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().text, "ABhello");
    app.finish_file_read(
        fid,
        req.epoch,
        0,
        Ok((
            "note.txt".into(),
            "ext-rev".into(),
            b"\xef\xbb\xbfEXT\r\n".to_vec(),
        )),
    );
    // In-flight refresh must NOT overwrite buffer while saving; it sets refresh_after.
    assert_eq!(app.file(fid).unwrap().text, "ABhello");
    assert!(
        app.file(fid)
            .unwrap()
            .saving
            .as_ref()
            .unwrap()
            .refresh_after
    );

    // Save A succeeds -> baseline advances to A, B remains dirty, refresh_after fires.
    let after_save = app.finish_file_save_ok(fid, req.epoch, "note.txt".into(), "revA".into());
    assert!(matches!(after_save.as_slice(), [(_, Effect::ReadFile(_))]));
    assert!(app.file(fid).unwrap().is_dirty());
    assert_eq!(app.file(fid).unwrap().text, "ABhello");

    // Undo 'B' back to snapshot A -> clean!
    app.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
    assert_eq!(app.file(fid).unwrap().text, "Ahello");
    assert!(!app.file(fid).unwrap().is_dirty());

    // Edit again and trigger an in-flight read isolation check (must not overwrite dirty buffer).
    let stale_gen = app.file(fid).unwrap().edit_gen;
    app.key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().is_dirty());
    app.finish_file_read(
        fid,
        req.epoch,
        stale_gen,
        Ok((
            "note.txt".into(),
            "revDisk".into(),
            b"\xef\xbb\xbfDISK\r\n".to_vec(),
        )),
    );
    assert_eq!(app.file(fid).unwrap().text, "AXhello");
    assert_eq!(
        app.file(fid)
            .unwrap()
            .conflict
            .as_ref()
            .map(|(r, _)| r.as_str()),
        Some("revDisk")
    );

    // Exit edit, open conflict diff, verify diff renders, then Save-As cancels/submits.
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.file(fid).unwrap().editing);
    app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().conflict_diff_open);
    let mut term = Terminal::new(TestBackend::new(80, 12)).unwrap();
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let diff_buf: String = {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(diff_buf.contains("- DISK"), "{diff_buf}");
    assert!(diff_buf.contains("+ AXhello"), "{diff_buf}");

    // Overwrite viewed conflict revision (`O`) passes `revDisk`.
    let ov = app.key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
    assert!(matches!(
        ov.as_slice(),
        [(_, Effect::WriteFile(r))] if r.expected_revision.as_deref() == Some("revDisk")
    ));
    app.finish_file_save_err(fid, req.epoch, Some("conflict".into()), "changed".into());
    assert!(app.file(fid).unwrap().is_dirty());

    // Dirty close & quit prompt cancel/failure keep buffer intact.
    assert!(app.close().is_empty());
    assert_eq!(
        app.pending_file_action,
        Some(super::app::PendingFileAction::Close(fid))
    );
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.pending_file_action.is_none());
    assert_eq!(app.file(fid).unwrap().text, "AXhello");

    assert!(
        app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL))
            .is_empty()
    );
    assert_eq!(
        app.pending_file_action,
        Some(super::app::PendingFileAction::Quit(fid))
    );
    let retry_save = app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    assert!(matches!(retry_save.as_slice(), [(_, Effect::WriteFile(_))]));
    app.finish_file_save_err(fid, req.epoch, Some("failed".into()), "disk full".into());
    assert!(app.pending_file_action.is_none());
    assert!(!app.quit);
    assert!(app.file(fid).unwrap().is_dirty());

    // Discard on close removes the tab cleanly.
    app.close();
    app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(app.files.is_empty());
}

#[test]
fn f2_residual_duplicate_lines_visible_images_eviction_and_gen_order() {
    let buf_text = |term: &Terminal<TestBackend>| -> String {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    // 1. Two identical "结论" lines separated by 50 paragraphs in the same section.
    let mut md = String::from("# 分析\n\n结论\n\n");
    for i in 1..=50 {
        md.push_str(&format!("中间段落 {i}\n\n"));
    }
    let second_line = md.lines().count() + 1;
    md.push_str("结论\n\n第二处独有尾巴。\n");

    let mut app = app();
    app.cfg.fullscreen = true;
    app.pictures.set(crate::config::ImageMode::Off);
    let eff = app.open_file("docs/dup.md");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok((req.path.clone(), "d1".into(), md.as_bytes().to_vec())),
    );
    app.file_mut(fid).unwrap().target_line = Some(second_line);
    let mut term = Terminal::new(TestBackend::new(80, 12)).unwrap();
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let second_view = buf_text(&term);
    assert!(second_view.contains("第二处独有尾巴"), "{second_view}");
    assert!(!second_view.contains("中间段落 1\n"), "{second_view}");

    // Ambiguous duplicate (extra rendered "结论" from "**结论**") falls back to exact Source line.
    let amb_src = format!(
        "# 分析\n\n结论\n\n{}",
        (1..=20).map(|i| format!("行 {i}\n\n")).collect::<String>()
    );
    let amb_line = amb_src.lines().count() + 1;
    let amb_doc = format!("{amb_src}结论\n\n**结论**\n");
    let mut app_amb = super::tests::app();
    app_amb.cfg.fullscreen = true;
    app_amb.pictures.set(crate::config::ImageMode::Off);
    let eff = app_amb.open_file("docs/amb.md");
    let (aid, areq) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app_amb.finish_file_read(
        aid,
        areq.epoch,
        areq.base_edit_gen,
        Ok((areq.path, "a1".into(), amb_doc.into_bytes())),
    );
    app_amb.file_mut(aid).unwrap().target_line = Some(amb_line);
    term.draw(|f| view::fullscreen(&mut app_amb, f)).unwrap();
    assert_eq!(
        app_amb.file(aid).unwrap().mode,
        super::files::ViewMode::Source
    );
    let amb_expected_scroll = (amb_line - 1).min(app_amb.file(aid).unwrap().max_scroll());
    assert_eq!(app_amb.file(aid).unwrap().scroll, amb_expected_scroll);
    assert!(
        buf_text(&term).contains(&format!("{amb_line}  结论")),
        "{}",
        buf_text(&term)
    );

    // 2. Visible-only + protocol-gated doc image fetch, eviction recovery, and out-of-order gen guard.
    let mut img_md = String::from("# 图片\n\n![可见](fig-a.png)\n\n");
    for i in 1..=40 {
        img_md.push_str(&format!("间隔 {i}\n\n"));
    }
    img_md.push_str("![屏外](fig-off.png)\n");
    let mut app2 = super::tests::app();
    app2.cfg.fullscreen = true;
    app2.pictures.set(crate::config::ImageMode::Kitty);
    let eff = app2.open_file("docs/imgs.md");
    let (iid, ireq) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app2.finish_file_read(
        iid,
        ireq.epoch,
        ireq.base_edit_gen,
        Ok((ireq.path, "i1".into(), img_md.into_bytes())),
    );
    term.draw(|f| view::fullscreen(&mut app2, f)).unwrap();
    let reqs_a = app2.take_doc_image_requests();
    assert_eq!(reqs_a.len(), 1, "only visible image should be requested");
    assert_eq!(reqs_a[0].4, "docs/fig-a.png");
    let gen_a = reqs_a[0].2;

    // Force refresh (`r`) increments image_gen so stale A returning AFTER B must NOT overwrite B.
    let _ = app2.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    term.draw(|f| view::fullscreen(&mut app2, f)).unwrap();
    let reqs_b = app2.take_doc_image_requests();
    assert_eq!(reqs_b.len(), 1);
    let gen_b = reqs_b[0].2;
    assert!(gen_b > gen_a);

    let mk_img = |sha: &str| {
        (
            crate::images::ImageRef {
                sha256: sha.into(),
                mime: "image/png".into(),
                width: 8,
                height: 8,
                name: Some("docs/fig-a.png".into()),
            },
            image::DynamicImage::new_rgba8(8, 8),
        )
    };
    // B arrives first, then stale A arrives later.
    app2.finish_doc_image(
        iid,
        ireq.epoch,
        gen_b,
        "docs/fig-a.png".into(),
        Ok(mk_img("sha-b")),
    );
    app2.finish_doc_image(
        iid,
        ireq.epoch,
        gen_a,
        "docs/fig-a.png".into(),
        Ok(mk_img("sha-a")),
    );
    assert_eq!(
        app2.file(iid)
            .unwrap()
            .doc_images
            .get("docs/fig-a.png")
            .and_then(Option::as_ref)
            .map(|r| r.sha256.as_str()),
        Some("sha-b")
    );
    assert!(!app2.pictures.has_rich_image("sha-a"));
    assert!(app2.pictures.has_rich_image("sha-b"));

    // Evict sha-b by filling 128 newer rich images; scrolling/redrawing re-requests instead of going blank.
    for i in 0..128 {
        let sha = format!("fill-{i}");
        app2.pictures.insert_rich(sha.clone(), Some(mk_img(&sha)));
    }
    assert!(!app2.pictures.has_rich_image("sha-b"));
    term.draw(|f| view::fullscreen(&mut app2, f)).unwrap();
    assert!(app2.pictures.take_missing().is_empty());
    let refetch = app2.take_doc_image_requests();
    assert_eq!(refetch.len(), 1);
    assert_eq!(refetch[0].4, "docs/fig-a.png");
}

#[test]
fn f3a_data_loss_fixes_quit_conflict_symlink_saveas_and_mixed_eol() {
    let mut app = app();
    app.cfg.fullscreen = true;

    // 6. Mixed line endings open clean and no-op save preserves exact bytes.
    let eff_a = app.open_file("a.txt");
    let (aid, req_a) = match eff_a.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    let mixed = b"a\r\nb\n".to_vec();
    app.finish_file_read(
        aid,
        req_a.epoch,
        req_a.base_edit_gen,
        Ok(("a.txt".into(), "r0".into(), mixed.clone())),
    );
    assert!(!app.file(aid).unwrap().is_dirty());
    assert_eq!(app.file(aid).unwrap().current_bytes(), mixed);
    let noop_save = app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert!(matches!(
        noop_save.as_slice(),
        [(_, Effect::WriteFile(r))] if r.bytes == mixed
    ));
    app.finish_file_save_ok(aid, req_a.epoch, "a.txt".into(), "r0".into());

    // Dirty file A + dirty file B.
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.file(aid).unwrap().is_dirty());

    let eff_b = app.open_file("b.txt");
    let (bid, req_b) = match eff_b.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        bid,
        req_b.epoch,
        req_b.base_edit_gen,
        Ok(("b.txt".into(), "b0".into(), b"orig-b\n".to_vec())),
    );
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('B'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.file(bid).unwrap().is_dirty());

    // 1. Switch back to chat: /quit, /exit, and double Ctrl+C all route through request_quit.
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.active_file, None);
    for cmd in ["/quit", "/exit"] {
        app.editor.set(cmd);
        let eff = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(eff.is_empty(), "{cmd} must not emit Effect::Quit");
        assert_eq!(
            app.pending_file_action,
            Some(super::app::PendingFileAction::Quit(aid))
        );
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.active_file, None);
    }
    let _ = app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    let eff_cc = app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(
        eff_cc.is_empty(),
        "double Ctrl+C must not bypass dirty guard"
    );
    assert_eq!(
        app.pending_file_action,
        Some(super::app::PendingFileAction::Quit(aid))
    );

    // 2. Discarding first dirty file on Quit prompts for the second before exiting.
    let eff_d1 = app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(eff_d1.is_empty());
    assert!(!app.file(aid).unwrap().is_dirty());
    assert!(app.file(bid).unwrap().is_dirty());
    assert_eq!(
        app.pending_file_action,
        Some(super::app::PendingFileAction::Quit(bid))
    );
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.file(bid).unwrap().is_dirty());

    // 3. Conflict: O refused before viewing diff; after viewing B, polling C keeps B locked.
    app.switch_file(bid);
    app.finish_file_read(
        bid,
        req_b.epoch,
        0,
        Ok(("b.txt".into(), "revB".into(), b"disk-B\n".to_vec())),
    );
    let refused = app.key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
    assert!(refused.is_empty(), "O must require viewing diff first");
    assert!(app.file(bid).unwrap().conflict_viewed_rev.is_none());

    app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert_eq!(
        app.file(bid).unwrap().conflict_viewed_rev.as_deref(),
        Some("revB")
    );
    // External write C arrives while diff on B is open -> must NOT replace B.
    app.finish_file_read(
        bid,
        req_b.epoch,
        0,
        Ok(("b.txt".into(), "revC".into(), b"disk-C\n".to_vec())),
    );
    assert_eq!(
        app.file(bid)
            .unwrap()
            .conflict
            .as_ref()
            .map(|(r, _)| r.as_str()),
        Some("revB")
    );
    let ov = app.key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
    assert!(matches!(
        ov.as_slice(),
        [(_, Effect::WriteFile(r))] if r.expected_revision.as_deref() == Some("revB")
    ));
    app.finish_file_save_err(bid, req_b.epoch, Some("conflict".into()), "changed".into());
    assert!(app.file(bid).unwrap().conflict_viewed_rev.is_none());
    assert!(!app.file(bid).unwrap().conflict_diff_open);

    // 4. Dirty A refreshed after disk replaced A with symlink to open B must NOT delete A.
    app.switch_file(aid);
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('Z'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.file(aid).unwrap().is_dirty());
    app.finish_file_read(
        aid,
        req_a.epoch,
        0,
        Ok(("b.txt".into(), "b-link".into(), b"orig-b\n".to_vec())),
    );
    assert!(
        app.file(aid).is_some(),
        "dirty A must never be deleted on refresh"
    );
    assert!(app.file(aid).unwrap().text.contains('Z'));
    assert_eq!(app.file(aid).unwrap().path, "a.txt");

    // 5. Save-As to c.txt bumps epoch so stale in-flight read for a.txt is ignored.
    let old_epoch = app.file(aid).unwrap().epoch;
    app.key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT));
    for ch in "c.txt".chars() {
        app.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let save_as = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(save_as.as_slice(), [(_, Effect::WriteFile(_))]));
    app.finish_file_save_ok(aid, old_epoch, "c.txt".into(), "revC-new".into());
    assert!(app.file(aid).unwrap().epoch > old_epoch);
    assert_eq!(app.file(aid).unwrap().path, "c.txt");
    app.finish_file_read(
        aid,
        old_epoch,
        0,
        Ok(("a.txt".into(), "stale".into(), b"stale-old\n".to_vec())),
    );
    assert_eq!(app.file(aid).unwrap().path, "c.txt");
    assert!(app.file(aid).unwrap().text.contains('Z'));

    // Discard remaining dirty B on Quit -> emits Effect::Quit only once all dirty files are resolved.
    let eff_q = app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    assert!(eff_q.is_empty());
    let eff_d2 = app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(matches!(eff_d2.as_slice(), [(_, Effect::Quit)]));
}

#[test]
fn f3b_search_replace_live_split_and_checkbox_toggle() {
    let buf_text = |term: &Terminal<TestBackend>| -> String {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let mut md = String::from(
        "# 计划\n\n- [ ] 任务一 foo\n- [ ] 任务二\n\n```md\n- [ ] 代码块伪任务\n```\n\n",
    );
    for i in 1..=30 {
        md.push_str(&format!("段落 {i}\n\n"));
    }
    md.push_str("## 尾部 foo\n\n末尾说明。\n");

    let mut app = app();
    app.cfg.fullscreen = true;
    app.pictures.set(crate::config::ImageMode::Off);
    let eff = app.open_file("PLAN.md");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok(("PLAN.md".into(), "p1".into(), md.as_bytes().to_vec())),
    );

    // Search `/` + `n` cycles matches and highlights matching line number in Source mode.
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    for ch in "foo".chars() {
        app.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().search_matches.len(), 2);
    assert_eq!(app.file(fid).unwrap().highlight_line, Some(3));
    let mut term80 = Terminal::new(TestBackend::new(80, 14)).unwrap();
    term80.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let buf = term80.backend().buffer();
    let hit_cell = (0..buf.area.height)
        .find_map(|y| {
            let row: String = (0..6).map(|x| buf[(x, y)].symbol()).collect();
            row.trim_start().starts_with("3  ").then(|| {
                (0..6)
                    .find(|&x| buf[(x, y)].symbol() == "3")
                    .map(|x| &buf[(x, y)])
            })?
        })
        .expect("highlighted line 3 gutter");
    assert!(
        hit_cell.modifier.contains(ratatui::style::Modifier::BOLD),
        "matched line number should be highlighted: {:?}",
        hit_cell
    );
    app.key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().highlight_line.unwrap() > 10);

    // Replace all `S` (pre-filled with active search query "foo" -> "bar") and undo in a single step (`u`).
    app.key(KeyEvent::new(KeyCode::Char('S'), KeyModifiers::SHIFT));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    for ch in "bar".chars() {
        app.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().text.matches("bar").count(), 2);
    assert_eq!(app.file(fid).unwrap().text.matches("foo").count(), 0);
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().text.matches("foo").count(), 2);
    assert_eq!(app.file(fid).unwrap().text.matches("bar").count(), 0);

    // Checkbox picker skips fenced code block fake checkbox and toggles ONLY target task.
    app.file_mut(fid).unwrap().scroll = 0;
    app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().checkboxes.len(), 2);
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().text.contains("- [ ] 任务一 foo"));
    assert!(app.file(fid).unwrap().text.contains("- [x] 任务二"));
    assert!(app.file(fid).unwrap().text.contains("- [ ] 代码块伪任务"));
    assert!(app.file(fid).unwrap().is_dirty());

    // External write while checkbox edit is unsaved must NOT overwrite local buffer.
    app.finish_file_read(
        fid,
        req.epoch,
        0,
        Ok(("PLAN.md".into(), "p-ext".into(), b"# external\n".to_vec())),
    );
    assert!(app.file(fid).unwrap().text.contains("- [x] 任务二"));
    assert!(app.file(fid).unwrap().conflict.is_some());

    // Undo restores the checkbox back to `[ ]`.
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().text.contains("- [ ] 任务二"));

    // 140-col edit mode renders source + live preview side-by-side reflecting unsaved edits;
    // 80-col edit mode collapses to a single pane without the vertical split divider.
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('#'), KeyModifiers::NONE));
    let mut term140 = Terminal::new(TestBackend::new(140, 16)).unwrap();
    term140.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let wide = buf_text(&term140);
    assert!(
        wide.contains('│'),
        "140 cols should show live split divider"
    );
    assert!(wide.contains("编辑+实时预览"), "{wide}");

    term80.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let narrow = buf_text(&term80);
    assert!(
        !narrow.contains('│'),
        "80 cols must collapse to single pane"
    );

    // Save-As conflict on existing target keeps SaveAs prompt open and never reads/conflicts original A.
    let eff_sa = app.open_file("a/p.md");
    let (sid, sreq) = match eff_sa.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.pictures.set(crate::config::ImageMode::Kitty);
    app.finish_file_read(
        sid,
        sreq.epoch,
        sreq.base_edit_gen,
        Ok((
            "a/p.md".into(),
            "pa1".into(),
            "# img\n\n![图](x.png)\n".as_bytes().to_vec(),
        )),
    );
    term80.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let img_a = app.take_doc_image_requests();
    assert_eq!(img_a.len(), 1);
    assert_eq!(img_a[0].4, "a/x.png");
    app.finish_doc_image(
        sid,
        sreq.epoch,
        img_a[0].2,
        "a/x.png".into(),
        Ok((
            crate::images::ImageRef {
                sha256: "sha-ax".into(),
                mime: "image/png".into(),
                width: 8,
                height: 8,
                name: Some("a/x.png".into()),
            },
            image::DynamicImage::new_rgba8(8, 8),
        )),
    );

    app.key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT));
    for ch in "exists.md".chars() {
        app.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let sa_eff = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(sa_eff.as_slice(), [(_, Effect::WriteFile(_))]));
    let sa_err = app.finish_file_save_err(
        sid,
        sreq.epoch,
        Some("conflict".into()),
        "target exists".into(),
    );
    assert!(
        sa_err.is_empty(),
        "Save-As conflict must not re-read original file"
    );
    assert!(app.file(sid).unwrap().conflict.is_none());
    assert_eq!(
        app.file_prompt,
        Some(super::app::FilePrompt::SaveAs {
            doc_id: sid,
            buf: "exists.md".into(),
        })
    );

    // Changing path to b/p.md and succeeding invalidates preview_cache and resolves b/x.png.
    app.file_prompt = Some(super::app::FilePrompt::SaveAs {
        doc_id: sid,
        buf: "b/p.md".into(),
    });
    let sb_eff = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(sb_eff.as_slice(), [(_, Effect::WriteFile(_))]));
    app.finish_file_save_ok(sid, sreq.epoch, "b/p.md".into(), "pb1".into());
    term80.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let img_b = app.take_doc_image_requests();
    assert_eq!(img_b.len(), 1, "Save-As to b/p.md must re-resolve b/x.png");
    assert_eq!(img_b[0].4, "b/x.png");
}

#[test]
fn f4a_csv_grid_verbatim_round_trip_short_rows_undo_and_100k_viewport() {
    let buf_text = |term: &Terminal<TestBackend>| -> String {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let raw = concat!(
        "id,note,big\n",
        "00123,\"a,b\",999999999999999999999999999999\n",
        "q1,\"跨行\n中文\",\"\"\"hi\"\"\"\n",
        "short_only\n"
    );
    let mut app = app();
    app.cfg.fullscreen = true;
    let eff = app.open_file("data.csv");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok(("data.csv".into(), "c1".into(), raw.as_bytes().to_vec())),
    );
    assert_eq!(app.file(fid).unwrap().mode, super::files::ViewMode::Table);
    assert!(!app.file(fid).unwrap().is_dirty());
    assert_eq!(app.file(fid).unwrap().current_bytes(), raw.as_bytes());

    // Render grid: formula bar shows B2? cursor starts at A2 ("00123").
    let mut term = Terminal::new(TestBackend::new(80, 14)).unwrap();
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let grid = buf_text(&term);
    assert!(grid.contains("A2 [CSV]"), "{grid}");
    assert!(grid.contains("00123"), "{grid}");
    assert!(grid.contains("A:id"), "{grid}");
    assert!(grid.contains("跨行↵中文"), "{grid}");

    // Toggling Table <-> Source and Header toggle `H` never dirty bytes.
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().mode, super::files::ViewMode::Source);
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert_eq!(app.file(fid).unwrap().mode, super::files::ViewMode::Table);
    app.key(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
    assert!(!app.file(fid).unwrap().table.as_ref().unwrap().has_header);
    app.key(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
    assert!(app.file(fid).unwrap().table.as_ref().unwrap().has_header);
    assert!(!app.file(fid).unwrap().is_dirty());
    assert_eq!(app.file(fid).unwrap().current_bytes(), raw.as_bytes());

    // Edit A2: "00123" -> "00124", verify field-by-field round-trip and short row stays len 1.
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().is_dirty());
    let saved = String::from_utf8(app.file(fid).unwrap().current_bytes()).unwrap();
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(saved.as_bytes());
    let parsed: Vec<Vec<String>> = rdr
        .records()
        .map(|r| r.unwrap().iter().map(str::to_owned).collect())
        .collect();
    assert_eq!(parsed[0], vec!["id", "note", "big"]);
    assert_eq!(
        parsed[1],
        vec!["00124", "a,b", "999999999999999999999999999999"]
    );
    assert_eq!(parsed[2], vec!["q1", "跨行\n中文", "\"hi\""]);
    assert_eq!(
        parsed[3],
        vec!["short_only"],
        "short row must not be padded"
    );

    // Edit past end of short row pads only that edited row.
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().rows[3],
        vec!["short_only", "", "z"]
    );

    // Undo across Source toggle restores short row len 1, then restores "00123".
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().rows[3],
        vec!["short_only"]
    );
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
    assert!(!app.file(fid).unwrap().is_dirty());
    assert_eq!(app.file(fid).unwrap().current_bytes(), raw.as_bytes());

    // Unclosed quote in CSV keeps Source mode with parse error (and preserves text intact).
    let eff_bad = app.open_file("bad.csv");
    let (bid, breq) = match eff_bad.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        bid,
        breq.epoch,
        breq.base_edit_gen,
        Ok(("bad.csv".into(), "b1".into(), b"a,b\n\"unclosed".to_vec())),
    );
    assert_eq!(app.file(bid).unwrap().mode, super::files::ViewMode::Source);
    assert!(
        app.file(bid)
            .unwrap()
            .table_error
            .as_deref()
            .is_some_and(|e| e.contains("表格解析失败")),
        "{:?}",
        app.file(bid).unwrap().table_error
    );

    // 100k-row CSV scrolls and draws only the visible viewport swiftly.
    let mut big_csv = String::with_capacity(2_000_000);
    big_csv.push_str("epoch,loss\n");
    for i in 1..=100_000 {
        big_csv.push_str(&format!("{i},0.{:05}\n", i % 100_000));
    }
    let t0 = std::time::Instant::now();
    let eff_big = app.open_file("big.csv");
    let (gid, greq) = match eff_big.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        gid,
        greq.epoch,
        greq.base_edit_gen,
        Ok(("big.csv".into(), "g1".into(), big_csv.into_bytes())),
    );
    app.key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT));
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let tail = buf_text(&term);
    assert!(tail.contains("100000"), "{tail}");
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        t0.elapsed()
    );
}

#[test]
fn f3_p1_stale_search_utf8_checkbox_rev_and_delta_undo_budget() {
    let mut term = Terminal::new(TestBackend::new(80, 12)).unwrap();

    // 1. Source `a.txt` has "ab", search "b" -> (1, 1, 2), external refresh writes "中文" -> must NOT panic.
    let mut app = app();
    app.cfg.fullscreen = true;
    let eff = app.open_file("a.txt");
    let (aid, areq) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        aid,
        areq.epoch,
        areq.base_edit_gen,
        Ok(("a.txt".into(), "r1".into(), b"ab".to_vec())),
    );
    app.key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.file(aid).unwrap().search_matches, vec![(1, 1, 2)]);
    app.finish_file_read(
        aid,
        areq.epoch,
        0,
        Ok(("a.txt".into(), "r2".into(), "中文".as_bytes().to_vec())),
    );
    assert!(app.file(aid).unwrap().search_matches.is_empty());
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();

    // 2. Checkbox picker binds `(doc_id, content_rev)`: external insert at top refuses stale toggle and refreshes picker.
    let eff_md = app.open_file("todo.md");
    let (mid, mreq) = match eff_md.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        mid,
        mreq.epoch,
        mreq.base_edit_gen,
        Ok(("todo.md".into(), "m1".into(), b"- [ ] old\n".to_vec())),
    );
    app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    app.finish_file_read(
        mid,
        mreq.epoch,
        0,
        Ok((
            "todo.md".into(),
            "m2".into(),
            b"- [ ] inserted\n- [ ] old\n".to_vec(),
        )),
    );
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.file(mid).unwrap().text.contains("- [ ] inserted"));
    assert!(app.file(mid).unwrap().text.contains("- [ ] old"));
    assert!(!app.file(mid).unwrap().is_dirty());

    // 3. 128 single-char edits on a 6 MiB file store compact deltas, not 128 full 6 MiB copies (~768 MiB).
    let eff_big = app.open_file("six.txt");
    let (bid, breq) = match eff_big.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    let six_mb = vec![b'x'; 6 * 1024 * 1024];
    app.finish_file_read(
        bid,
        breq.epoch,
        breq.base_edit_gen,
        Ok(("six.txt".into(), "s1".into(), six_mb)),
    );
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
    for _ in 0..128 {
        app.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    }
    assert_eq!(app.file(bid).unwrap().text.len(), 6 * 1024 * 1024 + 128);
    let undo_bytes = app.file(bid).unwrap().undo_bytes();
    assert!(
        undo_bytes <= 1024,
        "expected compact delta undo history, got {undo_bytes} bytes"
    );
    app.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
    assert_eq!(app.file(bid).unwrap().text.len(), 6 * 1024 * 1024 + 127);
}

#[test]
fn f4b_multiselect_tsv_paste_structure_freeze_widths_and_f4a_fixes() {
    use super::table::TableAction;
    let buf_text = |term: &Terminal<TestBackend>| {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut term = Terminal::new(TestBackend::new(34, 14)).unwrap();

    // 1. F4a P1 #2: CRLF record separator + quoted in-field LF preserved byte-for-byte on edit & reload.
    let mut app = app();
    app.cfg.fullscreen = true;
    let raw_crlf = "id,note\r\n1,\"甲\n乙\"\r\n";
    let eff = app.open_file("crlf.csv");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok(("crlf.csv".into(), "r1".into(), raw_crlf.as_bytes().to_vec())),
    );
    // Edit cell A2: "1" -> "2" WITHOUT pressing second Enter yet (tests F4a P1 #1!).
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().table_editing());
    assert!(
        app.file(fid).unwrap().is_dirty(),
        "active cell_edit must mark document dirty even before Enter"
    );

    // External refresh while cell_edit is active must NOT drop cell_edit!
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok((
            "crlf.csv".into(),
            "r2".into(),
            "id,note\r\n9,\"外部\"\r\n".as_bytes().to_vec(),
        )),
    );
    assert!(app.file(fid).unwrap().table_editing());
    assert_eq!(
        app.file(fid)
            .unwrap()
            .table
            .as_ref()
            .unwrap()
            .cell_edit
            .as_deref(),
        Some("2")
    );
    assert!(app.file(fid).unwrap().conflict.is_some());

    // Ctrl+Q while cell_edit is active prompts instead of quitting silently.
    let quit_eff = app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    assert!(quit_eff.is_empty());
    assert!(matches!(
        app.pending_file_action,
        Some(super::app::PendingFileAction::Quit(id)) if id == fid
    ));
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.pending_file_action.is_none());

    // Ctrl+S while cell_edit is active commits cell_edit first and emits WriteFile with exact bytes.
    let save_eff = app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let written = match save_eff.as_slice() {
        [(_, Effect::WriteFile(wreq))] => wreq.bytes.clone(),
        other => panic!("expected WriteFile, got {} effects", other.len()),
    };
    assert!(!app.file(fid).unwrap().table_editing());
    let expected = "id,note\r\n2,\"甲\n乙\"\r\n";
    assert_eq!(
        String::from_utf8(written.clone()).unwrap(),
        expected,
        "record CRLF and quoted in-field LF must both survive save"
    );
    // Reload field-by-field into a fresh TableData and verify.
    let reloaded = super::table::TableData::parse_bytes(&written, b',').unwrap();
    assert!(reloaded.record_crlf);
    assert_eq!(reloaded.rows, vec![vec!["id", "note"], vec!["2", "甲\n乙"]]);

    // 2. F4a P2 #4: H toggle header off + p twice preserves `has_header == false` and cursor.
    let eff_hdr = app.open_file("hdr.csv");
    let (hid, hreq) = match eff_hdr.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        hid,
        hreq.epoch,
        hreq.base_edit_gen,
        Ok(("hdr.csv".into(), "h1".into(), b"a,b\n1,2\n3,4\n".to_vec())),
    );
    app.key(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert!(!app.file(hid).unwrap().table.as_ref().unwrap().has_header);
    let cursor_before = app.file(hid).unwrap().table.as_ref().unwrap().cursor;
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert_eq!(app.file(hid).unwrap().mode, super::files::ViewMode::Table);
    assert!(!app.file(hid).unwrap().table.as_ref().unwrap().has_header);
    assert_eq!(
        app.file(hid).unwrap().table.as_ref().unwrap().cursor,
        cursor_before
    );

    // 3. F4a P2 #3: Read-only archived CSV rejects Enter/e/S/paste/structure mutations.
    let mut ro = super::files::FileDoc::new_artifact(99, None, "/ws".into(), "a1".into(), None);
    ro.apply_artifact_read(Some("out.csv".into()), None, b"k,v\n1,2\n", false);
    assert_eq!(ro.mode, super::files::ViewMode::Table);
    assert!(
        ro.table_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .is_err()
    );
    assert!(!ro.table_editing());
    assert!(ro.table_paste_tsv("9\t9").is_err());
    assert!(ro.table_action(TableAction::DeleteRow).is_err());
    assert_eq!(ro.replace_all("1", "9"), 0);
    // View-only actions still succeed on archived CSV.
    assert!(ro.table_action(TableAction::ToggleFreeze).is_ok());
    assert!(ro.table_action(TableAction::WidenCol).is_ok());

    // 4. F4b: Multi-cell selection, TSV copy, atomic multiline TSV paste + 1-step undo/redo,
    //    out-of-range paste rejected atomically, freeze col A + horizontal scroll, col widths,
    //    and row/col structure actions.
    let eff_g = app.open_file("grid.csv");
    let (gid, greq) = match eff_g.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    let grid_raw = "id,c1,c2,c3,c4\nR1,a,b,c,d\nR2,e,f,g,h\nR3,i,j,k,l\n";
    app.finish_file_read(
        gid,
        greq.epoch,
        greq.base_edit_gen,
        Ok(("grid.csv".into(), "g1".into(), grid_raw.as_bytes().to_vec())),
    );
    // Shift+Right, Shift+Down selects A2:B3 and copies TSV.
    app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));
    let copy_eff = app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    match copy_eff.as_slice() {
        [(_, Effect::Copy(tsv))] => assert_eq!(tsv, "R1\ta\nR2\te"),
        other => panic!("expected Copy, got {} effects", other.len()),
    }
    // Paste multiline quoted TSV starting at A2 (1 atomic undo step).
    let before_paste = app.file(gid).unwrap().text.clone();
    app.file_mut(gid)
        .unwrap()
        .table_paste_tsv("X1\t\"m1\nm2\"\nX2\tY2")
        .unwrap();
    assert_eq!(
        app.file(gid).unwrap().table.as_ref().unwrap().rows[1][1],
        "m1\nm2"
    );
    assert!(app.file_mut(gid).unwrap().undo_edit());
    assert_eq!(app.file(gid).unwrap().text, before_paste);
    assert!(app.file_mut(gid).unwrap().redo_edit());
    assert_eq!(
        app.file(gid).unwrap().table.as_ref().unwrap().rows[2][1],
        "Y2"
    );
    // Out-of-range paste is rejected atomically with no partial mutation.
    let before_bad = app.file(gid).unwrap().text.clone();
    assert!(
        app.file_mut(gid)
            .unwrap()
            .table_paste_tsv("1\t2\t3\t4\t5\t6\t7")
            .is_err()
    );
    assert_eq!(app.file(gid).unwrap().text, before_bad);

    // Freeze col A (`F`), widen col B (`]`), scroll right to col E -> col A stays pinned left of `┃`.
    app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('F'), KeyModifiers::SHIFT));
    assert_eq!(
        app.file(gid).unwrap().table.as_ref().unwrap().frozen_cols,
        1
    );
    app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    let auto_w = app
        .file(gid)
        .unwrap()
        .table
        .as_ref()
        .unwrap()
        .effective_col_width(1);
    app.key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE));
    assert_eq!(
        app.file(gid)
            .unwrap()
            .table
            .as_ref()
            .unwrap()
            .effective_col_width(1),
        (auto_w + 4).clamp(6, 48)
    );
    app.key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
    assert_eq!(
        app.file(gid).unwrap().table.as_ref().unwrap().col_widths[1],
        0
    );
    for _ in 0..4 {
        app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    }
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let frozen_screen = buf_text(&term);
    assert!(frozen_screen.contains("A:id"), "{frozen_screen}");
    assert!(frozen_screen.contains("┃"), "{frozen_screen}");
    assert!(frozen_screen.contains("E:c4"), "{frozen_screen}");
    assert!(
        !frozen_screen.contains("B:c1"),
        "B:c1 should scroll off while A:id stays frozen:\n{frozen_screen}"
    );

    // Structure actions: insert row, duplicate row, move row up, delete row, insert/dup/move/delete col.
    let tdoc = app.file_mut(gid).unwrap();
    let n0 = tdoc.table.as_ref().unwrap().rows.len();
    tdoc.table_action(TableAction::InsertRowBelow).unwrap();
    assert_eq!(tdoc.table.as_ref().unwrap().rows.len(), n0 + 1);
    tdoc.table_action(TableAction::DuplicateRow).unwrap();
    assert_eq!(tdoc.table.as_ref().unwrap().rows.len(), n0 + 2);
    tdoc.table_action(TableAction::MoveRowUp).unwrap();
    tdoc.table_action(TableAction::DeleteRow).unwrap();
    assert_eq!(tdoc.table.as_ref().unwrap().rows.len(), n0 + 1);
    let c0 = tdoc.table.as_ref().unwrap().max_cols;
    tdoc.table_action(TableAction::InsertColRight).unwrap();
    assert_eq!(tdoc.table.as_ref().unwrap().max_cols, c0 + 1);
    tdoc.table_action(TableAction::DuplicateCol).unwrap();
    assert_eq!(tdoc.table.as_ref().unwrap().max_cols, c0 + 2);
    tdoc.table_action(TableAction::MoveColLeft).unwrap();
    tdoc.table_action(TableAction::DeleteCol).unwrap();
    assert_eq!(tdoc.table.as_ref().unwrap().max_cols, c0 + 1);

    // Verify saved bytes parse cleanly as valid CSV.
    let out_bytes = tdoc.current_bytes();
    let reparsed = super::table::TableData::parse_bytes(&out_bytes, b',').unwrap();
    assert_eq!(reparsed.rows.len(), n0 + 1);
    assert_eq!(reparsed.max_cols, c0 + 1);
}

#[test]
fn f4b_review_fixes_mouse_commit_cell_paste_and_blank_tsv_row() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
    let mut app = app();
    app.cfg.fullscreen = true;
    let raw = "c1,c2\na1,b1\na2,b2\na3,b3\na4,b4\n";
    let eff = app.open_file("fix.csv");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok(("fix.csv".into(), "r1".into(), raw.as_bytes().to_vec())),
    );
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();

    // 1. P1: Editing A2 then clicking B2 commits A2 first and leaves B2 untouched.
    let (b2_x, b2_y) = {
        let t = app.file(fid).unwrap().table.as_ref().unwrap();
        let (_, x0, _) = t.last_cols.iter().find(|&&(c, _, _)| c == 1).unwrap();
        (*x0, t.last_rect.y + 2)
    };
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('9'), KeyModifiers::NONE));
    assert!(app.file(fid).unwrap().table_editing());
    app.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: b2_x,
        row: b2_y,
        modifiers: KeyModifiers::NONE,
    });
    {
        let t = app.file(fid).unwrap().table.as_ref().unwrap();
        assert!(t.cell_edit.is_none());
        assert_eq!(t.cursor, (1, 1));
        assert_eq!(t.rows[1], vec!["a9", "b1"]);
    }
    // Pressing Enter/Ctrl+S now must NOT write A2's text into B2.
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().rows[1],
        vec!["a9", "b1"]
    );

    // 1b. P1: Editing B2 then mouse wheel ScrollDown commits B2 first, leaving target row untouched.
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('8'), KeyModifiers::NONE));
    app.mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: b2_x,
        row: b2_y,
        modifiers: KeyModifiers::NONE,
    });
    {
        let t = app.file(fid).unwrap().table.as_ref().unwrap();
        assert!(t.cell_edit.is_none());
        assert_eq!(t.cursor, (4, 1));
        assert_eq!(t.rows[1][1], "b8");
        assert_eq!(t.rows[4][1], "b4");
    }

    // 2. P1: Paste while editing a cell stays inside `cell_edit` (Tab/newline included),
    //    never alters neighbor cells, Esc cancels cleanly, Enter commits verbatim.
    app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        app.file_mut(fid)
            .unwrap()
            .table_paste_tsv("X\tY\nZ\tW")
            .is_err()
    );
    app.file_mut(fid)
        .unwrap()
        .table_paste_cell("\tmid\nline2")
        .unwrap();
    // Esc discards pasted text without touching current or neighbor cells.
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().rows[1],
        vec!["a9", "b8"]
    );
    // Enter -> paste -> Enter commits Tab & newline inside A2 only (B2 and A3 untouched).
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.file_mut(fid)
        .unwrap()
        .table_paste_cell("\tX\nY")
        .unwrap();
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().rows[1],
        vec!["a9\tX\nY", "b8"]
    );
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().rows[2],
        vec!["a2", "b2"]
    );

    // 3. P2: Single-column Excel paste `甲\n\n乙` preserves blank middle row across 3 rows.
    let eff_p = app.open_file("paste.csv");
    let (pid, preq) = match eff_p.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        pid,
        preq.epoch,
        preq.base_edit_gen,
        Ok((
            "paste.csv".into(),
            "p1".into(),
            b"v\nr1\nr2\nr3\nr4\n".to_vec(),
        )),
    );
    app.file_mut(pid)
        .unwrap()
        .table_paste_tsv("甲\n\n乙")
        .unwrap();
    let rows = &app.file(pid).unwrap().table.as_ref().unwrap().rows;
    assert_eq!(rows[1], vec!["甲"]);
    assert_eq!(
        rows[2],
        vec![""],
        "blank line must clear row 2 instead of being skipped"
    );
    assert_eq!(rows[3], vec!["乙"]);
    assert_eq!(rows[4], vec!["r4"]);

    // Trailing newline after `甲\n\n乙\n` must NOT create a 4th row; quoted multiline blank line stays inside field.
    app.file_mut(pid).unwrap().undo_edit();
    app.file_mut(pid)
        .unwrap()
        .table_paste_tsv("\"p1\n\np2\"\n\n乙\n")
        .unwrap();
    let rows = &app.file(pid).unwrap().table.as_ref().unwrap().rows;
    assert_eq!(rows[1], vec!["p1\n\np2"]);
    assert_eq!(rows[2], vec![""]);
    assert_eq!(rows[3], vec!["乙"]);
    assert_eq!(rows[4], vec!["r4"]);
}

#[test]
fn f4c_filter_sort_frozen_paste_apply_stats_and_export() {
    use super::table::{TableAction, TableData};

    let mut term = Terminal::new(TestBackend::new(90, 14)).unwrap();
    let mut app = app();
    app.cfg.fullscreen = true;
    let raw = concat!(
        "id,group,score\n",
        "r1,keep,10\n",
        "r2,drop,99\n",
        "r3,keep,30\n",
        "r4,keep,20\n",
    );
    let eff = app.open_file("metrics.csv");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok(("metrics.csv".into(), "m1".into(), raw.as_bytes().to_vec())),
    );

    // Filter `group=keep` -> hides r2(99); sort score desc -> [r3(30), r4(20), r1(10)].
    assert_eq!(
        app.file_mut(fid)
            .unwrap()
            .table_set_filter("group=keep".into()),
        Some(3)
    );
    {
        let t = app.file_mut(fid).unwrap().table.as_mut().unwrap();
        t.cursor.1 = 2; // score column
    }
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE)); // asc
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE)); // desc
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().view_rows,
        vec![3, 4, 1]
    );
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let rendered = {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(rendered.contains("筛选:group=keep"), "{rendered}");
    assert!(rendered.contains("排序:C↓"), "{rendered}");
    assert!(
        !rendered.contains("r2"),
        "hidden row must not render:\n{rendered}"
    );

    // MoveRowUp while sorted must be refused explicitly.
    assert!(
        app.file_mut(fid)
            .unwrap()
            .table_action(TableAction::MoveRowUp)
            .is_err()
    );

    // Paste `"5\n50"` onto top two visible rows (`r3`, `r4`), changing sort keys mid-paste.
    app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    {
        let t = app.file_mut(fid).unwrap().table.as_mut().unwrap();
        t.cursor.1 = 2;
    }
    app.file_mut(fid).unwrap().table_paste_tsv("5\n50").unwrap();
    {
        let t = app.file(fid).unwrap().table.as_ref().unwrap();
        assert_eq!(t.rows[1], vec!["r1", "keep", "10"]);
        assert_eq!(t.rows[2], vec!["r2", "drop", "99"], "hidden row unchanged");
        assert_eq!(t.rows[3], vec!["r3", "keep", "5"]);
        assert_eq!(t.rows[4], vec!["r4", "keep", "50"]);
        assert_eq!(t.view_rows, vec![4, 1, 3], "view re-sorted after paste");
    }

    // Undo and redo restore exact values and re-evaluate view mapping.
    assert!(app.file_mut(fid).unwrap().undo_edit());
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().rows[3][2],
        "30"
    );
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().rows[4][2],
        "20"
    );
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().view_rows,
        vec![3, 4, 1]
    );
    assert!(app.file_mut(fid).unwrap().redo_edit());
    let saved_bytes = app.file(fid).unwrap().current_bytes();
    let reloaded = TableData::parse_bytes(&saved_bytes, b',').unwrap();
    assert_eq!(reloaded.rows[1], vec!["r1", "keep", "10"]);
    assert_eq!(reloaded.rows[2], vec!["r2", "drop", "99"]);
    assert_eq!(reloaded.rows[3], vec!["r3", "keep", "5"]);
    assert_eq!(reloaded.rows[4], vec!["r4", "keep", "50"]);

    // Copy visible selection (top 2 rows = r4, r1) in visible order — hidden r2 excluded.
    app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));
    let copy_eff = app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    match copy_eff.as_slice() {
        [(_, Effect::Copy(tsv))] => assert_eq!(tsv, "r4\nr1"),
        other => panic!("expected Copy, got {} effects", other.len()),
    }

    // Filtered replace_all must NOT touch hidden row `r2`.
    let replaced = app.file_mut(fid).unwrap().replace_all("99", "0");
    assert_eq!(replaced, 0);
    assert_eq!(
        app.file(fid).unwrap().table.as_ref().unwrap().rows[2][2],
        "99"
    );

    // Export subset via `E` leaves original document path, revision, and dirty state untouched.
    let orig_path = app.file(fid).unwrap().path.clone();
    let orig_dirty = app.file(fid).unwrap().is_dirty();
    app.key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::SHIFT));
    for ch in "subset.csv".chars() {
        app.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let exp_eff = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let exported = match exp_eff.as_slice() {
        [(_, Effect::ExportFile(wreq))] => {
            assert_eq!(wreq.path, "subset.csv");
            assert_eq!(wreq.expected_revision, None);
            wreq.bytes.clone()
        }
        other => panic!("expected ExportFile, got {} effects", other.len()),
    };
    assert_eq!(app.file(fid).unwrap().path, orig_path);
    assert_eq!(app.file(fid).unwrap().is_dirty(), orig_dirty);
    let exp_str = String::from_utf8(exported).unwrap();
    assert_eq!(exp_str, "id\nr4\nr1\n");

    // Explicit ApplySort reorders ONLY visible slots [1, 3, 4], keeping hidden r2 pinned at slot 2!
    app.file_mut(fid)
        .unwrap()
        .table_action(TableAction::ApplySort)
        .unwrap();
    {
        let t = app.file(fid).unwrap().table.as_ref().unwrap();
        assert_eq!(t.rows[1], vec!["r4", "keep", "50"]);
        assert_eq!(
            t.rows[2],
            vec!["r2", "drop", "99"],
            "hidden row slot pinned"
        );
        assert_eq!(t.rows[3], vec!["r1", "keep", "10"]);
        assert_eq!(t.rows[4], vec!["r3", "keep", "5"]);
        assert!(t.sort_spec.is_none());
    }

    // Clear filter and delete only visible selected record after re-filtering.
    app.file_mut(fid).unwrap().table_set_filter("id=r3".into());
    app.file_mut(fid)
        .unwrap()
        .table_action(TableAction::DeleteRow)
        .unwrap();
    app.file_mut(fid).unwrap().table_set_filter(String::new());
    let ids: Vec<&str> = app
        .file(fid)
        .unwrap()
        .table
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .skip(1)
        .map(|r| r[0].as_str())
        .collect();
    assert_eq!(ids, vec!["r4", "r2", "r1"]);

    // Stats: `1, 空, 3` -> valid 2, empty 1, sum 4, mean 2, min 1, max 3 (never coerces empty to 0).
    let stats_tbl = TableData::parse_bytes(b"v\n1\n\n3\n", b',').unwrap();
    let summary = stats_tbl.stats_summary();
    assert!(summary.contains("有效 2"), "{summary}");
    assert!(summary.contains("空 1"), "{summary}");
    assert!(summary.contains("合计 4"), "{summary}");
    assert!(summary.contains("均值 2"), "{summary}");
    assert!(summary.contains("最小 1"), "{summary}");
    assert!(summary.contains("最大 3"), "{summary}");

    // Duplicates and non-numeric values accounted separately without corrupting numeric mean.
    let dup_tbl = TableData::parse_bytes(b"v\n2\n2\nabc\n\n", b',').unwrap();
    let dup_summary = dup_tbl.stats_summary();
    assert!(dup_summary.contains("有效 2"), "{dup_summary}");
    assert!(dup_summary.contains("空 1"), "{dup_summary}");
    assert!(dup_summary.contains("非数值 1"), "{dup_summary}");
    assert!(dup_summary.contains("重复 1"), "{dup_summary}");
    assert!(dup_summary.contains("均值 2"), "{dup_summary}");
}

#[test]
fn f4d_table_charts_skip_nulls_and_render_svg_png() {
    use super::table::{ChartKind, TableData};

    let raw = "epoch,loss\n1,1.5\n2,\n3,0.9\n4,NaN\n5,0.4\n";
    let mut tbl = TableData::parse_bytes(raw.as_bytes(), b',').unwrap();
    tbl.cursor.1 = 1; // focus `loss` column so Histogram skips empty & NaN rows too.

    // Line chart skips empty row (epoch 2) and non-finite row (epoch 4) — never coerces to 0!
    let (line_json, plotted, skipped) = tbl.build_chart_spec(ChartKind::Line).unwrap();
    assert_eq!(plotted, 3);
    assert_eq!(skipped, 2);
    let parsed: serde_json::Value = serde_json::from_str(&line_json).unwrap();
    assert_eq!(parsed["mark"], "line");
    let vals = parsed["data"]["values"].as_array().unwrap();
    assert_eq!(vals.len(), 3);
    assert_eq!(vals[0]["epoch"], 1.0);
    assert_eq!(vals[0]["loss"], 1.5);
    assert_eq!(vals[1]["epoch"], 3.0);
    assert_eq!(vals[1]["loss"], 0.9);
    assert_eq!(vals[2]["epoch"], 5.0);
    assert_eq!(vals[2]["loss"], 0.4);

    // Bar, scatter, histogram all parse cleanly via `chart::parse` and export valid SVG + PNG.
    for kind in [
        ChartKind::Line,
        ChartKind::Bar,
        ChartKind::Scatter,
        ChartKind::Histogram,
    ] {
        let (spec, pts, sk) = tbl.build_chart_spec(kind).unwrap();
        assert_eq!(pts, 3, "{kind:?}");
        assert_eq!(sk, 2, "{kind:?}");
        let svg = super::vector_diagram::render_svg("vega-lite", &spec, false).unwrap();
        assert!(svg.contains("<svg") && svg.contains("</svg>"), "{kind:?}");
        let (png, _, _) = super::vector_diagram::render_png("vega-lite", &spec, false).unwrap();
        assert!(png.starts_with(b"\x89PNG"), "{kind:?}");
    }

    // Pressing `P` inside `App` opens the shared Diagrams pager popup without touching the CSV.
    let mut app = app();
    app.cfg.fullscreen = true;
    let eff = app.open_file("train.csv");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok(("train.csv".into(), "t1".into(), raw.as_bytes().to_vec())),
    );
    app.key(KeyEvent::new(KeyCode::Char('P'), KeyModifiers::SHIFT));
    assert!(matches!(
        app.popups.last(),
        Some(super::popup::Popup::Pager(p))
            if matches!(p.source, super::popup::PagerSource::Diagrams { .. })
    ));
    assert!(
        app.hint
            .as_deref()
            .is_some_and(|h| h.contains("已绘 3 点") && h.contains("跳过 2"))
    );
    assert!(!app.file(fid).unwrap().is_dirty());
}

#[test]
fn f4c_review_fixes_empty_filter_header_only_transitive_sort_and_col_recompute() {
    use super::table::{TableAction, TableData};

    // 1. P1: Filter with 0 matches must forbid edit/delete/dup/copy on hidden records.
    let mut empty_view = TableData::parse_bytes(b"id,v\nr1,secret\n", b',').unwrap();
    empty_view.set_filter("nomatch".into());
    assert_eq!(empty_view.visible_len(), 0);
    assert!(empty_view.apply_action(TableAction::DeleteRow).is_err());
    assert!(empty_view.apply_action(TableAction::DuplicateRow).is_err());
    assert!(
        empty_view
            .apply_action(TableAction::InsertRowBelow)
            .is_err()
    );
    assert!(empty_view.copy_selection_tsv().is_err());
    assert!(
        empty_view
            .key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .is_err()
    );
    assert!(empty_view.cell_edit.is_none());
    assert_eq!(empty_view.rows.len(), 2, "hidden row must survive");
    assert_eq!(empty_view.rows[1], vec!["r1", "secret"]);

    // 2. P1: Header-only CSV (`id,name`) must NOT underflow panic on arrow keys (`raw=0, start=1`).
    let mut hdr_only = TableData::parse_bytes(b"id,name\n", b',').unwrap();
    assert_eq!(hdr_only.cursor.0, 0);
    assert_eq!(hdr_only.data_start(), 1);
    assert_eq!(hdr_only.vis_pos_of_raw(0), None);
    let _ = hdr_only.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let _ = hdr_only.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    let _ = hdr_only.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert!(
        hdr_only
            .key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .is_err()
    );

    // 3. P2: Mixed numeric + text sorting (`2`, `10`, `1x`) must be strictly transitive.
    let mut mixed = TableData::parse_bytes(b"v\n1x\n10\n2\n1x\n2\n10\n", b',').unwrap();
    mixed.set_sort(Some((0, true)));
    let sorted: Vec<&str> = mixed
        .visible_raw_rows()
        .into_iter()
        .map(|r| mixed.value_at(r, 0))
        .collect();
    assert_eq!(sorted, vec!["2", "2", "10", "10", "1x", "1x"]);
    mixed.set_sort(Some((0, false)));
    let desc: Vec<&str> = mixed
        .visible_raw_rows()
        .into_iter()
        .map(|r| mixed.value_at(r, 0))
        .collect();
    assert_eq!(desc, vec!["1x", "1x", "10", "10", "2", "2"]);

    // 4. P2: With filter `A=x`, swapping cols A & B, inserting, and duplicating must recompute `view_rows`.
    let mut cols = TableData::parse_bytes(b"c1,c2\nx,y\ny,x\n", b',').unwrap();
    cols.set_filter("A=x".into());
    assert_eq!(cols.view_rows, vec![1]);
    cols.cursor.1 = 0;
    cols.apply_action(TableAction::MoveColRight).unwrap();
    assert_eq!(
        cols.view_rows,
        vec![2],
        "after swapping A<->B, row 2 now has A=x"
    );
    let exp = String::from_utf8(cols.export_subset_bytes(b',').unwrap()).unwrap();
    assert!(exp.contains("x,y"), "{exp}");
    assert!(!exp.contains("y,x"), "{exp}");
    // Insert blank column at col 1 (A stays col 0) -> filter A=x still matches row 2;
    // swap col 0 right into blank col 1 -> A becomes blank, filter A=x matches 0 rows!
    cols.cursor.1 = 0;
    cols.apply_action(TableAction::InsertColRight).unwrap();
    assert_eq!(cols.view_rows, vec![2]);
    cols.cursor.1 = 0;
    cols.apply_action(TableAction::MoveColRight).unwrap();
    assert!(cols.view_rows.is_empty(), "A is now empty after swap");
    // Move back, duplicate col 0 -> A stays x, B is duplicated x; filter B=x matches row 2.
    cols.cursor.1 = 1;
    cols.apply_action(TableAction::MoveColLeft).unwrap();
    assert_eq!(cols.view_rows, vec![2]);
    cols.set_filter("B=x".into());
    assert!(cols.view_rows.is_empty());
    cols.cursor.1 = 0;
    cols.apply_action(TableAction::DuplicateCol).unwrap();
    assert_eq!(cols.view_rows, vec![2], "duplicated col B now has x");
}

#[test]
fn f4e_json_mermaid_svg_image_diff_log_and_f4d_fixes() {
    use super::table::{ChartKind, TableData};

    let buf_text = |term: &Terminal<TestBackend>| {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    // F4d fix #1: Nominal X line chart keeps `001`, `1`, and `control` distinct.
    let mixed_x = "x,y\n001,10\n1,20\ncontrol,30\n";
    let mtbl = TableData::parse_bytes(mixed_x.as_bytes(), b',').unwrap();
    let (spec, pts, sk) = mtbl.build_chart_spec(ChartKind::Line).unwrap();
    assert_eq!((pts, sk), (3, 0));
    let parsed: serde_json::Value = serde_json::from_str(&spec).unwrap();
    assert_eq!(parsed["encoding"]["x"]["type"], "nominal");
    let xs: Vec<&str> = parsed["data"]["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["x"].as_str().unwrap())
        .collect();
    assert_eq!(xs, vec!["001", "1", "control"]);

    // F4d fix #2: 100k distinct bar categories parse in O(N) without quadratic hang.
    let t0 = std::time::Instant::now();
    let mut big_buf = String::with_capacity(2_200_000);
    big_buf.push_str("cat,val\n");
    for i in 0..100_000 {
        big_buf.push_str(&format!("k{i},{}\n", i % 17));
    }
    let big_tbl = TableData::parse_bytes(big_buf.as_bytes(), b',').unwrap();
    let (bar_spec, bpts, bsk) = big_tbl.build_chart_spec(ChartKind::Bar).unwrap();
    assert_eq!((bpts, bsk), (100_000, 0));
    assert!(super::chart::parse("vega-lite", &bar_spec).is_some());
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(10),
        "100k distinct categories took {:?}",
        t0.elapsed()
    );

    let mut term = Terminal::new(TestBackend::new(80, 14)).unwrap();
    let mut app = app();
    app.cfg.fullscreen = true;

    // 1. JSON tree + path outline jump + Source toggle.
    let eff = app.open_file("cfg.json");
    let (jid, jreq) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        jid,
        jreq.epoch,
        jreq.base_edit_gen,
        Ok((
            "cfg.json".into(),
            "j1".into(),
            br#"{"app":{"name":"praxis"},"items":[10,20]}"#.to_vec(),
        )),
    );
    assert_eq!(app.file(jid).unwrap().mode, super::files::ViewMode::Preview);
    assert!(
        app.file(jid)
            .unwrap()
            .outline
            .iter()
            .any(|h| h.anchor == "$.app.name")
    );
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let jscreen = buf_text(&term);
    assert!(jscreen.contains("name: \"praxis\""), "{jscreen}");
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert_eq!(app.file(jid).unwrap().mode, super::files::ViewMode::Source);

    // 2. Standalone Mermaid: edit source then return to Preview reflects unsaved buffer.
    let eff_m = app.open_file("flow.mmd");
    let (mid, mreq) = match eff_m.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        mid,
        mreq.epoch,
        mreq.base_edit_gen,
        Ok((
            "flow.mmd".into(),
            "m1".into(),
            b"graph LR\n  A-->B\n".to_vec(),
        )),
    );
    assert_eq!(app.file(mid).unwrap().mode, super::files::ViewMode::Preview);
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
    app.file_mut(mid).unwrap().paste_edit("\n  B-->C");
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.file(mid).unwrap().is_dirty());
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let mscreen = buf_text(&term);
    assert!(mscreen.contains('C'), "{mscreen}");

    // 3. Standalone SVG renders metadata fallback cleanly when image protocol is off.
    let eff_s = app.open_file("icon.svg");
    let (sid, sreq) = match eff_s.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        sid,
        sreq.epoch,
        sreq.base_edit_gen,
        Ok((
            "icon.svg".into(),
            "s1".into(),
            br#"<svg width="20" height="20"></svg>"#.to_vec(),
        )),
    );
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let sscreen = buf_text(&term);
    assert!(sscreen.contains("SVG 预览"), "{sscreen}");

    // 4. PNG image opens read-only through same entry, supports zoom, copy ref, and off fallback.
    let mut png_bytes = Vec::new();
    let img = image::RgbaImage::from_pixel(4, 3, image::Rgba([255, 0, 0, 255]));
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .unwrap();
    let eff_i = app.open_file("pic.png");
    let (iid, ireq) = match eff_i.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        iid,
        ireq.epoch,
        ireq.base_edit_gen,
        Ok(("pic.png".into(), "i1".into(), png_bytes)),
    );
    assert!(app.file_mut(iid).unwrap().enter_edit().is_err());
    app.key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE));
    assert!(app.file(iid).unwrap().image_zoom > 1.0);
    let copy_eff = app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert!(matches!(copy_eff.as_slice(), [(_, Effect::Copy(s))] if s == "@pic.png"));
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let iscreen = buf_text(&term);
    assert!(iscreen.contains("4×3 px"), "{iscreen}");
    assert!(iscreen.contains("降级为元数据视图"), "{iscreen}");

    // 5. Diff coloring & Log filtering never dirty or mutate file contents.
    let eff_d = app.open_file("change.diff");
    let (did, dreq) = match eff_d.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    let diff_raw = b"@@ -1 +1 @@\n-old\n+new\n";
    app.finish_file_read(
        did,
        dreq.epoch,
        dreq.base_edit_gen,
        Ok(("change.diff".into(), "d1".into(), diff_raw.to_vec())),
    );
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    assert!(!app.file(did).unwrap().is_dirty());
    assert_eq!(app.file(did).unwrap().current_bytes(), diff_raw);

    let eff_l = app.open_file("run.log");
    let (lid, lreq) = match eff_l.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    let log_raw = b"INFO start\nERROR boom\nINFO done\n";
    app.finish_file_read(
        lid,
        lreq.epoch,
        lreq.base_edit_gen,
        Ok(("run.log".into(), "l1".into(), log_raw.to_vec())),
    );
    app.key(KeyEvent::new(KeyCode::Char('F'), KeyModifiers::SHIFT));
    for ch in "error".chars() {
        app.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let lscreen = buf_text(&term);
    assert!(lscreen.contains("ERROR boom"), "{lscreen}");
    assert!(!lscreen.contains("INFO start"), "{lscreen}");
    assert!(!app.file(lid).unwrap().is_dirty());
    assert_eq!(app.file(lid).unwrap().current_bytes(), log_raw);
}

#[test]
fn f5a_handoff_citation_btw_draft_and_unsaved_oversized_guard() {
    let mut app = app();
    app.cfg.fullscreen = true;
    let t0 = app.id;
    app.find(t0).unwrap().session = Some("s1".into());
    app.find(t0).unwrap().editor.set("原有草稿");

    // 1. Filtered + sorted CSV with non-continuous original records `[4, 2]` (hiding row 3 `r2`).
    let raw = "id,grp,score\nr1,keep,10\nr2,drop,99\nr3,keep,30\n";
    let eff = app.open_file("data/metrics.csv");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok((
            "data/metrics.csv".into(),
            "rev1234567890".into(),
            raw.as_bytes().to_vec(),
        )),
    );
    app.file_mut(fid)
        .unwrap()
        .table_set_filter("grp=keep".into());
    app.file_mut(fid).unwrap().table.as_mut().unwrap().cursor.1 = 2;
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE)); // desc: r3(raw=3,row=4), r1(raw=1,row=2)
    app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
    app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));

    let (cite, ref_only) = app.file(fid).unwrap().handoff_citation().unwrap();
    assert!(!ref_only);
    assert!(cite.contains("data/metrics.csv"), "{cite}");
    assert!(cite.contains("rev rev12345"), "{cite}");
    assert!(cite.contains("原始记录 [4,2]"), "{cite}");
    assert!(cite.contains("A:id, B:grp, C:score"), "{cite}");
    assert!(cite.contains("r3\tkeep\t30\nr1\tkeep\t10"), "{cite}");
    assert!(!cite.contains("r2"), "hidden row must not leak:\n{cite}");

    // Hand off to current session input: keeps original draft, emits NO send effects.
    let e1 = app.key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::NONE));
    assert!(e1.is_empty());
    let e2 = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(e2.is_empty(), "handoff must never auto-submit");
    assert!(app.active_file.is_none());
    let draft = app.find(t0).unwrap().editor.text().to_owned();
    assert!(draft.starts_with("原有草稿\n\n"), "{draft}");
    assert!(draft.contains("原始记录 [4,2]"), "{draft}");

    // Hand off to BTW: preserves existing BTW draft, opens overlay, emits NO send effects.
    let mut btw_ed = super::editor::Editor::new();
    btw_ed.set("BTW草稿");
    app.find(t0).unwrap().btw.draft = Some(btw_ed.snapshot());
    app.active_file = Some(fid);
    app.key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let e_btw = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(e_btw.is_empty(), "BTW handoff must never auto-submit");
    match app.find(t0).unwrap().popups.last() {
        Some(super::popup::Popup::Btw(view)) => {
            let txt = view.editor.text();
            assert!(txt.starts_with("BTW草稿\n\n"), "{txt}");
            assert!(txt.contains("原始记录 [4,2]"), "{txt}");
        }
        _ => panic!("expected BTW popup"),
    }
    app.find(t0).unwrap().close_btw();

    // Hand off to new Agent (`new_py`): opens new tab, pre-fills Python task, leaves tab 0 untouched.
    app.active_file = Some(fid);
    app.key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::NONE));
    for _ in 0..4 {
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    }
    let e_new = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(e_new.is_empty(), "new Agent handoff must never auto-submit");
    assert_eq!(app.tabs().len(), 2);
    assert!(app.tabs()[1].editor.text().contains("Python 脚本"));
    assert!(app.tabs()[1].editor.text().contains("原始记录 [4,2]"));
    assert!(app.tabs()[0].editor.text().starts_with("原有草稿"));

    // 2. Oversized saved text emits location-only reference; dirty oversized text is rejected!
    let eff_big = app.open_file("notes.md");
    let (nid, nreq) = match eff_big.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    let big_line = format!("{}\n", "x".repeat(3000));
    app.finish_file_read(
        nid,
        nreq.epoch,
        nreq.base_edit_gen,
        Ok(("notes.md".into(), "nb1".into(), big_line.into_bytes())),
    );
    app.file_mut(nid).unwrap().toggle_mode(); // switch Markdown from Preview to Source for exact line citation
    let (big_cite, big_ref_only) = app.file(nid).unwrap().handoff_citation().unwrap();
    assert!(big_ref_only);
    assert!(
        big_cite.contains("notes.md") && big_cite.contains("L1"),
        "{big_cite}"
    );
    assert!(!big_cite.contains("xxx"), "oversized text must not inline");

    // Mutate buffer so it is dirty: oversized handoff MUST refuse to silently cite stale disk.
    app.file_mut(nid).unwrap().enter_edit().unwrap();
    app.file_mut(nid).unwrap().paste_edit("dirty");
    assert!(app.file(nid).unwrap().is_dirty());
    assert!(app.file(nid).unwrap().handoff_citation().is_err());
}

#[test]
fn f4e_review_fixes_svg_key_image_zoom_and_json_paths() {
    // 1. P2: Two different SVG files both with content_rev=1 must produce distinct cache keys.
    let k1 = super::files::svg_cache_key(r#"<svg><circle r="1"/></svg>"#, false);
    let k2 = super::files::svg_cache_key(r#"<svg><rect width="2" height="2"/></svg>"#, false);
    let k1_light = super::files::svg_cache_key(r#"<svg><circle r="1"/></svg>"#, true);
    assert_ne!(k1, k2);
    assert_ne!(k1, k1_light);

    // 2. P2: Zoom helper scales both width and height consistently for `-`, `0`, and `+`.
    let mut pics = super::pictures::Pictures::new();
    pics.viewport_rows = 24;
    let img_ref = crate::images::ImageRef {
        sha256: "z1".into(),
        mime: "image/png".into(),
        width: 4000,
        height: 2000,
        name: Some("z.png".into()),
    };
    let (w1, h1) = super::files::standalone_image_size(&pics, &img_ref, 60, 1.0);
    let (w_down, h_down) = super::files::standalone_image_size(&pics, &img_ref, 60, 0.5);
    let (w_up, h_up) = super::files::standalone_image_size(&pics, &img_ref, 60, 1.5);
    assert!(w_down < w1 && h_down < h1, "{w_down}x{h_down} vs {w1}x{h1}");
    assert!(h_up > h1 && w_up >= w1, "{w_up}x{h_up} vs {w1}x{h1}");

    // 3. P2: JSON outline sets source_line=0 (no bogus first-match/line-1 jump), jumps on tree by path,
    //    and explicitly displays truncation when exceeding 512 paths.
    let mut app = app();
    app.cfg.fullscreen = true;
    let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
    let eff = app.open_file("dup.json");
    let (jid, jreq) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    let mut a_obj = String::new();
    for i in 0..20 {
        a_obj.push_str(&format!("    \"p{i}\": {i},\n"));
    }
    let dup_json = format!(
        "{{\n  \"a\": {{\n{a_obj}    \"id\": 1\n  }},\n  \"b\": {{\n    \"id\": 2\n  }}\n}}\n"
    );
    app.finish_file_read(
        jid,
        jreq.epoch,
        jreq.base_edit_gen,
        Ok(("dup.json".into(), "d1".into(), dup_json.as_bytes().to_vec())),
    );
    let b_id = app
        .file(jid)
        .unwrap()
        .outline
        .iter()
        .find(|h| h.anchor == "$.b.id")
        .unwrap()
        .clone();
    assert_eq!(b_id.source_line, 0, "must not fabricate duplicate-key line");
    // Even from Source mode, picking `$.b.id` switches back to tree view on exact path.
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert_eq!(app.file(jid).unwrap().mode, super::files::ViewMode::Source);
    app.file_mut(jid)
        .unwrap()
        .jump_to_heading(b_id.source_line, Some(b_id.anchor.clone()));
    assert_eq!(app.file(jid).unwrap().mode, super::files::ViewMode::Preview);
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    assert!(app.file(jid).unwrap().scroll > 0);
    let buf = term.backend().buffer();
    let jumped: String = (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(jumped.contains("id: 2"), "{jumped}");

    // 512-path truncation notice shown explicitly.
    let mut many = serde_json::Map::new();
    for i in 0..600 {
        many.insert(format!("k{i}"), serde_json::Value::Number(i.into()));
    }
    let big_json = serde_json::to_vec(&serde_json::Value::Object(many)).unwrap();
    let eff2 = app.open_file("many.json");
    let (mid, mreq) = match eff2.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        mid,
        mreq.epoch,
        mreq.base_edit_gen,
        Ok(("many.json".into(), "m1".into(), big_json)),
    );
    app.file_mut(mid).unwrap().scroll = usize::MAX;
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let screen = {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(screen.contains("已截断（仅显示前 512 条路径"), "{screen}");
}

#[test]
fn f5a_review_fixes_log_filter_preview_guard_selection_snapshot_and_budget() {
    let mut app = app();
    app.cfg.fullscreen = true;
    let t0 = app.id;
    app.find(t0).unwrap().session = Some("s1".into());

    // 1. P1: Filtered log cites ONLY matched visible lines with true 1-based line numbers.
    let eff_l = app.open_file("run.log");
    let (lid, lreq) = match eff_l.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        lid,
        lreq.epoch,
        lreq.base_edit_gen,
        Ok((
            "run.log".into(),
            "l1".into(),
            b"INFO one\nERROR two\nINFO three\nERROR four\n".to_vec(),
        )),
    );
    app.file_mut(lid).unwrap().set_log_filter("ERROR".into());
    let (log_cite, _) = app.file(lid).unwrap().handoff_citation().unwrap();
    assert!(log_cite.contains("L2,4"), "{log_cite}");
    assert!(log_cite.contains("ERROR two"), "{log_cite}");
    assert!(log_cite.contains("ERROR four"), "{log_cite}");
    assert!(
        !log_cite.contains("INFO"),
        "hidden INFO leaked:\n{log_cite}"
    );

    // 1b. P1: Markdown Preview refuses to guess source lines.
    let eff_m = app.open_file("doc.md");
    let (mid, mreq) = match eff_m.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        mid,
        mreq.epoch,
        mreq.base_edit_gen,
        Ok(("doc.md".into(), "m1".into(), b"# Title\n\nbody\n".to_vec())),
    );
    assert_eq!(app.file(mid).unwrap().mode, super::files::ViewMode::Preview);
    assert!(app.file(mid).unwrap().handoff_citation().is_err());

    // 2. P2: Real TextArea selection kept after Esc cites ONLY the selected text (not 20 lines).
    let eff_s = app.open_file("src.txt");
    let (sid, sreq) = match eff_s.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        sid,
        sreq.epoch,
        sreq.base_edit_gen,
        Ok((
            "src.txt".into(),
            "s1".into(),
            b"l1\nhello world\nl3\n".to_vec(),
        )),
    );
    app.file_mut(sid).unwrap().enter_edit().unwrap();
    app.file_mut(sid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.file_mut(sid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
    app.file_mut(sid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
    app.file_mut(sid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
    app.file_mut(sid).unwrap().exit_edit();
    let (sel_cite, _) = app.file(sid).unwrap().handoff_citation().unwrap();
    assert!(sel_cite.contains("L2"), "{sel_cite}");
    assert!(sel_cite.contains("hel"), "{sel_cite}");
    assert!(
        !sel_cite.contains("l1") && !sel_cite.contains("l3"),
        "{sel_cite}"
    );

    // 3. P2: External refresh while FileHandoff popup is open invalidates snapshot and refuses stale handoff.
    let eff_c = app.open_file("snap.csv");
    let (cid, creq) = match eff_c.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        cid,
        creq.epoch,
        creq.base_edit_gen,
        Ok(("snap.csv".into(), "c1".into(), b"id,v\nold,1\n".to_vec())),
    );
    app.key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::NONE));
    app.finish_file_read(
        cid,
        creq.epoch,
        creq.base_edit_gen,
        Ok(("snap.csv".into(), "c2".into(), b"id,v\nnew,2\n".to_vec())),
    );
    let _ = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.find(t0).unwrap().editor.text().is_empty());
    assert!(
        app.hint
            .as_deref()
            .is_some_and(|h| h.contains("文档内容已更新"))
    );

    // 4. P2: 100k contiguous CSV rows compress inside 2 KiB; oversized non-continuous list refuses cleanly.
    let mut big_csv = String::from("id,v\n");
    for i in 0..100_000 {
        big_csv.push_str(&format!("r{i},{}\n", i % 2));
    }
    let eff_b = app.open_file("big_handoff.csv");
    let (bid, breq) = match eff_b.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        bid,
        breq.epoch,
        breq.base_edit_gen,
        Ok(("big_handoff.csv".into(), "b1".into(), big_csv.into_bytes())),
    );
    {
        let t = app.file_mut(bid).unwrap().table.as_mut().unwrap();
        t.anchor = Some((1, 0));
        t.cursor = (100_000, 0);
    }
    let (big_cite, ref_only) = app.file(bid).unwrap().handoff_citation().unwrap();
    assert!(ref_only);
    assert!(big_cite.len() <= super::files::MAX_INLINE_HANDOFF_BYTES);
    assert!(big_cite.contains("[2-100001]"), "{big_cite}");

    // Non-continuous every-other row across 2,000 rows exceeds 2 KiB location budget -> explicit Err.
    app.file_mut(bid).unwrap().table_set_filter("v=1".into());
    {
        let t = app.file_mut(bid).unwrap().table.as_mut().unwrap();
        t.anchor = Some((t.view_rows[0], 0));
        t.cursor = (*t.view_rows.last().unwrap(), 0);
    }
    assert!(app.file(bid).unwrap().handoff_citation().is_err());
}

#[test]
fn f5b_ui_open_file_event_notice_and_no_focus_steal() {
    let mut app = app();
    let t0 = app.id;
    let t1 = app.new_tab(None);
    app.switch(0);
    assert_eq!(app.id, t0);
    assert!(app.active_file.is_none());

    // Background tab receives `ui_open_file`: adds clickable notice without stealing foreground focus.
    app.find(t1).unwrap().apply(event(
        1,
        "t1",
        "ui_open_file",
        json!({"path": "docs/plan.md", "mode": "preview", "line": 12}),
    ));
    assert_eq!(app.id, t0);
    assert!(app.active_file.is_none());
    let notice = app
        .find(t1)
        .unwrap()
        .cells
        .iter()
        .find_map(|c| match c {
            Cell::Notice(s) => Some(s.as_str()),
            _ => None,
        })
        .unwrap();
    assert_eq!(notice, "可点击查看 docs/plan.md:12 [preview]");

    // Clicking the path resolves `docs/plan.md:12` cleanly.
    let cells: Vec<String> = notice.chars().map(|ch| ch.to_string()).collect();
    let hit = super::files::path_at_column(
        &cells,
        notice.chars().position(|c| c == 'd').unwrap(),
        &["docs/plan.md".into()],
    );
    assert_eq!(hit.as_deref(), Some("docs/plan.md:12"));

    // Host Request deserializes `ui.open_file` cleanly.
    #[cfg(feature = "local")]
    {
        let req: crate::host::Request = serde_json::from_value(json!({
            "op": "ui.open_file",
            "path": "data.csv",
            "mode": "table",
            "line": 3
        }))
        .unwrap();
        assert!(matches!(req, crate::host::Request::UiOpenFile { .. }));
    }
}

#[test]
fn f5_review_fixes_log_and_structured_open_file_click() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    // 1. Editing log, selecting INFO, Esc, filtering ERROR, then @ must cite ONLY ERROR (not stale TextArea selection).
    let mut app = app();
    app.cfg.fullscreen = true;
    let t0 = app.id;
    let eff_l = app.open_file("app.log");
    let (lid, lreq) = match eff_l.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        lid,
        lreq.epoch,
        lreq.base_edit_gen,
        Ok((
            "app.log".into(),
            "l1".into(),
            b"INFO hidden\nERROR shown\nINFO also_hidden\n".to_vec(),
        )),
    );
    app.file_mut(lid).unwrap().enter_edit().unwrap();
    app.file_mut(lid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
    app.file_mut(lid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
    app.file_mut(lid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
    app.file_mut(lid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT));
    app.file_mut(lid).unwrap().exit_edit();
    app.file_mut(lid).unwrap().set_log_filter("ERROR".into());
    let (log_cite, _) = app.file(lid).unwrap().handoff_citation().unwrap();
    assert!(log_cite.contains("L2"), "{log_cite}");
    assert!(log_cite.contains("ERROR shown"), "{log_cite}");
    assert!(
        !log_cite.contains("INFO") && !log_cite.contains("hidden"),
        "stale TextArea INFO selection leaked:\n{log_cite}"
    );

    // 2 & 3. Structured `ui_open_file` click with EMPTY `workspace_files` handles:
    //    - root-level Chinese+space Markdown with `mode="source"` and `line=2` (must NOT stay Preview!)
    //    - CSV with `mode="table"` and `line=3` (positions cursor on row index 2!)
    //    - background tab never steals focus.
    app.workspace_files.clear();
    app.switch(0);
    let t_bg = app.new_tab(None);
    app.switch(0);
    app.find(t_bg).unwrap().apply(event(
        1,
        "tb",
        "ui_open_file",
        json!({"path": "报告 汇总.md", "mode": "source", "line": 2}),
    ));
    assert_eq!(app.id, t0);
    assert!(app.active_file.is_none());

    app.find(t0).unwrap().apply(event(
        2,
        "t0",
        "ui_open_file",
        json!({"path": "报告 汇总.md", "mode": "source", "line": 2}),
    ));
    let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
    term.draw(|f| view::fullscreen(&mut app, f)).unwrap();
    let click_y = (0..app.layout.cells.len())
        .find(|&y| app.layout.cells[y].concat().contains("报告"))
        .expect("notice row rendered");
    let pos_x = app.layout.timeline.x + 4;
    let pos_y = app.layout.timeline.y + click_y as u16;
    let click_eff = app.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: pos_x,
        row: pos_y,
        modifiers: KeyModifiers::NONE,
    });
    let click_eff = if click_eff.is_empty() {
        app.mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: pos_x,
            row: pos_y,
            modifiers: KeyModifiers::NONE,
        })
    } else {
        click_eff
    };
    let (mid, mreq) = match click_eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!(
            "expected ReadFile from structured click, got {} effects",
            other.len()
        ),
    };
    assert_eq!(mreq.path, "报告 汇总.md");
    app.finish_file_read(
        mid,
        mreq.epoch,
        mreq.base_edit_gen,
        Ok(("报告 汇总.md".into(), "m1".into(), b"l1\nl2\nl3\n".to_vec())),
    );
    assert_eq!(
        app.file(mid).unwrap().mode,
        super::files::ViewMode::Source,
        "mode=source must override Markdown default Preview"
    );
    assert_eq!(app.file(mid).unwrap().highlight_line, Some(2));

    // Table mode with `line=3` positions cursor on row index 2 (`r2`).
    let tbl_eff = app.open_file_with_mode("data.csv", "table", Some(3));
    let (cid, creq) = match tbl_eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        cid,
        creq.epoch,
        creq.base_edit_gen,
        Ok((
            "data.csv".into(),
            "c1".into(),
            b"h1,h2\nr1,1\nr2,2\nr3,3\n".to_vec(),
        )),
    );
    assert_eq!(app.file(cid).unwrap().mode, super::files::ViewMode::Table);
    assert_eq!(app.file(cid).unwrap().table.as_ref().unwrap().cursor.0, 2);

    // 4. Reusing an already-open CSV after Source edits must re-parse `self.text` so Ctrl+S saves new text.
    assert_eq!(
        app.file_mut(cid).unwrap().toggle_mode(),
        Some(super::files::ViewMode::Source)
    );
    app.file_mut(cid).unwrap().enter_edit().unwrap();
    // Move to line 2 (`r1,1`), delete line content, replace with `r1,99`.
    app.file_mut(cid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.file_mut(cid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    app.file_mut(cid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    app.file_mut(cid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Char('9'), KeyModifiers::NONE));
    app.file_mut(cid)
        .unwrap()
        .edit_key(KeyEvent::new(KeyCode::Char('9'), KeyModifiers::NONE));
    app.file_mut(cid).unwrap().exit_edit();
    assert!(app.file(cid).unwrap().text.contains("r1,99"));
    app.switch(0);
    assert!(
        app.open_file_with_mode("data.csv", "table", None)
            .is_empty()
    );
    assert_eq!(app.file(cid).unwrap().mode, super::files::ViewMode::Table);
    assert_eq!(
        app.file(cid).unwrap().table.as_ref().unwrap().rows[1][1],
        "99",
        "re-entering Table via structured click must re-parse Source edits"
    );
    let saved = String::from_utf8(app.file(cid).unwrap().current_bytes()).unwrap();
    assert!(saved.contains("r1,99"), "current_bytes lost edit: {saved}");

    // 5a. Active cell edit on A2 -> chat -> click same CSV mode=table line=3 commits A2 first, never overwrites A3.
    let doc = app.file_mut(cid).unwrap();
    let tbl = doc.table.as_mut().unwrap();
    tbl.cursor = (1, 0);
    tbl.anchor = None;
    tbl.cell_edit = Some("A2-EDIT".into());
    app.switch(0);
    assert!(
        app.open_file_with_mode("data.csv", "table", Some(3))
            .is_empty()
    );
    let doc = app.file(cid).unwrap();
    let tbl = doc.table.as_ref().unwrap();
    assert!(tbl.cell_edit.is_none());
    assert_eq!(tbl.rows[1][0], "A2-EDIT");
    assert_eq!(tbl.rows[2][0], "r2");
    assert_eq!(tbl.cursor.0, 2);
    assert!(doc.is_dirty());

    // 5b. Active cell edit on A2 -> chat -> click same CSV mode=source commits A2 so text & dirty close-guard hold.
    let doc = app.file_mut(cid).unwrap();
    let tbl = doc.table.as_mut().unwrap();
    tbl.cursor = (1, 0);
    tbl.anchor = None;
    tbl.cell_edit = Some("A2-SRC".into());
    app.switch(0);
    assert!(
        app.open_file_with_mode("data.csv", "source", None)
            .is_empty()
    );
    let doc = app.file(cid).unwrap();
    assert_eq!(doc.mode, super::files::ViewMode::Source);
    assert!(doc.text.contains("A2-SRC"));
    assert!(doc.is_dirty());
}

#[test]
fn web_search_card_updates_in_place_and_sources_picker_copies_cites_and_opens_workbench() {
    let mut app = app();
    app.apply(event(
        1,
        "t1",
        "web_search_started",
        json!({
            "call_id": "ws-1",
            "query": "rust ratatui",
            "provider_executed": true
        }),
    ));
    assert_eq!(
        app.cells
            .iter()
            .filter(|c| matches!(c, Cell::WebSearch(_)))
            .count(),
        1
    );
    app.apply(event(
        2,
        "t1",
        "web_search_result",
        json!({
            "call_id": "ws-1",
            "backend": "hosted:web_search",
            "query": "rust ratatui",
            "provider_executed": true,
            "results": [{
                "backend": "hosted:web_search",
                "query": "rust ratatui",
                "title": "Ratatui Docs",
                "url": "https://ratatui.rs/docs",
                "snippet": "Terminal UIs"
            }],
            "citations": [{
                "url": "https://example.org/cite",
                "title": "Example Cite"
            }]
        }),
    ));
    assert_eq!(
        app.cells
            .iter()
            .filter(|c| matches!(c, Cell::WebSearch(_)))
            .count(),
        1
    );
    let rendered = app.cells[0]
        .lines(80, Some(24), Detail::Full, false)
        .iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Ratatui Docs"), "{rendered}");
    assert!(rendered.contains("https://ratatui.rs/docs"), "{rendered}");
    assert!(rendered.contains("Example Cite"), "{rendered}");

    // /sources opens picker; Ctrl+Y copies URL; Ctrl+E inserts citation; Enter opens read-only workbench.
    app.open_sources(None);
    let copy_eff = app.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert!(
        matches!(copy_eff.as_slice(), [(_, Effect::Copy(url))] if url == "https://ratatui.rs/docs")
    );
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
    assert!(
        app.editor
            .text()
            .contains("[Ratatui Docs](https://ratatui.rs/docs)")
    );
    app.open_sources(None);
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let active_file = app.active_file.expect("sources workbench tab opened");
    let doc = app.file(active_file).unwrap();
    assert_eq!(doc.path, "web-sources.md");
    assert!(doc.text.contains("https://ratatui.rs/docs"));
}

#[test]
fn handoff_command_parses_creates_preserves_draft_and_copies_from_pager() {
    use super::commands::{Command, HandoffCommand, parse};
    use super::popup::Popup;
    use crate::rpc::types::HandoffFormat;

    // 1. Slash command parsing for create & show + validation.
    let parsed = parse(
        "/handoff --file src/main.rs --file \"notes 1.md\" --output /tmp/h.md --through-seq 42 --before 10 --after 5 --format bundle check release",
    )
    .unwrap();
    match parsed {
        Command::Handoff(HandoffCommand::Create {
            through_seq,
            before,
            after,
            files,
            format,
            note,
            output,
        }) => {
            assert_eq!(through_seq, Some(42));
            assert_eq!(before, Some(10));
            assert_eq!(after, Some(5));
            assert_eq!(files, vec!["src/main.rs", "notes 1.md"]);
            assert_eq!(format, Some(HandoffFormat::Bundle));
            assert_eq!(note.as_deref(), Some("check release"));
            assert_eq!(output.as_deref(), Some("/tmp/h.md"));
        }
        _ => panic!("expected Command::Handoff(Create)"),
    }
    let show = parse("/handoff show h-abc --output h.md").unwrap();
    assert!(matches!(
        show,
        Command::Handoff(HandoffCommand::Show {
            ref handoff_id,
            ref output
        }) if handoff_id == "h-abc" && output.as_deref() == Some("h.md")
    ));
    assert!(parse("/handoff --format prompt --file a.rs").is_err());
    assert!(parse("/handoff --before 101").is_err());

    // 2. Running /handoff requires an active session and NEVER starts a turn.
    let mut app = app();
    app.session = None;
    app.editor.set("/handoff");
    let effects = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(effects.is_empty(), "expected no effects without session");
    assert!(
        app.hint
            .as_deref()
            .is_some_and(|h| h.contains("还没有会话")),
        "{:?}",
        app.hint
    );

    // Attach a session and run /handoff with flags.
    app.session = Some("sess-handoff-1".into());
    app.editor.set("/handoff --file Cargo.toml continue work");
    let effects = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        !effects
            .iter()
            .any(|(_, e)| matches!(e, Effect::Turn { .. })),
        "handoff must never auto-send a turn"
    );
    match effects.as_slice() {
        [
            (
                _,
                Effect::Handoff {
                    session: Some(sid),
                    command:
                        HandoffCommand::Create {
                            files,
                            note: Some(note),
                            ..
                        },
                },
            ),
        ] => {
            assert_eq!(sid, "sess-handoff-1");
            assert_eq!(files, &vec!["Cargo.toml".to_owned()]);
            assert_eq!(note, "continue work");
        }
        other => panic!("expected Effect::Handoff, got {} effects", other.len()),
    }

    // 3. FileHandoff picker option preserves existing chat editor draft untouched and delegates to daemon.
    app.editor.set("my unsent chat draft");
    let eff = app.open_file("notes.txt");
    let (fid, req) = match eff.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        fid,
        req.epoch,
        req.base_edit_gen,
        Ok(("notes.txt".into(), "r1".into(), b"line1\nline2\n".to_vec())),
    );
    app.key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::NONE));
    // Move selection to "session_handoff" via Down key.
    let target_idx = match app.popups.last() {
        Some(Popup::Picker(p)) => p
            .rows
            .iter()
            .position(|r| r.id == "session_handoff")
            .expect("session_handoff option in FileHandoff picker"),
        _ => panic!("expected FileHandoff picker; hint={:?}", app.hint),
    };
    for _ in 0..target_idx {
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    }
    let pick_eff = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        app.editor.text(),
        "my unsent chat draft",
        "existing chat draft must remain intact"
    );
    assert!(
        !pick_eff
            .iter()
            .any(|(_, e)| matches!(e, Effect::Turn { .. })),
        "file handoff must never auto-send"
    );
    match pick_eff.as_slice() {
        [
            (
                _,
                Effect::Handoff {
                    session: Some(sid),
                    command:
                        HandoffCommand::Create {
                            files,
                            format: Some(HandoffFormat::Bundle),
                            note: Some(_),
                            ..
                        },
                },
            ),
        ] => {
            assert_eq!(sid, "sess-handoff-1");
            assert_eq!(files, &vec!["notes.txt".to_owned()]);
        }
        other => panic!(
            "expected Effect::Handoff from FileHandoff, got {} effects",
            other.len()
        ),
    }

    // 4. Dirty file refuses FileHandoff session_handoff without discarding file or draft.
    let eff_dirty = app.open_file("dirty.txt");
    let (dfid, dreq) = match eff_dirty.as_slice() {
        [(id, Effect::ReadFile(req))] => (*id, req.clone()),
        other => panic!("expected ReadFile, got {} effects", other.len()),
    };
    app.finish_file_read(
        dfid,
        dreq.epoch,
        dreq.base_edit_gen,
        Ok(("dirty.txt".into(), "d1".into(), b"orig\n".to_vec())),
    );
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
    app.file_mut(dfid).unwrap().paste_edit("unsaved");
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.file(dfid).unwrap().is_dirty());
    app.key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::NONE));
    let dirty_idx = match app.popups.last() {
        Some(Popup::Picker(p)) => p
            .rows
            .iter()
            .position(|r| r.id == "session_handoff")
            .expect("session_handoff option"),
        _ => panic!("expected FileHandoff picker"),
    };
    for _ in 0..dirty_idx {
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    }
    let dirty_eff = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        dirty_eff.is_empty(),
        "dirty file must not emit Effect::Handoff"
    );
    assert!(
        app.hint
            .as_deref()
            .is_some_and(|h| h.contains("未保存修改")),
        "{:?}",
        app.hint
    );
    assert_eq!(app.active_file, Some(dfid));
    assert_eq!(app.editor.text(), "my unsent chat draft");
    app.active_file = None;

    // 5. Pressing `y` on the handoff Message Pager copies the prompt and keeps draft intact.
    let prompt_text = "# Praxis Session Handoff (h1)\n\n- Session: `sess-handoff-1`\n".to_owned();
    app.popups.push(Popup::Pager(super::popup::Pager::new(
        "交接 h1",
        super::popup::PagerSource::Message(prompt_text.clone()),
    )));
    let copy_eff = app.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(matches!(
        copy_eff.as_slice(),
        [(_, Effect::Copy(text))] if text == &prompt_text
    ));
    assert_eq!(app.editor.text(), "my unsent chat draft");
}

#[test]
fn acp_interleaved_progress_survives_either_finish_order() {
    for (first, remaining) in [("a", "b"), ("b", "a")] {
        let mut a = app();
        let tool = |id: &str| json!({"call_id":id,"execution_id":id,"command":id,"acp":true});
        a.apply(event(1, "t", "execution_started", tool("a")));
        a.apply(event(2, "t", "execution_started", tool("b")));
        for (seq, output) in [(3, "old"), (4, "new")] {
            a.apply(event(
                seq,
                "t",
                "execution_progress",
                json!({"execution_id":remaining,"output":output}),
            ));
        }
        a.apply(event(5, "t", "execution_finished", tool(first)));
        let live = a.running.last().unwrap();
        assert_eq!(live.execution_id, remaining);
        assert_eq!(live.output, "new");
        a.apply(event(6, "t", "execution_finished", tool(remaining)));
        assert!(a.running.is_empty());
        assert_eq!(
            a.cells
                .iter()
                .filter(|c| matches!(c, Cell::Exec(_)))
                .count(),
            2
        );
    }
}

#[test]
fn acp_replay_keeps_equal_segments_but_skips_duplicate_events_and_summary() {
    let mut a = app();
    a.backend = Some("acp".into());
    let segment = |seq| {
        event(
            seq,
            "t",
            "model_output",
            json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}]),
        )
    };
    a.apply_history_window(
        super::state::HistoryWindowMode::Replace,
        vec![
            segment(1),
            event(2, "t", "todo_updated", json!({"items":[]})),
            segment(3),
            event(4, "t", "turn_finished", json!({"acp":true,"text":"OKOK"})),
        ],
        false,
        false,
    );
    assert!(!a.apply(segment(3)));
    assert_eq!(assistant_cells(&a), ["OK", "OK"]);
}

#[test]
fn explicit_acp_command_is_not_completed_to_a_longer_host_collision() {
    let mut a = app();
    a.backend = Some("acp".into());
    a.update_acp_commands(&json!([{"name":"compact"}]));
    a.editor.set("/acp /com");
    assert!(matches!(a.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Turn { op: crate::TurnOp::Message(text), .. })] if text == "/com"));
}

#[test]
fn compact_and_acp_commands_keep_arguments_and_host_priority() {
    for backend in [None, Some("acp")] {
        let mut a = app();
        a.backend = backend.map(str::to_owned);
        if backend.is_some() {
            a.update_acp_commands(&json!([{"name":"compact","description":"Agent"}]));
        }
        a.editor.set("/compact Keep API\nCase");
        assert!(matches!(
            a.key(key(KeyCode::Enter)).as_slice(),
            [(_, Effect::Turn {
                op: crate::TurnOp::Compact { instructions: Some(text) }, images, ..
            })] if text == "Keep API\nCase" && images.is_empty()
        ));
    }
    for input in ["/acp /help Foo\nBar", "/Review Foo\nBar"] {
        let mut a = app();
        a.backend = Some("acp".into());
        a.model = None;
        a.update_acp_commands(&json!([{"name":"Review","description":"审查"}]));
        a.editor.set(input);
        assert!(matches!(
            a.key(key(KeyCode::Enter)).as_slice(),
            [(_, Effect::Turn { op: crate::TurnOp::Message(text), .. })]
                if text == input.trim_start_matches("/acp ")
        ));
    }
}

#[test]
fn acp_updates_replace_completions_and_model_choices() {
    let mut a = app();
    a.backend = Some("acp".into());
    a.update_acp_commands(&json!([{"name":"review","description":"审查","hint":"PR"}]));
    a.editor.set("/review");
    assert_eq!(a.menu_items().0[0].0, "/review");
    a.apply(event(
        1,
        "t",
        "acp_commands_updated",
        json!({"commands":[]}),
    ));
    assert!(!a.menu_items().0.iter().any(|(key, _)| key == "/review"));
    a.apply(event(
        2,
        "t",
        "acp_config_updated",
        json!({"options":[{"id":"engine","category":"model","current_value":"M",
            "options":[{"value":"M","name":"Model"}]}]}),
    ));
    assert_eq!(a.model.as_deref(), Some("M"));
    a.show_acp_models(false);
    assert!(matches!(a.popups.last(), Some(popup::Popup::Picker(p))
        if p.rows.len() == 1 && p.rows[0].id == "M"));
    a.update_acp_models(&json!([]));
    assert!(a.popups.is_empty());
    assert!(a.model.is_none());
    a.model = Some("external-only".into());
    a.new_tab(None);
    assert!(a.model.is_none());
}

#[test]
fn acp_agent_command_shortcut_tab_badge_and_permission_popup() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.ready(Ok(()));

    // 1. /agent emits Effect::AgentProfiles; /agent echo emits Effect::CreateAcpSession("echo").
    app.editor.set("/agent");
    let eff = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(eff.as_slice(), [(_, Effect::AgentProfiles)]));

    app.editor.set("/agent echo");
    let eff = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        eff.as_slice(),
        [(_, Effect::CreateAcpSession(p))] if p == "echo"
    ));

    // 2. Ctrl+X a emits Effect::AgentProfiles.
    let _ = app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
    let eff = app.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    assert!(matches!(eff.as_slice(), [(_, Effect::AgentProfiles)]));

    // 3. Picking a profile from PickerKind::AgentProfiles emits Effect::CreateAcpSession.
    let rows = vec![super::popup::agent_profile_row(
        &crate::rpc::types::AgentProfileInfo {
            id: "codex".into(),
            name: Some("Codex CLI".into()),
            command: "codex-acp".into(),
        },
    )];
    app.show_picker(PickerKind::AgentProfiles, "ACP Agent", rows, 0);
    let eff = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        eff.as_slice(),
        [(_, Effect::CreateAcpSession(p))] if p == "codex"
    ));

    // 4. Opening an ACP session uses normal TabEntry::Session alongside native tabs and renders nickname + [acp:codex].
    let _ = app.open_acp_tab("sess-acp-1".into(), Some("amber".into()), "codex".into());
    assert_eq!(app.tabs().len(), 2);
    assert!(
        app.entries()
            .contains(&super::app::TabEntry::Session(app.id))
    );
    let mut term = Terminal::new(TestBackend::new(100, 20)).unwrap();
    term.draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let buf = term.backend().buffer();
    let mut screen = String::new();
    for y in 0..20 {
        for x in 0..100 {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(
        screen.contains("amber [acp:codex]"),
        "expected tab bar to show nickname + ACP badge, got:\n{screen}"
    );
    assert!(
        screen.contains("acp:codex"),
        "expected status bar to show acp:codex, got:\n{screen}"
    );

    // 5. ACP permission decision opens Confirm popup with AcpPermission kind.
    app.sub_event(event(
        1,
        "t1",
        "decision_opened",
        json!({
            "decision_id": "d-acp-1",
            "kind": "acp_permission",
            "summary": "Write demo.txt",
            "paths": ["demo.txt"],
            "diff": "",
        }),
    ));
    match app.popups.last() {
        Some(popup::Popup::Confirm(confirm)) => {
            assert_eq!(
                confirm.question.kind,
                super::popup::ConfirmKind::AcpPermission
            );
            assert!(
                confirm.question.title().contains("ACP 权限确认"),
                "{}",
                confirm.question.title()
            );
        }
        _ => panic!("expected Popup::Confirm for acp_permission"),
    }
}

#[test]
fn open_tab_does_not_replace_submitting_blank_tab() {
    let mut app = app();
    app.session = None;
    app.busy = true;
    app.submitting = true;
    let _ = app.open_tab("s-restored".into(), (None, None), Vec::new());
    assert_eq!(app.tabs().len(), 2);
    assert!(app.tabs()[0].session.is_none());
    assert!(app.tabs()[0].busy);
    assert!(app.tabs()[0].submitting);
    assert_eq!(app.tabs()[1].session.as_deref(), Some("s-restored"));
}

#[test]
fn active_file_renders_confirm_popup_overlay() {
    let mut app = app();
    app.cfg.fullscreen = true;
    let _ = app.open_file("demo.md");
    assert!(app.active_file.is_some());
    app.apply(event(
        1,
        "t1",
        "decision_opened",
        json!({
            "decision_id": "d-file-1",
            "paths": ["demo.md"],
            "diff": "+hello",
        }),
    ));
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let buf = term.backend().buffer();
    let screen = (0..24)
        .map(|y| view::row_symbols(buf, y).concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        screen.contains("确认写入") && screen.contains("demo.md"),
        "expected Confirm overlay over active file, got:\n{screen}"
    );
}

#[test]
fn after_truncated_window_handles_decisions_failures_and_resets_on_send() {
    let mut app = app();
    app.apply_history_window(
        super::state::HistoryWindowMode::Replace,
        vec![event(
            1,
            "t0",
            "execution_started",
            json!({"call_id": "c1", "command": "sleep 99"}),
        )],
        false,
        true,
    );
    assert!(app.history_window.is_some_and(|w| w.after_truncated));
    assert!(!app.running.is_empty());

    app.apply(event(
        5,
        "t1",
        "decision_opened",
        json!({"decision_id": "d-win", "paths": ["a.rs"], "diff": "+x"}),
    ));
    assert!(matches!(
        app.popups.last(),
        Some(popup::Popup::Confirm(c)) if c.question.id == "d-win"
    ));

    app.apply(event(
        6,
        "t1",
        "decision_resolved",
        json!({"decision_id": "d-win", "accepted": true}),
    ));
    assert!(app.popups.is_empty());
    assert!(app.questions.is_empty());

    app.apply(event(7, "t1", "turn_failed", json!({"reason": "boom"})));
    assert!(app.running.is_empty());
    assert_eq!(app.hint.as_deref(), Some("回合失败 · boom"));

    // Simulate another truncated window with a ghost running bar, then send a new message.
    app.apply_history_window(
        super::state::HistoryWindowMode::Replace,
        vec![event(
            1,
            "t0",
            "execution_started",
            json!({"call_id": "c2", "command": "sleep 99"}),
        )],
        false,
        true,
    );
    assert!(!app.running.is_empty());
    app.editor.set("new msg");
    let effects = app.key(key(KeyCode::Enter));
    assert!(app.history_window.is_none());
    assert!(app.running.is_empty());
    assert!(effects.iter().any(|(_, e)| matches!(
        e,
        Effect::Attach { session, after: 0, snapshot_only: false } if session == "s1"
    )));
    assert!(
        effects
            .iter()
            .any(|(_, e)| matches!(e, Effect::Turn { .. }))
    );
}

#[test]
fn reask_reopens_pending_decision_after_answer_failure() {
    let mut app = app();
    app.apply(event(
        1,
        "t1",
        "decision_opened",
        json!({"decision_id": "d-retry", "paths": ["b.rs"], "diff": "+y"}),
    ));
    let _ = app.key(key(KeyCode::Char('y')));
    assert!(app.popups.is_empty());
    assert_eq!(app.questions.len(), 1);

    app.reask("d-retry", "network down");
    assert_eq!(app.popups.len(), 1);
    assert!(matches!(
        app.popups.last(),
        Some(popup::Popup::Confirm(c)) if c.question.id == "d-retry"
    ));
    assert_eq!(app.hint.as_deref(), Some("回答失败: network down"));

    // Does not duplicate when already open.
    app.reask("d-retry", "again");
    assert_eq!(app.popups.len(), 1);

    // Does not reopen after resolution.
    app.apply(event(
        2,
        "t1",
        "decision_resolved",
        json!({"decision_id": "d-retry", "accepted": true}),
    ));
    assert!(app.popups.is_empty());
    app.reask("d-retry", "late");
    assert!(app.popups.is_empty());
}

#[test]
fn late_decision_reconciles_without_resending_and_blocks_duplicate_submit() {
    let mut app = app();
    app.apply(event(
        1,
        "t1",
        "decision_opened",
        json!({"decision_id": "d-late", "paths": ["a.rs"], "diff": "+x"}),
    ));
    let effects = app.key(key(KeyCode::Char('y')));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Answer { decision, .. })] if decision == "d-late"
    ));

    // A second popup for the same decision cannot submit again while awaiting the host.
    app.ask(popup::Question::opened(&json!({
        "decision_id": "d-late", "paths": ["a.rs"], "diff": "+x",
    })));
    assert!(app.key(key(KeyCode::Char('y'))).is_empty());
    assert!(app.popups.is_empty());
    assert_eq!(app.hint.as_deref(), Some("已提交，等待主机确认"));

    app.reconciled("s1", &json!({"decision_id": "d-late", "accepted": true}));
    assert!(app.questions.is_empty());
    assert!(app.popups.is_empty());
    assert_eq!(app.hint.as_deref(), Some("主机记录为已接受"));
}

#[test]
fn failed_answer_can_be_retried_after_reask() {
    let mut app = app();
    app.apply(event(
        1,
        "t1",
        "decision_opened",
        json!({"decision_id": "d-retry", "paths": ["b.rs"], "diff": "+y"}),
    ));
    let effects = app.key(key(KeyCode::Char('y')));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Answer { decision, .. })] if decision == "d-retry"
    ));
    assert!(app.key(key(KeyCode::Char('y'))).is_empty());

    app.reask("d-retry", "network down");
    let effects = app.key(key(KeyCode::Char('y')));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Answer { decision, .. })] if decision == "d-retry"
    ));
}

#[test]
fn review_command_targets_the_latest_committed_turn() {
    let mut app = app();
    app.apply(event(1, "t-1", "turn_started", json!({"kind": "message"})));
    app.apply(event(2, "t-1", "turn_finished", json!({"text": "done"})));
    app.apply(event(3, "t-2", "turn_started", json!({"kind": "message"})));
    let tab_id = app.tabs()[app.active()].id;
    {
        let tab = app.find(tab_id).unwrap();
        assert_eq!(tab.latest_turn_id().as_deref(), Some("t-1"));
        tab.busy = true;
        tab.turn_id = Some("t-2".into());
        tab.editor.set("/turn-review 核对边界");
        assert!(tab.key(key(KeyCode::Enter), &mut Link::Ready).is_empty());
        assert_eq!(tab.hint.as_deref(), Some("等待当前回合结束"));
    }
    let tab = app.find(tab_id).unwrap();
    tab.busy = false;
    tab.turn_id = None;
    tab.editor.set("/turn-review 核对边界");
    let effects = tab.key(key(KeyCode::Enter), &mut Link::Ready);
    let [
        Effect::Review {
            session,
            turn,
            note,
        },
    ] = effects.as_slice()
    else {
        panic!("expected Effect::Review, got {} effects", effects.len());
    };
    assert_eq!(session, "s1");
    assert_eq!(turn, "t-1");
    assert_eq!(note, "核对边界");
    assert_eq!(tab.hint.as_deref(), Some("正在提交回合审阅…"));
}

#[test]
fn picker_paste_supports_filterable_pickers_and_skips_schedules() {
    let mut app = app();
    app.show_picker(PickerKind::Models, "模型", Vec::new(), 0);
    app.paste("sonnet\n");
    assert!(matches!(
        app.popups.last(),
        Some(popup::Popup::Picker(p)) if p.filter == "sonnet"
    ));

    app.popups.pop();
    app.show_picker(PickerKind::Schedules, "定时", Vec::new(), 0);
    app.paste("daily");
    assert!(matches!(
        app.popups.last(),
        Some(popup::Popup::Picker(p)) if p.filter.is_empty()
    ));
}

#[test]
fn plan_command_supports_prompt_and_bare_toggle() {
    let mut a = app();
    a.editor.set("/plan");
    let eff = a.key(key(KeyCode::Enter));
    assert!(matches!(
        eff.as_slice(),
        [(
            _,
            Effect::Control {
                op: crate::ControlOp::SetMode(praxis_protocol::values::Mode::Plan),
                ..
            }
        )]
    ));

    let mut a = app();
    a.editor.set("/plan refactor router");
    let eff = a.key(key(KeyCode::Enter));
    assert!(matches!(
        eff.as_slice(),
        [(
            _,
            Effect::Turn {
                op: crate::TurnOp::Message(text),
                ensure_mode: Some(praxis_protocol::values::Mode::Plan),
                ..
            }
        )] if text == "refactor router"
    ));

    let mut a = app();
    a.editor.set("/plan 重构认证");
    let eff = a.key(key(KeyCode::Enter));
    assert!(matches!(
        eff.as_slice(),
        [(
            _,
            Effect::Turn {
                op: crate::TurnOp::Message(text),
                ensure_mode: Some(praxis_protocol::values::Mode::Plan),
                ..
            }
        )] if text == "重构认证"
    ));

    let mut a = app();
    a.editor.set("/plan重构认证");
    assert!(super::commands::matches("/plan重构认证").is_empty());
    let eff = a.key(key(KeyCode::Enter));
    assert!(matches!(
        eff.as_slice(),
        [(
            _,
            Effect::Turn {
                op: crate::TurnOp::Message(text),
                ensure_mode: Some(praxis_protocol::values::Mode::Plan),
                ..
            }
        )] if text == "重构认证"
    ));

    let mut a = app();
    a.mode = praxis_protocol::values::Mode::Plan;
    a.editor.set("/plan more details");
    let eff = a.key(key(KeyCode::Enter));
    assert!(matches!(
        eff.as_slice(),
        [(
            _,
            Effect::Turn {
                op: crate::TurnOp::Message(text),
                ensure_mode: None,
                ..
            }
        )] if text == "more details"
    ));
}

#[test]
fn tab_completion_closes_menu_and_bare_model_enter_opens_picker() {
    let mut a = app();
    a.editor.set("/st");
    a.key(key(KeyCode::Tab));
    assert_eq!(a.editor.text(), "/status");
    assert!(a.menu_items().0.is_empty());
    let eff = a.key(key(KeyCode::Enter));
    assert!(matches!(
        eff.as_slice(),
        [(_, Effect::Query(super::commands::Query::Status))]
    ));

    let mut a = app();
    a.editor.set("/images");
    a.key(key(KeyCode::Tab));
    assert_eq!(a.editor.text(), "/images");
    assert!(a.menu_items().0.is_empty());

    // Tab completing a required-arg command hides the help menu and submits on one Enter.
    let mut a = app();
    a.editor.set("/op");
    a.key(key(KeyCode::Tab));
    assert_eq!(a.editor.text(), "/open ");
    assert!(a.menu_items().0.is_empty());
    for ch in "demo.md".chars() {
        a.key(key(KeyCode::Char(ch)));
    }
    let eff = a.key(key(KeyCode::Enter));
    assert!(a.active_file.is_some());
    assert!(matches!(
        eff.as_slice(),
        [(_, Effect::ReadFile(req))] if req.path == "demo.md"
    ));

    // Exact trailing @file mention submits directly on Enter without requiring Esc.
    let mut a = app();
    a.set_workspace_files(vec!["src/main.rs".into()]);
    a.editor.set("check @src/main.rs");
    let eff = a.key(key(KeyCode::Enter));
    assert!(matches!(
        eff.as_slice(),
        [(_, Effect::Turn { op: crate::TurnOp::Message(text), .. })] if text == "check @src/main.rs"
    ));

    let mut a = app();
    a.model_preview = Some(vec![popup::model_row("p/first", "p/first", true, false)]);
    a.editor.set("/model");
    let eff = a.key(key(KeyCode::Enter));
    assert!(
        matches!(eff.as_slice(), [(_, Effect::Models { .. })]),
        "bare /model Enter should open picker, not pick inline model"
    );
}

#[test]
fn reasoning_expands_and_collapses_in_folded_and_summary_modes() {
    let mut app = app();
    app.cfg.fullscreen = true;
    app.detail = Detail::Folded;
    app.cells.push(Cell::Reasoning(
        "first line\nsecond line\nthird line".into(),
    ));

    let (text, _) = timeline_text(&mut app, 80, 20);
    let joined = dense(&text);
    assert!(joined.contains("▸思考"), "{joined}");
    assert!(!joined.contains("secondline"), "{joined}");

    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('v')));
    assert_eq!(app.body, Some(0));
    app.key(key(KeyCode::Enter));
    let (text, _) = timeline_text(&mut app, 80, 20);
    let joined = dense(&text);
    assert!(joined.contains("▾思考"), "{joined}");
    assert!(joined.contains("secondline"), "{joined}");

    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Esc));
    let (text, _) = timeline_text(&mut app, 80, 20);
    let joined = dense(&text);
    assert!(joined.contains("▸思考"), "{joined}");
    assert!(!joined.contains("secondline"), "{joined}");

    let mut summary = app_summary_reasoning();
    let (text, _) = timeline_text(&mut summary, 80, 20);
    let joined = dense(&text);
    assert!(joined.contains("▸思考"), "{joined}");
    assert!(!joined.contains("detailline"), "{joined}");

    summary.key(ctrl('x'));
    summary.key(key(KeyCode::Char('v')));
    assert_eq!(summary.body, Some(0));
    summary.key(key(KeyCode::Enter));
    let (text, _) = timeline_text(&mut summary, 80, 20);
    let joined = dense(&text);
    assert!(joined.contains("▾思考"), "{joined}");
    assert!(joined.contains("detailline"), "{joined}");
}

fn app_summary_reasoning() -> App {
    let mut a = app();
    a.cfg.fullscreen = true;
    a.detail = Detail::Summary;
    a.cells
        .push(Cell::Reasoning("deep thought\ndetail line".into()));
    a
}

#[test]
fn body_selection_auto_closes_on_typing_or_drag_copy_so_enter_submits() {
    let mut a = four_level_app();
    let _ = timeline_text(&mut a, 80, 30);

    a.key(ctrl('x'));
    a.key(key(KeyCode::Char('v')));
    assert!(a.body.is_some());
    a.key(key(KeyCode::Enter));
    assert!(a.body.is_some());

    // Typing any character leaves body selection so the next Enter submits instead of toggling.
    a.key(key(KeyCode::Char('h')));
    a.key(key(KeyCode::Char('i')));
    assert_eq!(a.body, None);
    let effects = a.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Turn { op: crate::TurnOp::Message(text), .. })] if text == "hi"
    ));
}

#[test]
fn compact_turn_shows_compacting_status_label() {
    let mut app = app();
    app.busy = true;
    app.turn_id = Some("compact-1".into());
    let rows = drawn(&mut app, 100, 30);
    let screen = rows
        .iter()
        .map(|r| r.concat().replace(' ', ""))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("整理上下文中·可输入排队"), "{screen}");
}

#[test]
fn goal_blocked_event_sets_and_clears_tab_blocked_state() {
    let mut app = app();
    app.apply(event(
        1,
        "t1",
        "goal_blocked",
        json!({"reason": "等待 API Key", "category": "auth"}),
    ));
    let info = app.blocked.as_ref().expect("blocked state should be set");
    assert_eq!(info.reason, "等待 API Key");
    assert_eq!(info.category.as_deref(), Some("auth"));

    // User message without `from` clears blocked state.
    app.apply(event(
        2,
        "t2",
        "user_message",
        json!({"content": "已配置好"}),
    ));
    assert!(app.blocked.is_none());

    // `goal_done` also clears blocked state.
    app.apply(event(
        3,
        "t3",
        "goal_blocked",
        json!({"reason": "需要确认"}),
    ));
    assert!(app.blocked.is_some());
    app.apply(event(4, "t3", "goal_done", json!({})));
    assert!(app.blocked.is_none());
}

#[test]
fn archive_commands_and_sessions_picker_toggle() {
    let mut app = app();
    app.editor.set("/archive");
    assert!(matches!(
        app.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Archive { session, archived: true })] if session == "s1"
    ));

    app.editor.set("/archive s2");
    assert!(matches!(
        app.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Archive { session, archived: true })] if session == "s2"
    ));

    app.editor.set("/unarchive");
    assert!(matches!(
        app.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Archive { session, archived: false })] if session == "s1"
    ));

    app.editor.set("/unarchive s2");
    assert!(matches!(
        app.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Archive { session, archived: false })] if session == "s2"
    ));

    app.editor.set("/sessions archived");
    assert!(matches!(
        app.key(key(KeyCode::Enter)).as_slice(),
        [(_, Effect::Sessions)]
    ));
    assert!(app.sessions_include_archived);

    let row = popup::session_row(&popup::SessionInfo {
        unread_count: 0,
        id: "s-arch".into(),
        title: "archived work".into(),
        name: None,
        workspace: "/tmp/work".into(),
        busy: false,
        waiting: false,
        failed: false,
        pending: 0,
        children: 0,
        backend: None,
        backend_profile: None,
        archived: true,
    });
    assert!(row.search.contains("archived"));
    assert!(row.line.to_string().contains("[archived]"));

    app.show_picker(PickerKind::Sessions, "会话（含归档）", vec![row], 0);
    let effects = app.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert!(matches!(effects.as_slice(), [(_, Effect::Sessions)]));
    assert!(!app.sessions_include_archived);
}

#[test]
fn terminal_tab_lifecycle_and_vt100_render() {
    use base64::Engine as _;

    let mut app = app();
    app.cfg.fullscreen = true;
    assert!(matches!(
        super::commands::parse("/term").unwrap(),
        super::commands::Command::Terminal
    ));

    // 1. Open standalone terminal via `/terminal`.
    app.editor.set("/terminal");
    let eff1 = app.key(key(KeyCode::Enter));
    let tid1 = match eff1.as_slice() {
        [(id, Effect::OpenTerminal { tab_id, .. })] => {
            assert_eq!(id, tab_id);
            *tab_id
        }
        other => panic!("expected OpenTerminal, got {} effects", other.len()),
    };
    assert_eq!(app.active_terminal, Some(tid1));
    assert!(
        app.entries()
            .contains(&super::app::TabEntry::Terminal(tid1))
    );

    // 2. Open a second terminal via `Ctrl+X t`.
    assert!(
        app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL))
            .is_empty()
    );
    let eff2 = app.key(key(KeyCode::Char('t')));
    let tid2 = match eff2.as_slice() {
        [(id, Effect::OpenTerminal { tab_id, .. })] => {
            assert_eq!(id, tab_id);
            *tab_id
        }
        other => panic!("expected OpenTerminal, got {} effects", other.len()),
    };
    assert_ne!(tid1, tid2);
    assert_eq!(app.active_terminal, Some(tid2));
    assert!(
        app.entries()
            .contains(&super::app::TabEntry::Terminal(tid2))
    );

    // 3. Simulate TerminalOpened + ANSI colored TerminalOutput and verify vt100 parse & render.
    let resize_eff = app.terminal_opened(
        tid2,
        crate::rpc::types::TerminalInfo {
            terminal_id: "pty-2".into(),
            session_id: None,
            workspace: "/tmp/work".into(),
            title: "zsh · work".into(),
            shell: "zsh".into(),
            cols: 80,
            rows: 24,
            alive: true,
            exit_code: None,
        },
    );
    assert!(resize_eff.is_empty());
    let payload = b"\x1b[32mhello\x1b[0m \x1b[1mworld\x1b[0m\r\n";
    app.terminal_output(
        tid2,
        crate::rpc::types::TerminalOutputNotification {
            terminal_id: "pty-2".into(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(payload),
            replay: true,
            exited: false,
            exit_code: None,
        },
    );
    let term_state = app.terminal(tid2).unwrap();
    assert!(
        term_state
            .parser
            .screen()
            .contents()
            .contains("hello world")
    );
    assert_eq!(
        term_state.parser.screen().cell(0, 0).unwrap().fgcolor(),
        vt100::Color::Idx(2)
    );

    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| view::fullscreen(&mut app, frame))
        .unwrap();
    let buf = terminal.backend().buffer();
    let rendered: String = (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("hello world"), "{rendered}");
    assert!(rendered.contains(">_ zsh · work"), "{rendered}");

    // 4. Key pass-through, Ctrl+X x literal ^X, Ctrl+X h switch back, and Ctrl+X w close.
    assert!(matches!(
        app.key(key(KeyCode::Char('l'))).as_slice(),
        [(_, Effect::TerminalWrite { terminal_id, data })] if terminal_id == "pty-2" && data == b"l"
    ));
    assert!(matches!(
        app.key(key(KeyCode::Up)).as_slice(),
        [(_, Effect::TerminalWrite { terminal_id, data })] if terminal_id == "pty-2" && data == b"\x1b[A"
    ));
    assert!(
        app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL))
            .is_empty()
    );
    assert!(matches!(
        app.key(key(KeyCode::Char('x'))).as_slice(),
        [(_, Effect::TerminalWrite { terminal_id, data })] if terminal_id == "pty-2" && data.as_slice() == [0x18]
    ));

    // Ctrl+X h steps back to tid1, then Ctrl+X h steps back to Session(0).
    assert!(
        app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL))
            .is_empty()
    );
    assert!(app.key(key(KeyCode::Char('h'))).is_empty());
    assert_eq!(app.active_terminal, Some(tid1));
    assert!(
        app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL))
            .is_empty()
    );
    assert!(app.key(key(KeyCode::Char('h'))).is_empty());
    assert_eq!(app.active_terminal, None);

    // Switch back to tid2 via Ctrl+X 3 and close via Ctrl+X w.
    assert!(
        app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL))
            .is_empty()
    );
    assert!(app.key(key(KeyCode::Char('3'))).is_empty());
    assert_eq!(app.active_terminal, Some(tid2));
    assert!(
        app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL))
            .is_empty()
    );
    let close_eff = app.key(key(KeyCode::Char('w')));
    assert!(matches!(
        close_eff.as_slice(),
        [(_, Effect::TerminalClose { terminal_id })] if terminal_id == "pty-2"
    ));
    assert!(
        !app.entries()
            .contains(&super::app::TabEntry::Terminal(tid2))
    );

    // 5. Closing the last active terminal switches back to Session(0) and clears Unseen::Done.
    assert_eq!(app.active_terminal, Some(tid1));
    let session_id = app.tabs()[0].id;
    app.find(session_id).unwrap().unseen = Some(super::state::Unseen::Done);
    assert!(app.close_terminal(tid1).is_empty());
    assert_eq!(app.active_terminal, None);
    assert!(app.tabs()[0].unseen.is_none());

    // 6. Narrow TerminalTab::render replaces a trailing wide CJK character with a space.
    let mut narrow_term =
        super::terminal_tab::TerminalTab::new(99, std::path::PathBuf::from("/tmp/work"), 2, 10);
    narrow_term.terminal_id = Some("pty-narrow".into());
    narrow_term.feed("ab\x1b[31m中文\x1b[0m".as_bytes());
    let mut narrow_buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 3, 2));
    narrow_term.render(ratatui::layout::Rect::new(0, 0, 3, 2), &mut narrow_buf);
    assert_eq!(narrow_buf[(0, 0)].symbol(), "a");
    assert_eq!(narrow_buf[(1, 0)].symbol(), "b");
    assert_eq!(narrow_buf[(2, 0)].symbol(), " ");
    assert_eq!(narrow_buf[(2, 0)].fg, ratatui::style::Color::Indexed(1));
}

#[test]
fn runs_during_turn_allows_safe_readonly_fork_and_queued_controls() {
    use super::commands::parse;
    for cmd in [
        "/models",
        "/models refresh",
        "/model",
        "/login",
        "/login openai",
        "/trust",
        "/trust on",
        "/trust off",
        "/skills",
        "/sessions",
        "/status",
        "/help",
        "/fork",
        "/fork explore alternative",
        "/plan",
        "/plan draft refactor",
        "/todo",
        "/goal ship it",
        "/goal clear",
        "/pin 3",
        "/unpin 3",
        "/auto",
        "/auto off",
        "/permissions auto",
    ] {
        assert!(
            parse(cmd).unwrap().runs_during_turn(),
            "{cmd} should be allowed while a turn is running"
        );
    }
    for cmd in [
        "/compact",
        "/refine",
        "/distill workflow",
        "!sh ls",
        "/revert",
        "/model fast",
        "/effort high",
        "/reload",
        "/fold",
        "/unfold",
    ] {
        assert!(
            !parse(cmd).unwrap().runs_during_turn(),
            "{cmd} should stay blocked while a turn is running"
        );
    }

    let mut a = app();
    a.session = Some("s1".into());
    a.busy = true;
    a.mode = praxis_protocol::values::Mode::Build;
    a.editor.set("/fork branch");
    let eff = a.key(key(KeyCode::Enter));
    assert!(matches!(
        eff.as_slice(),
        [(_, Effect::Fork { session, prompt: Some(p), .. })] if session == "s1" && p == "branch"
    ));

    a.editor.set("/plan next step");
    let eff = a.key(key(KeyCode::Enter));
    assert!(matches!(
        eff.as_slice(),
        [
            (_, Effect::Control { op: crate::ControlOp::SetMode(praxis_protocol::values::Mode::Plan), .. }),
            (_, Effect::Send(super::state::InboxAction::Queue { text, .. }, _)),
        ] if text == "next step"
    ));
}

#[test]
fn ctrl_x_s_opens_schedule_list_when_empty_and_preset_menu_with_draft() {
    let mut app = app();

    // Empty editor -> Ctrl+X s emits Effect::Schedules.
    app.key(ctrl('x'));
    let effects = app.key(key(KeyCode::Char('s')));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::Schedules(session))] if session == "s1"
    ));

    // Draft present -> Ctrl+X s opens ScheduleSend picker with presets.
    app.editor.set("check CI status");
    app.key(ctrl('x'));
    assert!(app.key(key(KeyCode::Char('s'))).is_empty());
    let Some(popup::Popup::Picker(p)) = app.popups.last() else {
        panic!("expected ScheduleSend picker");
    };
    assert!(p.kind == PickerKind::ScheduleSend);
    assert_eq!(p.rows.len(), 7);

    // Pick second preset (at 30m) -> emits Effect::ScheduleAdd, clears draft, sets hint.
    assert!(app.key(key(KeyCode::Down)).is_empty());
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(
            _,
            Effect::ScheduleAdd {
                session,
                kind: crate::schedule::ScheduleKind::At,
                spec,
                prompt,
                restore_prompt,
            }
        )] if session == "s1"
            && spec == "30m"
            && prompt == "check CI status"
            && restore_prompt.as_deref() == Some("check CI status")
    ));
    assert!(app.editor.text().is_empty());
    assert!(app.hint.as_deref().is_some_and(|h| h.contains("30 分钟")));

    // RPC failure restores original prompt into empty editor; success remembers in history.
    let id = app.tabs()[app.active()].id;
    app.find(id)
        .unwrap()
        .schedule_added(Err("daemon error".into()), Some("check CI status".into()));
    assert_eq!(app.editor.text(), "check CI status");
    assert_eq!(app.hint.as_deref(), Some("daemon error"));
    app.editor.clear();
    app.find(id).unwrap().schedule_added(
        Ok("已添加定时任务 abc".into()),
        Some("check CI status".into()),
    );
    assert!(app.key(key(KeyCode::Up)).is_empty());
    assert_eq!(app.editor.text(), "check CI status");
    app.editor.clear();

    // Pick custom preset -> prefills `/schedule <spec> <draft>` and places cursor on `<spec>`.
    app.editor.set("run nightly tests");
    app.key(ctrl('x'));
    assert!(app.key(key(KeyCode::Char('s'))).is_empty());
    for _ in 0..6 {
        assert!(app.key(key(KeyCode::Down)).is_empty());
    }
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert_eq!(app.editor.text(), "/schedule <spec> run nightly tests");
    assert_eq!(app.editor.cursor(), (0, "/schedule ".chars().count()));

    // Inside a popup, Ctrl+X s does not intercept popup keys.
    app.show_picker(PickerKind::Models, "模型", Vec::new(), 0);
    app.key(ctrl('x'));
    assert!(app.key(key(KeyCode::Char('s'))).is_empty());
    assert!(matches!(
        app.popups.last(),
        Some(popup::Popup::Picker(p)) if p.kind == PickerKind::Models
    ));
    app.popups.pop();

    // needs_daemon includes Schedules and ScheduleAdd.
    assert!(super::commands::parse("/schedule").unwrap().needs_daemon());
    assert!(
        super::commands::parse("/schedule 10m ping")
            .unwrap()
            .needs_daemon()
    );

    // Offline ScheduleSend preserves draft and triggers reconnect.
    app.link = Link::Offline("down".into());
    app.editor.set("keep my draft");
    app.key(ctrl('x'));
    assert!(app.key(key(KeyCode::Char('s'))).is_empty());
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(effects.as_slice(), [(_, Effect::Connect)]));
    assert!(matches!(app.link, Link::Connecting));
    assert_eq!(app.editor.text(), "keep my draft");
    assert_eq!(app.hint.as_deref(), Some("连接中 · 草稿已保留"));

    // Queue edit blocks Ctrl+X s without losing queue_edit.draft.
    app.link = Link::Ready;
    app.apply(event(
        99,
        "inbox",
        "inbox_queued",
        json!({"text": "queued-item"}),
    ));
    app.editor.set("unsent-draft");
    assert!(
        app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT))
            .is_empty()
    );
    assert!(app.find(id).unwrap().queue_edit.is_some());
    app.key(ctrl('x'));
    assert!(app.key(key(KeyCode::Char('s'))).is_empty());
    assert_eq!(app.hint.as_deref(), Some("请先结束队列编辑"));
    assert_eq!(
        app.find(id)
            .unwrap()
            .queue_edit
            .as_ref()
            .unwrap()
            .draft
            .text,
        "unsent-draft"
    );

    // Help lines mention Ctrl+X s.
    let help_text = super::commands::help(false)
        .into_iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(help_text.contains("Ctrl+X s"), "{help_text}");
}

#[test]
fn preview_fork_handles_out_of_bounds_and_invalid_ids_safely() {
    let mut app = app();
    app.load(history("question", "answer"));
    app.show_picker(
        PickerKind::Rewind,
        "重新提问",
        vec![PickerRow {
            id: "999".into(),
            search: "oob".into(),
            group: None,
            line: Line::raw("oob"),
        }],
        0,
    );
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert!(matches!(
        app.popups.last(),
        Some(popup::Popup::Picker(p)) if matches!(p.kind, PickerKind::Fork(..))
    ));
    app.popups.pop();

    app.show_picker(
        PickerKind::Rewind,
        "重新提问",
        vec![PickerRow {
            id: "not-a-number".into(),
            search: "bad".into(),
            group: None,
            line: Line::raw("bad"),
        }],
        0,
    );
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    assert_eq!(app.hint.as_deref(), Some("没有可定位的原问题"));
}

#[test]
fn close_tab_during_queue_edit_preserves_original_draft_and_clears_file_peek() {
    let mut app = app();
    app.set_workspace_files(vec!["src/main.rs".into()]);
    app.apply(event(
        10,
        "inbox",
        "inbox_queued",
        json!({"text": "queued-msg"}),
    ));
    app.editor.set("unsent-original-draft");
    assert!(
        app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT))
            .is_empty()
    );
    assert_eq!(app.editor.text(), "queued-msg");
    assert!(app.open_file_peek("src/main.rs").len() == 1);
    assert!(app.file_peek.is_some());

    app.open_tab("s2".into(), (None, None), Vec::new());
    app.switch(0);
    assert!(app.file_peek.is_none());
    app.close();
    app.open_tab("s1".into(), (None, None), Vec::new());
    assert_eq!(app.editor.text(), "unsent-original-draft");
}

#[test]
fn file_peek_clears_on_switch_terminal_and_switch_file() {
    let mut app = app();
    app.set_workspace_files(vec!["a.rs".into(), "b.rs".into()]);
    let _ = app.open_file("a.rs");
    let fid = app.active_file.unwrap();
    app.active_file = None;

    let _ = app.open_terminal(None);
    let tid = app.active_terminal.unwrap();
    app.active_terminal = None;

    let _ = app.open_file_peek("b.rs");
    assert!(app.file_peek.is_some());
    app.switch_file(fid);
    assert!(app.file_peek.is_none());

    app.active_file = None;
    let _ = app.open_file_peek("b.rs");
    assert!(app.file_peek.is_some());
    app.switch_terminal(tid);
    assert!(app.file_peek.is_none());
}

#[test]
fn plan_with_prompt_checks_login_and_queues_when_paused() {
    let mut app = app();
    app.model = None;
    app.editor.set("/plan 设计方案");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(effects.as_slice(), [(_, Effect::Providers)]));
    assert_eq!(app.hint.as_deref(), Some("尚未选择模型 · 请先登录"));

    app.model = Some("local/model".into());
    app.queue_paused = true;
    app.editor.set("/plan 设计方案");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [
            (
                _,
                Effect::Control {
                    op: crate::ControlOp::SetMode(praxis_protocol::values::Mode::Plan),
                    ..
                }
            ),
            (
                _,
                Effect::Send(
                    super::state::InboxAction::Queue { text, .. },
                    _
                )
            )
        ] if text == "设计方案"
    ));
}

#[test]
fn palette_ctrl_t_and_o_leave_terminal_focus() {
    let mut app = app();
    let _ = app.open_terminal(None);
    assert!(app.active_terminal.is_some());
    let prev_detail = app.detail;

    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('k')));
    app.paste("Ctrl+O");
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(app.active_terminal.is_none());
    assert_ne!(app.detail, prev_detail);

    let tid = app.terminals[0].id;
    app.switch_terminal(tid);
    assert!(app.active_terminal.is_some());
    app.key(ctrl('x'));
    app.key(key(KeyCode::Char('k')));
    app.paste("Ctrl+T");
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(app.active_terminal.is_none());
    assert!(matches!(
        app.popups.last(),
        Some(popup::Popup::Pager(p)) if matches!(p.source, popup::PagerSource::Transcript)
    ));
}

#[test]
fn cross_workspace_search_project_and_files_stay_isolated() {
    let mut app = app();
    let _ = app.open_tab_in(
        "s2".into(),
        (None, None),
        Vec::new(),
        Some(std::path::PathBuf::from("/tmp/other-ws")),
    );
    app.set_workspace_files_for(std::path::Path::new("/tmp/work"), vec!["root.rs".into()]);
    assert!(app.tabs()[1].workspace_files.is_empty());
    assert_eq!(app.tabs()[0].workspace_files.as_ref(), &["root.rs"]);

    app.set_workspace_files_for(
        std::path::Path::new("/tmp/other-ws"),
        vec!["other.rs".into()],
    );
    assert_eq!(app.tabs()[1].workspace_files.as_ref(), &["other.rs"]);
    assert_eq!(app.tabs()[0].workspace_files.as_ref(), &["root.rs"]);

    app.editor.set("/search");
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    let Some(popup::Popup::Picker(p)) = app.popups.last() else {
        panic!("expected search picker");
    };
    let PickerKind::Search(ref s) = p.kind else {
        panic!("expected Search kind");
    };
    assert_eq!(s.current_project.as_deref(), Some("/tmp/other-ws"));
}

#[test]
fn accepted_turn_is_cleared_by_turn_started_and_terminal_events() {
    let mut app = app();
    let id = app.tabs()[app.active()].id;
    let tab = app.find(id).unwrap();
    tab.accepted_turn = Some("t9".into());
    tab.apply(event(1, "t9", "turn_started", json!({"kind": "message"})));
    assert!(tab.accepted_turn.is_none());

    tab.accepted_turn = Some("t10".into());
    tab.apply(event(2, "t10", "turn_finished", json!({"text": "done"})));
    assert!(tab.accepted_turn.is_none());
}

#[test]
fn board_message_and_steer_expand_long_pastes() {
    use praxis_store::BoardSession;
    let mut app = app();
    app.key(ctrl('g'));
    app.board_data(
        vec![BoardSession {
            id: "p1".into(),
            title: "running task".into(),
            ..Default::default()
        }],
        vec![("p1".into(), Some("t9".into()))],
    );
    let pasted = "log line\n".repeat(12);

    app.key(key(KeyCode::Char('m')));
    let Some((_, _, editor)) = &mut app.board.as_mut().unwrap().input else {
        panic!("expected board message input");
    };
    editor.paste(&pasted);
    assert!(editor.text().starts_with("[粘贴 #1"));
    let effects = app.key(key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [(
                _,
                Effect::Send(
                    super::state::InboxAction::Queue { session, text, .. },
                    Reply::Told
                )
            )] if session == "p1" && text == &pasted
        ),
        "expected Queue with expanded paste"
    );

    app.key(key(KeyCode::Char('s')));
    let Some((_, _, editor)) = &mut app.board.as_mut().unwrap().input else {
        panic!("expected board steer input");
    };
    editor.paste(&pasted);
    let effects = app.key(key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [(
                _,
                Effect::Send(
                    super::state::InboxAction::Steer { session, text, turn, .. },
                    Reply::Told
                )
            )] if session == "p1" && turn == "t9" && text == &pasted
        ),
        "expected Steer with expanded paste"
    );

    app.board.as_mut().unwrap().acp_sessions.insert("p1".into());
    app.key(key(KeyCode::Char('s')));
    assert!(matches!(
        &app.board.as_ref().unwrap().input,
        Some((_, super::board::Tell::Message, _))
    ));
}

#[test]
fn btw_fork_after_closing_overlay_expands_pasted_draft() {
    let mut app = app();
    let pasted = "trace line\n".repeat(12);

    app.editor.set("/btw");
    assert!(app.key(key(KeyCode::Enter)).is_empty());
    app.paste(&pasted);
    let Some(popup::Popup::Btw(view)) = app.popups.last() else {
        panic!("expected Popup::Btw");
    };
    assert!(view.editor.text().starts_with("[粘贴 #1"));

    app.key(key(KeyCode::Esc));
    assert!(app.popups.is_empty());
    assert!(app.btw.draft.is_some());

    app.editor.set("/btw fork");
    let effects = app.key(key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [(
                _,
                Effect::Fork {
                    draft: Some(draft),
                    from_btw: true,
                    ..
                }
            )] if draft == &pasted
        ),
        "expected Effect::Fork with expanded btw draft"
    );
}

#[test]
fn external_editor_preserves_image_markers_after_deleting_earlier_image() {
    let mut app = app();
    let image = |name: &str| crate::rpc::types::ImageInput {
        mime: "image/png".into(),
        data: name.into(),
        name: None,
    };
    app.editor.attach(image("a"));
    app.editor.attach(image("b"));
    app.editor.set("[image #2]\n");
    let pasted = "paste line\n".repeat(12);
    app.editor.paste(&pasted);

    app.key(ctrl('x'));
    let effects = app.key(key(KeyCode::Char('e')));
    let [(_, Effect::Edit(edit_text))] = effects.as_slice() else {
        panic!("expected Effect::Edit");
    };
    let expected_edit = format!("[image #2]\n{pasted}");
    assert_eq!(edit_text, &expected_edit);

    app.editor.replace(&format!("{edit_text} edited"));
    let effects = app.key(key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [(
                _,
                Effect::Turn {
                    op: crate::TurnOp::Message(sent),
                    images,
                    ..
                }
            )] if sent == &format!("[image #1]\n{pasted} edited")
                && images == &[super::editor::EditorImage::Inline(image("b"))]
        ),
        "expected sent message to renumber image #2 -> #1 and attach only image b"
    );
}

#[test]
fn workspace_command_emits_create_workspace_and_new_tab_in_switches_workspace() {
    let mut app = app();
    app.editor.set("/workspace /tmp/new-ws --git");
    let effects = app.key(key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [(_, Effect::CreateWorkspace { path, git_init: true })] if path == "/tmp/new-ws"
        ),
        "expected Effect::CreateWorkspace, got {} effects",
        effects.len()
    );

    let ws_path = std::path::PathBuf::from("/tmp/new-ws");
    app.new_tab_in(None, Some(ws_path.clone()));
    assert_eq!(app.tabs().len(), 2);
    assert_eq!(app.active_workspace(), ws_path.as_path());
}

#[test]
fn star_and_fav_collect_answer_or_error_when_missing() {
    let mut app = app();
    app.editor.set("/star");
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert_eq!(app.hint.as_deref(), Some("当前没有可收藏的助手回答"));

    app.load(vec![
        event(
            1,
            "t1",
            "user_message",
            json!({"role": "user", "content": "first q"}),
        ),
        event(
            2,
            "t1",
            "model_output",
            json!([{"type": "message", "role": "assistant",
                    "content": [{"type": "output_text", "text": "first a"}]}]),
        ),
        event(3, "t1", "turn_finished", json!({"text": "first a"})),
        event(
            4,
            "t2",
            "user_message",
            json!({"role": "user", "content": "second q"}),
        ),
        event(
            5,
            "t2",
            "model_output",
            json!([{"type": "message", "role": "assistant",
                    "content": [{"type": "output_text", "text": "second a"}]}]),
        ),
        event(6, "t2", "turn_finished", json!({"text": "second a"})),
    ]);

    app.editor.set("/star");
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            _,
            Effect::FavoriteAnswer {
                workspace,
                session_id,
                seq,
                question,
                answer,
            },
        ),
    ] = effects.as_slice()
    else {
        panic!(
            "expected Effect::FavoriteAnswer, got {} effects",
            effects.len()
        );
    };
    assert_eq!(workspace, "/tmp/work");
    assert_eq!(session_id.as_deref(), Some("s1"));
    assert_eq!(*seq, Some(6));
    assert_eq!(question.as_deref(), Some("second q"));
    assert_eq!(answer, "second a");

    app.editor.set("/fav #3");
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            _,
            Effect::FavoriteAnswer {
                seq,
                question,
                answer,
                ..
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("expected Effect::FavoriteAnswer for /fav #3");
    };
    assert_eq!(*seq, Some(3));
    assert_eq!(question.as_deref(), Some("first q"));
    assert_eq!(answer, "first a");

    app.editor.set("/star 999");
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(
        app.hint
            .as_deref()
            .is_some_and(|h| h.contains("未找到 seq 999"))
    );
}

#[test]
fn search_forum_renders_favorites_and_reply_excerpt_and_opens_post_pager() {
    let mut app = app();
    app.editor.set("/search forum 缓存");
    let effects = app.key(key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [(_, Effect::SearchForum { query, offset: 0 })] if query == "缓存"
        ),
        "expected Effect::SearchForum, got {} effects",
        effects.len()
    );
    assert!(matches!(
        app.popups.last(),
        Some(popup::Popup::Picker(p)) if matches!(p.kind, PickerKind::ForumSearch(_))
    ));

    let list_res: crate::rpc::types::ForumListResult = serde_json::from_value(json!({
        "posts": [
            {
                "id": "p1",
                "title": "工作区收藏",
                "excerpt": "主帖摘要",
                "author_kind": "user",
                "author_session_id": null,
                "author_name": "dengqi",
                "workspace": "/tmp/work",
                "category": "favorites",
                "tags": ["star"],
                "pinned": false,
                "status": "open",
                "created_at": 1,
                "updated_at": 2,
                "reply_count": 1,
                "last_reply_at": 2,
                "last_reply_by": "dengqi",
                "matched_reply_id": "r1",
                "matched_reply_excerpt": "命中的回复缓存片段"
            },
            {
                "id": "p2",
                "title": "架构讨论",
                "excerpt": "普通主帖摘要",
                "author_kind": "user",
                "author_session_id": null,
                "author_name": "dengqi",
                "workspace": null,
                "category": "discussion",
                "tags": [],
                "pinned": false,
                "status": "open",
                "created_at": 1,
                "updated_at": 1,
                "reply_count": 0,
                "last_reply_at": null,
                "last_reply_by": null,
                "matched_reply_id": null,
                "matched_reply_excerpt": null
            }
        ],
        "total": 2,
        "categories": ["favorites", "discussion"]
    }))
    .unwrap();
    app.forum_search_page("缓存".into(), 0, Ok(list_res));

    let Some(popup::Popup::Picker(p)) = app.popups.last() else {
        panic!("expected ForumSearch picker");
    };
    assert_eq!(p.rows.len(), 2);
    let first_row_text: String = p.rows[0]
        .line
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(first_row_text.contains("[收藏]"));
    assert!(first_row_text.contains("命中的回复缓存片段"));
    assert!(!first_row_text.contains("主帖摘要"));

    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::ReadForumPost { req_id, post_id })] = effects.as_slice() else {
        panic!(
            "expected Effect::ReadForumPost, got {} effects",
            effects.len()
        );
    };
    let req_id = *req_id;
    assert_eq!(post_id, "p1");
    assert!(matches!(app.popups.last(), Some(popup::Popup::Picker(_))));

    let detail_res: crate::rpc::types::ForumGetResult = serde_json::from_value(json!({
        "post": {
            "id": "p1",
            "title": "工作区收藏",
            "body": "主帖正文",
            "author_kind": "user",
            "author_session_id": null,
            "author_name": "dengqi",
            "workspace": "/tmp/work",
            "category": "favorites",
            "tags": ["star"],
            "pinned": false,
            "status": "open",
            "created_at": 1,
            "updated_at": 2,
            "reply_count": 1
        },
        "replies": [
            {
                "id": "r1",
                "post_id": "p1",
                "parent_reply_id": null,
                "body": "完整回复内容",
                "author_kind": "user",
                "author_session_id": null,
                "author_name": "dengqi",
                "created_at": 2
            }
        ]
    }))
    .unwrap();
    app.show_forum_post(req_id, Ok(detail_res));
    let Some(popup::Popup::Pager(pager)) = app.popups.last() else {
        panic!("expected Pager popup for forum post");
    };
    let popup::PagerSource::Message(ref body) = pager.source else {
        panic!("expected PagerSource::Message");
    };
    assert!(body.contains("主帖正文"));
    assert!(body.contains("完整回复内容"));
}

#[test]
fn new_tab_and_ctrl_x_n_inherit_active_workspace_files_and_skills() {
    let mut app = app();
    let ws_a = std::path::Path::new("/tmp/work");
    let ws_b = std::path::PathBuf::from("/tmp/other-ws");
    app.set_workspace_files_for(ws_a, vec!["a.rs".into()]);
    app.set_skills_for(ws_a, vec![("skill-a".into(), "A".into())]);

    app.new_tab_in(None, Some(ws_b.clone()));
    app.set_workspace_files_for(&ws_b, vec!["b.rs".into()]);
    app.set_skills_for(&ws_b, vec![("skill-b".into(), "B".into())]);

    app.editor.set("/new");
    let effects = app.key(key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert_eq!(app.tabs().len(), 3);
    assert_eq!(app.active_workspace(), ws_b.as_path());
    assert_eq!(app.tabs()[app.active()].workspace_files.as_ref(), &["b.rs"]);
    assert_eq!(
        app.tabs()[app.active()].skills,
        vec![("skill-b".into(), "B".into())]
    );

    app.key(ctrl('x'));
    let effects = app.key(key(KeyCode::Char('n')));
    assert!(effects.is_empty());
    assert_eq!(app.tabs().len(), 4);
    assert_eq!(app.active_workspace(), ws_b.as_path());
    assert_eq!(app.tabs()[app.active()].workspace_files.as_ref(), &["b.rs"]);
    assert_eq!(
        app.tabs()[app.active()].skills,
        vec![("skill-b".into(), "B".into())]
    );
}

#[test]
fn cross_workspace_git_skills_and_mcp_stay_isolated_across_tabs() {
    let mut app = app();
    app.cfg.fullscreen = true;
    let ws_a = std::path::Path::new("/tmp/work");
    let ws_b = std::path::PathBuf::from("/tmp/other-ws");
    app.set_workspace_git(
        ws_a,
        crate::rpc::types::WorkspaceGitResult {
            branch: Some("main".into()),
            commit: Some("aaaa111".into()),
            subject: Some("root commit".into()),
            added: 1,
            removed: 2,
        },
    );
    app.set_skills_for(ws_a, vec![("only-a".into(), "A".into())]);
    app.set_mcp_count_for(ws_a, 1, 2);

    app.new_tab_in(None, Some(ws_b.clone()));
    assert_eq!(app.active_git(), Default::default());
    assert!(app.active_mcp_count().is_none());
    assert!(app.active_skills().is_empty());

    app.set_workspace_git(
        &ws_b,
        crate::rpc::types::WorkspaceGitResult {
            branch: Some("develop".into()),
            commit: Some("bbbb222".into()),
            subject: Some("other commit".into()),
            added: 5,
            removed: 3,
        },
    );
    app.set_skills_for(
        &ws_b,
        vec![
            ("only-b".into(), "B".into()),
            ("second-b".into(), "B2".into()),
        ],
    );
    app.set_mcp_count_for(&ws_b, 3, 4);

    app.editor.set("$only");
    let (items, _) = app.menu_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].0, "$only-b");

    let text_b: String = drawn(&mut app, 180, 50)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text_b.contains("develop"), "{text_b}");
    assert!(!text_b.contains("main"), "{text_b}");
    assert!(text_b.contains("MCP 3/4 · Skills 2"), "{text_b}");

    app.switch(0);
    let text_a: String = drawn(&mut app, 180, 50)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text_a.contains("main"), "{text_a}");
    assert!(!text_a.contains("develop"), "{text_a}");
    assert!(text_a.contains("MCP 1/2 · Skills 1"), "{text_a}");
}

#[test]
fn forum_search_paginates_via_load_more_row_and_appends_next_page() {
    let mut app = app();
    app.editor.set("/search forum 缓存");
    let effects = app.key(key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::SearchForum { query, offset: 0 })] if query == "缓存"
    ));

    let make_post = |id: &str, title: &str| {
        json!({
            "id": id,
            "title": title,
            "excerpt": "摘要",
            "author_kind": "user",
            "author_session_id": null,
            "author_name": "dengqi",
            "workspace": null,
            "category": "discussion",
            "tags": [],
            "pinned": false,
            "status": "open",
            "created_at": 1,
            "updated_at": 1,
            "reply_count": 0,
            "last_reply_at": null,
            "last_reply_by": null,
            "matched_reply_id": null,
            "matched_reply_excerpt": null
        })
    };

    let page1: crate::rpc::types::ForumListResult = serde_json::from_value(json!({
        "posts": [make_post("p1", "帖子1"), make_post("p2", "帖子2")],
        "total": 3,
        "categories": ["discussion"]
    }))
    .unwrap();
    app.forum_search_page("缓存".into(), 0, Ok(page1));

    let Some(popup::Popup::Picker(p)) = app.popups.last() else {
        panic!("expected ForumSearch picker");
    };
    assert_eq!(p.rows.len(), 3);
    assert_eq!(p.rows[2].id, super::search::FORUM_LOAD_MORE_ID);

    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    let effects = app.key(key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [(_, Effect::SearchForum { query, offset: 2 })] if query == "缓存"
        ),
        "expected offset 2 SearchForum, got {} effects",
        effects.len()
    );

    let page2: crate::rpc::types::ForumListResult = serde_json::from_value(json!({
        "posts": [make_post("p3", "帖子3")],
        "total": 3,
        "categories": ["discussion"]
    }))
    .unwrap();
    app.forum_search_page("缓存".into(), 2, Ok(page2));

    let Some(popup::Popup::Picker(p)) = app.popups.last() else {
        panic!("expected ForumSearch picker");
    };
    assert_eq!(p.rows.len(), 3);
    assert_eq!(p.rows[0].id, "p1");
    assert_eq!(p.rows[1].id, "p2");
    assert_eq!(p.rows[2].id, "p3");
    assert_eq!(p.selected, 2);
}

#[test]
fn closing_forum_search_discards_late_forum_post_response() {
    let mut app = app();
    app.editor.set("/search forum");
    let _ = app.key(key(KeyCode::Enter));
    let list_res: crate::rpc::types::ForumListResult = serde_json::from_value(json!({
        "posts": [{
            "id": "p1",
            "title": "延迟帖子",
            "excerpt": "摘要",
            "author_kind": "user",
            "author_session_id": null,
            "author_name": "dengqi",
            "workspace": null,
            "category": "discussion",
            "tags": [],
            "pinned": false,
            "status": "open",
            "created_at": 1,
            "updated_at": 1,
            "reply_count": 0,
            "last_reply_at": null,
            "last_reply_by": null,
            "matched_reply_id": null,
            "matched_reply_excerpt": null
        }],
        "total": 1,
        "categories": ["discussion"]
    }))
    .unwrap();
    app.forum_search_page(String::new(), 0, Ok(list_res));

    let effects = app.key(key(KeyCode::Enter));
    let [(_, Effect::ReadForumPost { req_id, .. })] = effects.as_slice() else {
        panic!("expected Effect::ReadForumPost");
    };
    let req_id = *req_id;

    app.key(key(KeyCode::Esc));
    assert!(app.popups.is_empty());

    let detail_res: crate::rpc::types::ForumGetResult = serde_json::from_value(json!({
        "post": {
            "id": "p1",
            "title": "延迟帖子",
            "body": "正文",
            "author_kind": "user",
            "author_session_id": null,
            "author_name": "dengqi",
            "workspace": null,
            "category": "discussion",
            "tags": [],
            "pinned": false,
            "status": "open",
            "created_at": 1,
            "updated_at": 1,
            "reply_count": 0
        },
        "replies": []
    }))
    .unwrap();
    app.show_forum_post(req_id, Ok(detail_res));
    assert!(app.popups.is_empty());
}

#[test]
fn star_collects_streamed_assistant_chunks_without_extra_newlines() {
    let mut app = app();
    app.apply(event(
        1,
        "t1",
        "user_message",
        json!({"role": "user", "content": "解释一下"}),
    ));
    app.busy = true;
    delta(&mut app, "# 标题\n");
    delta(&mut app, "正文第一句");
    app.apply(event(
        2,
        "t1",
        "model_output",
        json!([{"type": "message", "role": "assistant", "content": [{
            "type": "output_text",
            "text": "# 标题\n正文第一句"
        }]}]),
    ));
    app.apply(event(
        3,
        "t1",
        "turn_finished",
        json!({"text": "# 标题\n正文第一句"}),
    ));

    app.editor.set("/star");
    let effects = app.key(key(KeyCode::Enter));
    let [
        (
            _,
            Effect::FavoriteAnswer {
                question, answer, ..
            },
        ),
    ] = effects.as_slice()
    else {
        panic!("expected Effect::FavoriteAnswer");
    };
    assert_eq!(question.as_deref(), Some("解释一下"));
    assert_eq!(answer, "# 标题\n正文第一句");
}

#[test]
fn quota_park_schedule_picker_action_cancels_wait() {
    let mut app = app();
    let mut row = popup::schedule_row("sched-park", "at", "1s", "2026-12-15 17:30:00", "resume");
    row.group = Some("限流恢复".into());
    app.show_picker(PickerKind::Schedules, "定时任务", vec![row], 0);
    let effects = app.key(key(KeyCode::Char('d')));
    assert!(matches!(
        effects.as_slice(),
        [(_, Effect::ScheduleCancelWait { session, id })] if session == "s1" && id == "sched-park"
    ));
    let tab_id = app.tabs()[app.active()].id;
    {
        let tab = app.find(tab_id).unwrap();
        tab.parked_until = Some(crate::schedule::now_millis() + 60_000);
        tab.park_schedule_id = Some("sched-park".into());
        let refresh = tab.schedule_wait_cancelled(
            "sched-park",
            Ok(crate::rpc::types::ScheduleCancelWaitResult {
                cancelled: true,
                schedule_id: Some("sched-park".into()),
            }),
        );
        assert!(refresh.is_none());
        assert!(
            tab.hint
                .as_deref()
                .is_some_and(|h| h.contains("已取消限流恢复等待"))
        );
    }
    assert!(app.popups.is_empty());
    let tab = app.find(tab_id).unwrap();
    assert!(tab.parked_until.is_none());
    assert!(tab.park_schedule_id.is_none());
}

#[test]
fn schedule_cancel_wait_only_clears_when_daemon_cancelled() {
    let mut app = app();
    let mut row = popup::schedule_row("sched-park", "at", "1s", "2026-12-15 17:30:00", "resume");
    row.group = Some("限流恢复".into());
    let mut other = popup::schedule_row("sched-other", "at", "2s", "2026-12-15 17:31:00", "resume");
    other.group = Some("限流恢复".into());
    app.show_picker(PickerKind::Schedules, "定时任务", vec![row, other], 0);
    let tab_id = app.tabs()[app.active()].id;
    let resume_at = crate::schedule::now_millis() + 60_000;
    {
        let tab = app.find(tab_id).unwrap();
        tab.parked_until = Some(resume_at);
        tab.park_schedule_id = Some("sched-park".into());

        // cancelled=false: keep the row and countdown, ask the driver to refresh.
        let refresh = tab.schedule_wait_cancelled(
            "sched-park",
            Ok(crate::rpc::types::ScheduleCancelWaitResult {
                cancelled: false,
                schedule_id: None,
            }),
        );
        assert_eq!(refresh.as_deref(), Some("s1"));
        assert_eq!(tab.parked_until, Some(resume_at));
        assert_eq!(tab.park_schedule_id.as_deref(), Some("sched-park"));
        assert_eq!(tab.hint.as_deref(), Some("当前没有可取消的限流恢复等待"));
        let Some(super::popup::Popup::Picker(picker)) = tab.popups.last() else {
            panic!("schedule picker closed");
        };
        assert_eq!(picker.rows.len(), 2);
    }

    // cancelled=true uses the returned schedule id and clears the countdown.
    let tab = app.find(tab_id).unwrap();
    let refresh = tab.schedule_wait_cancelled(
        "sched-park",
        Ok(crate::rpc::types::ScheduleCancelWaitResult {
            cancelled: true,
            schedule_id: Some("sched-other".into()),
        }),
    );
    assert!(refresh.is_none());
    assert!(tab.parked_until.is_none());
    assert!(tab.park_schedule_id.is_none());
    assert_eq!(tab.hint.as_deref(), Some("已取消限流恢复等待"));
    let Some(super::popup::Popup::Picker(picker)) = tab.popups.last() else {
        panic!("schedule picker closed");
    };
    assert_eq!(picker.rows.len(), 1);
    assert_eq!(picker.rows[0].id, "sched-park");
}

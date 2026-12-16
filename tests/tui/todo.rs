use super::Ui;
use std::fs;

fn latest(todo: &[(i64, serde_json::Value)]) -> &serde_json::Value {
    &todo.last().expect("todo event").1["items"]
}

#[test]
fn todo_popup_edits_status_text_order_and_delete() {
    let mut ui = Ui::new(100, 30);
    ui.start();
    ui.enter("/todo");
    ui.wait("Todo · 0/0");

    ui.send("a");
    ui.send("first\r");
    ui.wait("todo 0/1");
    let session = ui.session();
    let events = ui.wait_events(&session, "todo_updated", 1);
    assert_eq!(latest(&events)[0]["text"], "first");
    assert_eq!(latest(&events)[0]["status"], "pending");

    ui.send(" ");
    let events = ui.wait_events(&session, "todo_updated", 2);
    assert_eq!(latest(&events)[0]["status"], "in_progress");
    ui.send(" ");
    let events = ui.wait_events(&session, "todo_updated", 3);
    assert_eq!(latest(&events)[0]["status"], "done");
    ui.wait("todo 1/1");

    ui.send("a");
    ui.send("second\r");
    let events = ui.wait_events(&session, "todo_updated", 4);
    assert_eq!(latest(&events).as_array().unwrap().len(), 2);
    assert_eq!(latest(&events)[1]["text"], "second");

    // Shift+Up moves the selected second item above the first.
    ui.send("\x1b[1;2A");
    let events = ui.wait_events(&session, "todo_updated", 5);
    assert_eq!(latest(&events)[0]["text"], "second");
    assert_eq!(latest(&events)[1]["text"], "first");

    // Enter edits the selected item's text.
    ui.send("\r");
    ui.wait("编辑 #2: second");
    ui.send("\x7f\x7f\x7f\x7f\x7f\x7fsecond edited\r");
    let events = ui.wait_events(&session, "todo_updated", 6);
    assert_eq!(latest(&events)[0]["text"], "second edited");
    assert_eq!(latest(&events)[0]["id"], 2);

    ui.send("d");
    let events = ui.wait_events(&session, "todo_updated", 7);
    assert_eq!(latest(&events).as_array().unwrap().len(), 1);
    assert_eq!(latest(&events)[0]["text"], "first");
    ui.wait("todo 1/1");

    // Adding a new item after deleting #2 must receive #3 from the daemon, not reuse #2.
    ui.send("a");
    ui.send("third\r");
    let events = ui.wait_events(&session, "todo_updated", 8);
    assert_eq!(latest(&events).as_array().unwrap().len(), 2);
    assert_eq!(latest(&events)[1]["text"], "third");
    assert_eq!(latest(&events)[1]["id"], 3);
    ui.wait("todo 1/2");

    ui.send("\x1b");
    let screen = ui.wait_for(
        |screen| !screen.contains("Todo ·"),
        "the todo popup to close",
    );
    assert!(screen.contains("todo 1/2"), "{screen}");
    ui.enter("/quit");
    ui.wait_exit();
}

#[test]
fn fullscreen_todo_panel_hides_on_narrow_screen() {
    let mut ui = Ui::new(110, 30);
    fs::write(ui.root().join("config.toml"), "[tui]\nfullscreen = true\n").unwrap();
    ui.start();
    ui.enter("/todo");
    ui.wait("Todo · 0/0");
    ui.send("a");
    ui.send("panel item\r");
    ui.wait("todo 0/1");
    let session = ui.session();
    ui.wait_events(&session, "todo_updated", 1);
    ui.send("\x1b");
    let screen = ui.wait_for(|screen| !screen.contains("新增"), "the todo popup to close");
    assert!(screen.contains("Todo · 0/1"), "{screen}");
    assert!(screen.contains("panel item"), "{screen}");

    ui.resize(80, 30);
    let screen = ui.wait_for(
        |screen| !screen.contains("Todo · 0/1") && screen.contains("todo 0/1"),
        "the panel to hide and the info bar to remain",
    );
    assert!(!screen.contains("panel item"), "{screen}");
    ui.enter("/quit");
    ui.wait_exit();
}

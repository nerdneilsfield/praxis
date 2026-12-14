use super::Ui;

#[test]
fn narrow_and_normal_prompts_fit_their_terminals() {
    let mut narrow = Ui::new(30, 24);
    narrow.start();
    let screen = narrow.wait("What should we change?");
    assert!(screen.contains("Prompt"));
    narrow.send("\x11");
    narrow.wait_exit();

    let mut normal = Ui::new(90, 24);
    normal.start();
    let screen = normal.wait("Ask a question or describe a change…");
    assert!(screen.contains("Praxis"));
    normal.send("\x11");
    normal.wait_exit();
}

#[test]
fn cjk_paste_survives_half_full_and_escape_cycle() {
    let mut ui = Ui::new(90, 24);
    ui.start();
    ui.send("\x1b[200~你好，世界\r\n第二行\x1b[201~");
    let screen = ui.wait("第二行");
    assert!(screen.contains("你好，世界"));

    ui.send("\x05");
    ui.wait("Prompt · half");
    ui.send("\x05");
    ui.wait("Prompt · full");
    ui.send("\x1b");
    let screen = ui.wait("Alt+Enter newline");
    assert!(screen.contains("你好，世界"));
    assert!(screen.contains("第二行"));

    ui.send("\x11");
    ui.wait_exit();
}

#[test]
fn command_menu_navigation_and_tab_open_help() {
    let mut ui = Ui::new(90, 24);
    ui.start();
    ui.send("/");
    ui.wait("show commands");

    ui.send("\x1b[B");
    ui.send("\x1b[A");
    ui.send("\t\r");
    ui.send("x");
    let screen = ui.wait("/x");
    assert!(!screen.contains("/help"));
    assert!(!screen.contains("show commands"));

    ui.send("\x11");
    ui.wait_exit();
}

#[test]
fn sessions_reports_an_empty_isolated_workspace() {
    let mut ui = Ui::new(90, 24);
    ui.start();
    ui.enter("/sessions");
    ui.wait("no sessions in this workspace");
    ui.send("\x11");
    ui.wait_exit();
}

#[test]
fn quit_and_exit_end_the_tui() {
    for command in ["/quit", "/exit"] {
        let mut ui = Ui::new(90, 24);
        ui.start();
        ui.enter(command);
        ui.wait_exit();
    }
}

#[test]
fn diagnostics_are_local_without_credentials() {
    let mut ui = Ui::new(96, 32);
    ui.start();
    ui.enter("/version");
    ui.wait(concat!("praxis ", env!("CARGO_PKG_VERSION")));
    ui.enter("/status");
    ui.wait("session: none");
    ui.enter("/doctor");
    let screen = ui.wait("trust:");
    assert!(screen.contains("daemon: running"));
    assert!(screen.contains("model: not configured"));
    ui.enter("/quit");
    ui.wait_exit();
}

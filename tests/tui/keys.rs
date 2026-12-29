use super::Ui;

#[test]
fn narrow_and_normal_prompts_fit_their_terminals() {
    let mut narrow = Ui::new(30, 24);
    narrow.start();
    narrow.wait("输入消息");
    assert!(!narrow.screen().contains("/ 查看命令"));
    narrow.send("\x11");
    narrow.wait_exit();

    let mut normal = Ui::new(90, 24);
    normal.start();
    normal.wait("输入消息，/ 查看命令");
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

    ui.send("\x1be");
    ui.wait("Esc 收起");
    ui.send("\x1be");
    ui.wait("Esc 收起");
    ui.send("\x1b");
    let screen = ui.wait("Shift+Enter 换行");
    assert!(screen.contains("你好，世界"));
    assert!(screen.contains("第二行"));

    ui.send("\x11");
    ui.wait_exit();
}

#[test]
fn command_menu_navigation_and_tab_run_help() {
    let mut ui = Ui::new(90, 24);
    ui.start();
    ui.send("/");
    ui.wait("检查本机环境");

    ui.send("\x1b[B");
    ui.send("\x1b[A");
    ui.send("\t\r");
    ui.wait("/redirect");
    ui.send("/ef");
    let screen = ui.wait_for(
        |screen| screen.matches("查看或设置思考强度").count() == 2,
        "the menu next to the help",
    );
    assert!(
        !screen.contains("取消并按新方向开始 · <text>\n/"),
        "{screen}"
    );

    ui.send("\x11");
    ui.wait_exit();
}

#[test]
fn sessions_reports_an_empty_isolated_workspace() {
    let mut ui = Ui::new(90, 24);
    ui.start();
    ui.enter("/sessions");
    ui.wait("此工作区没有会话");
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
    let mut ui = Ui::new(96, 44);
    ui.start();
    ui.enter("/version");
    ui.wait(concat!("praxis ", env!("CARGO_PKG_VERSION")));
    ui.enter("/status");
    ui.wait("Overview · /status");
    ui.send("G");
    let screen = ui.wait("31d");
    assert!(
        screen.contains("daemon running") && screen.contains("process"),
        "{screen}"
    );
    ui.send("q");
    ui.wait("F1 / ? 帮助");
    ui.enter("/doctor");
    let screen = ui.wait("trust:");
    assert!(screen.contains("daemon: running"));
    assert!(screen.contains("model: not configured"));
    ui.enter("/quit");
    ui.wait_exit();
}

#[test]
fn quitting_from_the_board_gives_the_screen_back() {
    let mut ui = Ui::new(90, 24);
    ui.start();
    ui.send("\x07");
    ui.wait("看板");
    ui.send("\x11");
    let terminal = ui.terminal.as_mut().unwrap();
    assert!(terminal.child.wait().unwrap().success());
    while let Ok(buf) = terminal.output.recv_timeout(super::TIMEOUT) {
        terminal.feed(&buf);
    }
    let screen = terminal.parser.screen();
    assert!(!screen.alternate_screen());
    assert_eq!(screen.mouse_protocol_mode(), vt100::MouseProtocolMode::None);
}

#[test]
fn help_opens_with_f1_and_with_a_question_mark_in_an_empty_input() {
    let mut ui = Ui::new(90, 24);
    ui.start();
    ui.wait("F1 / ? 帮助");

    // `?` is one byte, so a slow SSH link cannot split it as it can F1.
    ui.send("?");
    let screen = ui.wait("本帮助");
    assert!(screen.contains("F1 / ?"), "{screen}");
    ui.send("\x1b[6~");
    ui.wait("/help");
    ui.send("\x1b[6~");
    ui.wait("/sessions");
    ui.send("q");
    ui.wait("F1 / ? 帮助");

    ui.send("\x1bOP");
    ui.wait("本帮助");
    ui.send("\x1b");
    ui.wait("F1 / ? 帮助");

    // With text in the input, `?` is just typed; ^H still deletes it.
    ui.send("why?");
    ui.wait("why?");
    ui.send("\x08");
    ui.wait_for(
        |screen| screen.contains("why") && !screen.contains("why?"),
        "Ctrl+H to remove the question mark",
    );

    ui.send("\x11");
    ui.wait_exit();
}

#[test]
fn the_command_menu_shows_the_selected_command_help() {
    let mut ui = Ui::new(90, 24);
    ui.start();
    ui.send("/st");
    ui.wait("/status");
    ui.send("\x1b[B");
    let screen = ui.wait("把补充内容或待交付消息并入正在运行的回合");
    assert!(screen.contains("/steer"), "{screen}");
    ui.send("\x11");
    ui.wait_exit();
}

#[test]
fn typed_arguments_keep_the_command_help_visible() {
    let mut ui = Ui::new(90, 24);
    ui.start();
    let command = "/steer fix the test";
    ui.send(command);
    // The menu can show help as soon as /steer arrives, before its arguments.
    ui.wait_for(
        |screen| {
            screen.contains(command) && screen.contains("把补充内容或待交付消息并入正在运行的回合")
        },
        "the complete /steer command and its help together",
    );
    ui.send("\x11");
    ui.wait_exit();
}

#[test]
fn a_short_terminal_drops_the_command_help_before_the_menu() {
    let mut ui = Ui::new(90, 12);
    ui.start();
    ui.send("/");
    // Some menu rows fit and the help does not; the help is what goes first.
    let screen = ui.wait("显示版本");
    assert!(!screen.contains("摘要写进"), "{screen}");
    ui.send("\x11");
    ui.wait_exit();
}

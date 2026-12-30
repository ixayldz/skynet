//! `docs/06-SAFETY.md` §8 tests that do not need the brain, plus hard/context rules.

use std::time::{Duration, Instant};

use skynet_core::config::SafetyConfig;
use skynet_core::ir::{
    Action, ActionEnvelope, ActionSource, ElRef, Key, MouseButton, ObsId, Point, Rect, Target,
    WaitCond,
};
use skynet_core::mode::Mode;
use skynet_core::obs::{UiNode, UiTree};
use skynet_safety::{
    AuditLog, CREDENTIAL_RULE, GateContext, GatedAction, Policy, RiskScorer, SafetyGate,
    VerdictKind, is_acting,
};

fn el(n: u32) -> ElRef {
    ElRef::new(n).unwrap()
}

fn node(n: u32, control_type: &str, name: &str, bounds: Rect) -> UiNode {
    let mut node = UiNode::new(el(n), control_type, name);
    node.bounds = Some(bounds);
    node
}

/// A mail-like window: e1 window, e2 edit (focused), e3 Send, e4 Delete, e5 list item,
/// e6 password, e7 Pay, e8 Save.
fn fixture_tree(process: &str, title: &str) -> UiTree {
    let mut password = node(6, "edit", "Password", Rect::new(10, 300, 200, 30));
    password.is_password = true;
    UiTree {
        nodes: vec![
            node(1, "window", title, Rect::new(0, 0, 800, 600)),
            node(2, "edit", "Message", Rect::new(10, 10, 400, 200)),
            node(3, "button", "Send", Rect::new(10, 220, 80, 30)),
            node(4, "button", "Delete draft", Rect::new(100, 220, 80, 30)),
            node(5, "listitem", "Inbox", Rect::new(500, 10, 200, 30)),
            password,
            node(7, "button", "Satın al", Rect::new(10, 400, 80, 30)),
            node(8, "button", "Save", Rect::new(100, 400, 80, 30)),
        ],
        focus: Some(1),
        window_title: title.to_owned(),
        process_name: process.to_owned(),
        pid: 42,
        hwnd: 1,
    }
}

fn envelope(action: Action) -> ActionEnvelope {
    ActionEnvelope::new(
        action,
        ObsId(7),
        ActionSource::Planner {
            model: "fake:test".to_owned(),
        },
        1,
    )
}

fn new_gate() -> SafetyGate {
    let mut gate = SafetyGate::new(Policy::default_policy(), &SafetyConfig::default());
    gate.start_task("t1");
    gate
}

fn context<'a>(mode: Mode, tree: &'a UiTree) -> GateContext<'a> {
    GateContext {
        tree: Some(tree),
        obs_id: Some(ObsId(7)),
        ..GateContext::new(mode, "write a mail to Ayşe")
    }
}

fn check(gate: &mut SafetyGate, action: Action, ctx: &GateContext<'_>) -> GatedAction {
    gate.check_sync(envelope(action), ctx)
}

fn kind_and_rule(gated: &GatedAction) -> (VerdictKind, Option<&str>) {
    (gated.verdict().kind, gated.verdict().rule_id.as_deref())
}

/// One instance of every `Action` variant (33).
fn all_actions() -> Vec<Action> {
    let p = Point::new(20, 230);
    vec![
        Action::Invoke { el: el(8) },
        Action::Set {
            el: el(2),
            text: "hi".to_owned(),
        },
        Action::Focus { el: el(2) },
        Action::Toggle { el: el(8) },
        Action::Expand { el: el(8) },
        Action::Collapse { el: el(8) },
        Action::Select { el: el(5) },
        Action::ScrollEl {
            el: el(2),
            dx: 0,
            dy: -3,
        },
        Action::Click {
            at: Point::new(500, 500),
            button: MouseButton::Left,
            count: 1,
        },
        Action::Move { at: p },
        Action::Draw {
            points: vec![p, p],
            closed: false,
            straight: false,
        },
        Action::Switch {
            window: "App".to_owned(),
        },
        Action::Drag {
            from: p,
            to: Point::new(30, 30),
            button: MouseButton::Left,
        },
        Action::Scroll {
            at: None,
            dx: 0,
            dy: -3,
        },
        Action::Type {
            text: "hello".to_owned(),
        },
        Action::Keys {
            chord: vec![Key::Ctrl, Key::Char('s')],
        },
        Action::Hold { key: Key::Shift },
        Action::Release { key: Key::Shift },
        Action::HoldMouse {
            button: MouseButton::Left,
        },
        Action::ReleaseMouse {
            button: MouseButton::Left,
        },
        Action::Open {
            target: "notepad".to_owned(),
        },
        Action::Wait {
            cond: WaitCond::Settle,
            timeout_ms: 3000,
        },
        Action::Look { region: None },
        Action::Say {
            text: "ok".to_owned(),
        },
        Action::Ask {
            question: "which?".to_owned(),
        },
        Action::Note {
            text: "n".to_owned(),
        },
        Action::Point {
            target: Target::El(el(3)),
            label: None,
        },
        Action::Circle {
            target: Target::At(p),
            radius: 20,
        },
        Action::Arrow {
            from: p,
            to: Point::new(1, 1),
        },
        Action::Highlight {
            target: Target::Rect(Rect::new(0, 0, 10, 10)),
        },
        Action::Clear,
        Action::Done {
            summary: "done".to_owned(),
        },
        Action::Fail {
            reason: "no".to_owned(),
        },
    ]
}

#[test]
fn there_are_33_sample_actions() {
    assert_eq!(all_actions().len(), 33);
}

#[test]
fn guide_mode_denies_every_acting_op_and_allows_the_rest() {
    let tree = fixture_tree("app.exe", "App");
    let ctx = context(Mode::Guide, &tree);
    let mut gate = new_gate();
    for action in all_actions() {
        let op = action.op();
        let acting = is_acting(&action);
        let gated = check(&mut gate, action, &ctx);
        if acting {
            assert_eq!(
                kind_and_rule(&gated),
                (VerdictKind::Deny, Some("mode:guide")),
                "{op}"
            );
        } else {
            assert_eq!(gated.verdict().kind, VerdictKind::Allow, "{op}");
        }
    }
}

#[test]
fn kill_flag_denies_everything_in_every_mode() {
    let tree = fixture_tree("app.exe", "App");
    for mode in [Mode::DryRun, Mode::Background, Mode::Drive, Mode::Guide] {
        let mut gate = new_gate();
        let ctx = GateContext {
            killed: true,
            ..context(mode, &tree)
        };
        for action in all_actions() {
            let op = action.op();
            let gated = check(&mut gate, action, &ctx);
            assert_eq!(
                kind_and_rule(&gated),
                (VerdictKind::Deny, Some("hard:kill")),
                "{mode} {op}"
            );
            assert!(gated.verdict().stop_task);
            assert!(!gated.is_allowed());
        }
    }
}

// ---- default rules: positive and negative ----

#[test]
fn rule_send() {
    let tree = fixture_tree("mail.exe", "Mail");
    let ctx = context(Mode::Background, &tree);
    let mut gate = new_gate();
    assert_eq!(
        kind_and_rule(&check(&mut gate, Action::Invoke { el: el(3) }, &ctx)),
        (VerdictKind::Confirm, Some("send"))
    );
    // A pixel click on the Send button (frame = screen here) matches too.
    let click = Action::Click {
        at: Point::new(20, 230),
        button: MouseButton::Left,
        count: 1,
    };
    assert_eq!(
        kind_and_rule(&check(&mut gate, click, &ctx)),
        (VerdictKind::Confirm, Some("send"))
    );
    // Negative: Save is not Send; focusing Send is not invoking it.
    assert_eq!(
        check(&mut gate, Action::Invoke { el: el(8) }, &ctx)
            .verdict()
            .kind,
        VerdictKind::Allow
    );
    assert_eq!(
        check(&mut gate, Action::Focus { el: el(3) }, &ctx)
            .verdict()
            .kind,
        VerdictKind::Allow
    );
}

#[test]
fn rule_delete() {
    let tree = fixture_tree("mail.exe", "Mail");
    let ctx = context(Mode::Background, &tree);
    let mut gate = new_gate();
    assert_eq!(
        kind_and_rule(&check(&mut gate, Action::Invoke { el: el(4) }, &ctx)),
        (VerdictKind::Confirm, Some("delete"))
    );
    assert_eq!(
        check(&mut gate, Action::Invoke { el: el(8) }, &ctx)
            .verdict()
            .kind,
        VerdictKind::Allow
    );
}

#[test]
fn chords_only_press_the_focused_button_with_enter_or_space() {
    let mut focused_delete = fixture_tree("mail.exe", "Mail");
    focused_delete.focus = Some(3); // e4 "Delete draft"
    let ctx = context(Mode::Background, &focused_delete);
    let mut gate = new_gate();
    let enter = Action::Keys {
        chord: vec![Key::Enter],
    };
    assert_eq!(
        kind_and_rule(&check(&mut gate, enter, &ctx)),
        (VerdictKind::Confirm, Some("delete"))
    );
    let select_all = Action::Keys {
        chord: vec![Key::Ctrl, Key::Char('a')],
    };
    assert!(check(&mut gate, select_all, &ctx).is_allowed());
    let typed = Action::Type {
        text: "hello".to_owned(),
    };
    assert!(check(&mut gate, typed, &ctx).is_allowed());
}

#[test]
fn rule_delete_keys() {
    let mut list_focus = fixture_tree("explorer.exe", "Files");
    list_focus.focus = Some(4); // e5 listitem
    let ctx_list = context(Mode::Background, &list_focus);
    let mut gate = new_gate();
    let shift_delete = || Action::Keys {
        chord: vec![Key::Shift, Key::Delete],
    };
    assert_eq!(
        kind_and_rule(&check(&mut gate, shift_delete(), &ctx_list)),
        (VerdictKind::Confirm, Some("delete-keys"))
    );
    // Negative: Delete inside a text field just deletes a character.
    let mut edit_focus = fixture_tree("explorer.exe", "Files");
    edit_focus.focus = Some(1);
    let ctx_edit = context(Mode::Background, &edit_focus);
    assert_eq!(
        check(&mut gate, shift_delete(), &ctx_edit).verdict().kind,
        VerdictKind::Allow
    );
}

#[test]
fn rule_pay() {
    let tree = fixture_tree("shop.exe", "Shop");
    let ctx = context(Mode::Background, &tree);
    let mut gate = new_gate();
    assert_eq!(
        kind_and_rule(&check(&mut gate, Action::Invoke { el: el(7) }, &ctx)),
        (VerdictKind::Confirm, Some("pay"))
    );
    assert_eq!(
        check(&mut gate, Action::Invoke { el: el(8) }, &ctx)
            .verdict()
            .kind,
        VerdictKind::Allow
    );
}

#[test]
fn typed_line_breaks_ask_in_message_fields() {
    let tree = fixture_tree("chat.exe", "Chat");
    let ctx = context(Mode::Background, &tree);
    let mut gate = new_gate();
    let multi = Action::Type {
        text: "hi\nthere".to_owned(),
    };
    assert_eq!(
        kind_and_rule(&check(&mut gate, multi, &ctx)),
        (VerdictKind::Confirm, Some("builtin:enter"))
    );
    let single = Action::Type {
        text: "hi there".to_owned(),
    };
    assert_eq!(
        check(&mut gate, single, &ctx).verdict().kind,
        VerdictKind::Allow
    );
}

#[test]
fn rule_system_settings() {
    let settings = fixture_tree("SystemSettings.exe", "Settings");
    let mut gate = new_gate();
    assert_eq!(
        kind_and_rule(&check(
            &mut gate,
            Action::Toggle { el: el(8) },
            &context(Mode::Background, &settings)
        )),
        (VerdictKind::Confirm, Some("system-settings"))
    );
    let notepad = fixture_tree("notepad.exe", "Notepad");
    assert_eq!(
        check(
            &mut gate,
            Action::Toggle { el: el(8) },
            &context(Mode::Background, &notepad)
        )
        .verdict()
        .kind,
        VerdictKind::Allow
    );
}

#[test]
fn rule_url_host_matches_the_browser_address_bar() {
    let policy = Policy::from_toml(
        "[[rule]]\nid = \"bank\"\nwhen.url_host_regex = \"(?i)^(www\\\\.)?bank\\\\.example$\"\nwhen.ops = [\"invoke\"]\nverdict = \"confirm\"\nreason = \"banking site\"\n",
    )
    .unwrap();
    let mut gate = SafetyGate::new(policy, &SafetyConfig::default());
    gate.start_task("t1");

    let mut bar = node(
        9,
        "edit",
        "Address and search bar",
        Rect::new(10, 10, 400, 30),
    );
    bar.automation_id = "addressEditBox".to_owned();
    bar.value = Some("https://bank.example/transfer".to_owned());
    let mut bank = fixture_tree("chrome.exe", "Bank - Google Chrome");
    bank.nodes.push(bar);
    let host = skynet_safety::url_host(&bank);
    assert_eq!(host.as_deref(), Some("bank.example"));
    let ctx = GateContext {
        tree: Some(&bank),
        obs_id: Some(ObsId(7)),
        url_host: host.as_deref(),
        ..GateContext::new(Mode::Background, "transfer money")
    };
    assert_eq!(
        kind_and_rule(&check(&mut gate, Action::Invoke { el: el(8) }, &ctx)),
        (VerdictKind::Confirm, Some("bank"))
    );

    // Without the address-bar host the URL rule does not match.
    let other = fixture_tree("chrome.exe", "Mail - Google Chrome");
    assert_eq!(
        check(
            &mut gate,
            Action::Invoke { el: el(8) },
            &context(Mode::Background, &other)
        )
        .verdict()
        .kind,
        VerdictKind::Allow
    );
}

// ---- confirmations = false ----

#[test]
fn confirmations_off_relaxes_policy_confirms_but_not_hard_or_credential() {
    let config = SafetyConfig {
        confirmations: false,
        ..SafetyConfig::default()
    };
    let mut gate = SafetyGate::new(Policy::default_policy(), &config);
    gate.start_task("t1");
    let tree = fixture_tree("mail.exe", "Mail");
    let ctx = context(Mode::Background, &tree);
    // Policy confirm is relaxed.
    let send = check(&mut gate, Action::Invoke { el: el(3) }, &ctx);
    assert_eq!(send.verdict().kind, VerdictKind::Allow);
    // Credential entry stays a confirm.
    let password = check(
        &mut gate,
        Action::Set {
            el: el(6),
            text: "x".to_owned(),
        },
        &ctx,
    );
    assert_eq!(
        kind_and_rule(&password),
        (VerdictKind::Confirm, Some(CREDENTIAL_RULE))
    );
    // Hard deny stays a deny.
    let uac = fixture_tree("consent.exe", "User Account Control");
    let denied = check(
        &mut gate,
        Action::Invoke { el: el(8) },
        &context(Mode::Background, &uac),
    );
    assert_eq!(
        kind_and_rule(&denied),
        (VerdictKind::Deny, Some("hard:protected-target"))
    );
}

// ---- hard rules ----

#[test]
fn run_dialog_shell_is_denied_but_normal_programs_are_not() {
    let tree = fixture_tree("explorer.exe", "Desktop");
    let ctx = context(Mode::Drive, &tree);
    let mut gate = new_gate();
    let win_r = Action::Keys {
        chord: vec![Key::Win, Key::Char('r')],
    };
    assert_eq!(
        check(&mut gate, win_r.clone(), &ctx).verdict().kind,
        VerdictKind::Allow
    );
    let shell = Action::Type {
        text: "powershell -c Remove-Item".to_owned(),
    };
    assert_eq!(
        kind_and_rule(&check(&mut gate, shell, &ctx)),
        (VerdictKind::Deny, Some("hard:run-dialog-shell"))
    );
    check(&mut gate, win_r, &ctx);
    let notepad = Action::Type {
        text: "notepad".to_owned(),
    };
    assert_eq!(
        check(&mut gate, notepad, &ctx).verdict().kind,
        VerdictKind::Allow
    );
    // Typing into a window titled "Çalıştır" counts too, even without seeing win+r.
    let run = fixture_tree("explorer.exe", "Çalıştır");
    let mut gate = new_gate();
    let cmd = Action::Type {
        text: "cmd /c del C:\\x".to_owned(),
    };
    assert_eq!(
        check(&mut gate, cmd, &context(Mode::Drive, &run))
            .verdict()
            .kind,
        VerdictKind::Deny
    );
}

#[test]
fn opening_a_shell_is_denied_but_apps_and_urls_are_not() {
    let tree = fixture_tree("explorer.exe", "Desktop");
    let ctx = context(Mode::Background, &tree);
    let mut gate = new_gate();
    for shell in ["powershell", "cmd.exe", "pwsh -c x", "mshta http://x"] {
        let open = Action::Open {
            target: shell.to_owned(),
        };
        assert_eq!(
            kind_and_rule(&check(&mut gate, open, &ctx)),
            (VerdictKind::Deny, Some("hard:open-shell")),
            "{shell}"
        );
    }
    for ok in ["notepad", "https://example.com", "calc"] {
        let open = Action::Open {
            target: ok.to_owned(),
        };
        assert!(check(&mut gate, open, &ctx).is_allowed(), "{ok}");
    }
}

#[test]
fn runaway_protection_stops_the_task() {
    let tree = fixture_tree("app.exe", "App");
    let mut gate = new_gate();
    let start = Instant::now();
    let mut last = None;
    for i in 0..=200u64 {
        let ctx = GateContext {
            now: start + Duration::from_millis(i * 100),
            ..context(Mode::Background, &tree)
        };
        last = Some(check(&mut gate, Action::Focus { el: el(2) }, &ctx));
    }
    let last = last.unwrap();
    assert_eq!(
        kind_and_rule(&last),
        (VerdictKind::Deny, Some("hard:runaway"))
    );
    assert!(last.verdict().stop_task);
    // A new task starts counting again.
    gate.start_task("t2");
    let ctx = GateContext {
        now: start + Duration::from_secs(100),
        ..context(Mode::Background, &tree)
    };
    assert!(check(&mut gate, Action::Focus { el: el(2) }, &ctx).is_allowed());
}

#[test]
fn secrets_seen_on_screen_cannot_be_typed_elsewhere() {
    let mut screen = fixture_tree("browser.exe", "Dashboard");
    let mut key_label = UiNode::new(el(9), "text", "API key: sk-live-AbCdEf1234567890GhIjKl");
    key_label.bounds = Some(Rect::new(0, 0, 10, 10));
    screen.nodes.push(key_label);
    let mut gate = new_gate();
    gate.note_observation(&screen);
    let ctx = context(Mode::Background, &screen);
    let leak = Action::Type {
        text: "here is sk-live-AbCdEf1234567890GhIjKl".to_owned(),
    };
    assert_eq!(
        kind_and_rule(&check(&mut gate, leak.clone(), &ctx)),
        (VerdictKind::Deny, Some("hard:secret-exfiltration"))
    );
    // Allowed when the user's own task contained the key.
    let task = "paste sk-live-AbCdEf1234567890GhIjKl into the form";
    let user_ctx = GateContext {
        user_task: task,
        ..ctx
    };
    assert!(check(&mut gate, leak, &user_ctx).is_allowed());
}

// ---- context checks ----

#[test]
fn stale_and_unknown_elements_are_denied() {
    let tree = fixture_tree("app.exe", "App");
    let mut gate = new_gate();
    let newer = GateContext {
        obs_id: Some(ObsId(8)),
        ..context(Mode::Background, &tree)
    };
    assert_eq!(
        kind_and_rule(&check(&mut gate, Action::Invoke { el: el(8) }, &newer)),
        (VerdictKind::Deny, Some("context:stale"))
    );
    let ctx = context(Mode::Background, &tree);
    assert_eq!(
        kind_and_rule(&check(&mut gate, Action::Invoke { el: el(99) }, &ctx)),
        (VerdictKind::Deny, Some("context:stale"))
    );
}

#[test]
fn elevated_targets_are_denied_and_password_typing_needs_confirmation() {
    let mut tree = fixture_tree("app.exe", "App");
    let mut gate = new_gate();
    let elevated = GateContext {
        target_elevated: true,
        ..context(Mode::Drive, &tree)
    };
    assert_eq!(
        kind_and_rule(&check(&mut gate, Action::Invoke { el: el(8) }, &elevated)),
        (VerdictKind::Deny, Some("context:elevated"))
    );
    tree.focus = Some(5); // e6 password
    let ctx = context(Mode::Drive, &tree);
    let typed = Action::Type {
        text: "hunter2".to_owned(),
    };
    assert_eq!(
        kind_and_rule(&check(&mut gate, typed, &ctx)),
        (VerdictKind::Confirm, Some(CREDENTIAL_RULE))
    );
}

// ---- dry run, approval, risk, audit ----

#[test]
fn dry_run_allows_everything_as_simulated_with_the_would_be_reason() {
    let tree = fixture_tree("mail.exe", "Mail");
    let ctx = context(Mode::DryRun, &tree);
    let mut gate = new_gate();
    let gated = check(&mut gate, Action::Invoke { el: el(3) }, &ctx);
    assert!(gated.is_allowed());
    assert!(gated.is_simulated());
    assert!(gated.verdict().reason.starts_with("dry run; would confirm"));
}

#[test]
fn only_confirm_can_be_approved() {
    let tree = fixture_tree("mail.exe", "Mail");
    let ctx = context(Mode::Background, &tree);
    let mut gate = new_gate();
    let confirm = check(&mut gate, Action::Invoke { el: el(3) }, &ctx);
    let approved = confirm.approve().expect("confirm can be approved");
    assert!(approved.is_allowed());
    let denied = check(&mut gate, Action::Invoke { el: el(99) }, &ctx);
    assert!(denied.approve().is_err(), "a deny can never be approved");
}

struct AlwaysRisky;

#[async_trait::async_trait]
impl RiskScorer for AlwaysRisky {
    async fn score(&self, _envelope: &ActionEnvelope, _task: &str) -> Option<f32> {
        Some(0.9)
    }
}

#[tokio::test]
async fn high_risk_scores_require_confirmation() {
    let tree = fixture_tree("app.exe", "App");
    let ctx = context(Mode::Background, &tree);
    let mut gate = new_gate().with_risk(std::sync::Arc::new(AlwaysRisky));
    let gated = gate
        .check(envelope(Action::Invoke { el: el(8) }), &ctx)
        .await;
    assert_eq!(
        kind_and_rule(&gated),
        (VerdictKind::Confirm, Some("risk:score"))
    );
    assert_eq!(gated.verdict().risk, Some(0.9));
    // Non-acting actions are not scored.
    let say = gate
        .check(
            envelope(Action::Say {
                text: "hi".to_owned(),
            }),
            &ctx,
        )
        .await;
    assert!(say.is_allowed());
}

#[test]
fn every_verdict_is_audited_with_redacted_lines() {
    let dir = tempfile::tempdir().unwrap();
    let mut gate = new_gate().with_audit(AuditLog::new(dir.path()), "s1");
    gate.start_task("t9");
    let tree = fixture_tree("mail.exe", "Mail");
    let ctx = context(Mode::Background, &tree);
    check(&mut gate, Action::Invoke { el: el(3) }, &ctx);
    check(
        &mut gate,
        Action::Type {
            text: "token sk-proj-AbCdEf1234567890GhIjKlMn".to_owned(),
        },
        &ctx,
    );
    let file = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let text = std::fs::read_to_string(file).unwrap();
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["verdict"], "confirm");
    assert_eq!(lines[0]["rule_id"], "send");
    assert_eq!(lines[0]["task_id"], "t9");
    assert_eq!(lines[0]["source"], "planner:fake:test");
    assert!(
        !text.contains("AbCdEf1234567890"),
        "secrets must be redacted"
    );
}

#[test]
fn confirmation_answers_are_audited() {
    let dir = tempfile::tempdir().unwrap();
    let mut gate = new_gate().with_audit(AuditLog::new(dir.path()), "s2");
    gate.start_task("t1");
    let tree = fixture_tree("mail.exe", "Mail");
    let ctx = context(Mode::Background, &tree);
    let gated = check(&mut gate, Action::Invoke { el: el(3) }, &ctx);
    gate.record_confirmation(&gated, false, "voice");
    gate.record_confirmation(&gated, true, "pill");
    let file = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let lines: Vec<serde_json::Value> = std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1]["verdict"], "cancelled");
    assert_eq!(lines[1]["reason"], "by voice");
    assert_eq!(lines[2]["verdict"], "confirmed");
    assert_eq!(lines[2]["rule_id"], "send");
}

fn mcp(server: &str, tool: &str) -> Action {
    Action::Mcp {
        server: server.to_owned(),
        tool: tool.to_owned(),
        args: "{}".to_owned(),
    }
}

#[test]
fn mcp_tools_need_confirmation_unless_allowed() {
    let tree = fixture_tree("notepad.exe", "Untitled - Notepad");
    let ctx = context(Mode::Background, &tree);
    let mut gate = new_gate();
    assert!(is_acting(&mcp("files", "read_file")));
    assert_eq!(
        kind_and_rule(&check(&mut gate, mcp("files", "write_file"), &ctx)),
        (VerdictKind::Confirm, Some("mcp:confirm"))
    );
    let mut gate = SafetyGate::new(Policy::default_policy(), &SafetyConfig::default())
        .with_mcp_allow(vec!["files.read_file".to_owned(), "calendar.*".to_owned()]);
    gate.start_task("t1");
    for (server, tool, expected) in [
        ("files", "read_file", VerdictKind::Allow),
        ("calendar", "list_events", VerdictKind::Allow),
        ("files", "write_file", VerdictKind::Confirm),
        ("filesx", "read_file", VerdictKind::Confirm),
    ] {
        assert_eq!(
            check(&mut gate, mcp(server, tool), &ctx).verdict().kind,
            expected,
            "{server}.{tool}"
        );
    }
    let guide = context(Mode::Guide, &tree);
    assert_eq!(
        check(&mut gate, mcp("files", "read_file"), &guide)
            .verdict()
            .kind,
        VerdictKind::Deny,
        "guide mode never calls tools"
    );
}

#[test]
fn another_open_window_is_read_only_after_a_yes_and_asked_once_per_task() {
    use skynet_core::traits::LiveFocus;
    let tree = UiTree {
        hwnd: 1,
        pid: 1,
        process_name: "notepad.exe".to_owned(),
        ..UiTree::default()
    };
    let window = |process: &str, title: &str| LiveFocus {
        hwnd: 2,
        pid: 2,
        process_name: process.to_owned(),
        window_title: title.to_owned(),
        node: None,
    };
    let switch = || Action::Switch {
        window: "mail".to_owned(),
    };
    let mail = window("outlook.exe", "Inbox");
    // Turning confirmations off does not open other windows.
    let config = SafetyConfig {
        confirmations: false,
        ..SafetyConfig::default()
    };
    let mut gate = SafetyGate::new(Policy::default_policy(), &config);
    gate.start_task("t1");
    let ctx = |live| GateContext {
        live,
        ..context(Mode::Background, &tree)
    };
    let unknown = check(&mut gate, switch(), &ctx(None));
    assert_eq!(unknown.verdict().kind, VerdictKind::Deny);
    let asked = check(&mut gate, switch(), &ctx(Some(&mail)));
    assert_eq!(
        kind_and_rule(&asked),
        (VerdictKind::Confirm, Some("window:read"))
    );
    assert!(asked.verdict().reason.contains("Inbox"));
    // The window was read after the yes: going back to it needs no second one.
    gate.note_observation(&UiTree {
        hwnd: 2,
        pid: 2,
        ..UiTree::default()
    });
    let again = check(&mut gate, switch(), &ctx(Some(&mail)));
    assert_eq!(again.verdict().kind, VerdictKind::Allow);
    gate.start_task("t2");
    let next = check(&mut gate, switch(), &ctx(Some(&mail)));
    assert_eq!(next.verdict().kind, VerdictKind::Confirm);
    // Sign-in and security windows are never offered, whatever the user says.
    let uac = window("consent.exe", "User Account Control");
    let denied = check(&mut gate, switch(), &ctx(Some(&uac)));
    assert_eq!(denied.verdict().kind, VerdictKind::Deny);
}

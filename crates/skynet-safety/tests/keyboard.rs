//! Ways around the confirmations that name matching alone does not cover: keyboard sends,
//! Turkish capitals, launchers, terminals and a focus that moved since the observation.

use skynet_core::config::SafetyConfig;
use skynet_core::ir::{ActionEnvelope, ActionSource, ElRef, ObsId};
use skynet_core::mode::Mode;
use skynet_core::obs::{UiNode, UiTree};
use skynet_core::traits::LiveFocus;
use skynet_safety::{CREDENTIAL_RULE, GateContext, Policy, SafetyGate, VerdictKind};

fn gate_with(policy: Policy) -> SafetyGate {
    let mut gate = SafetyGate::new(policy, &SafetyConfig::default());
    gate.start_task("t");
    gate
}

fn gate() -> SafetyGate {
    gate_with(Policy::default_policy())
}

/// Nodes as `(control type, name, is password)`; `focus` is an index.
fn tree(process: &str, title: &str, nodes: &[(&str, &str, bool)], focus: Option<usize>) -> UiTree {
    let nodes = nodes
        .iter()
        .zip(1u32..)
        .map(|((kind, name, password), n)| {
            let mut node = UiNode::new(ElRef::new(n).unwrap(), *kind, *name);
            node.is_password = *password;
            node
        })
        .collect();
    UiTree {
        nodes,
        focus,
        window_title: title.to_owned(),
        process_name: process.to_owned(),
        pid: 4,
        hwnd: 9,
    }
}

type Outcome = (VerdictKind, Option<String>);

fn run(gate: &mut SafetyGate, tree: &UiTree, live: Option<&LiveFocus>, line: &str) -> Outcome {
    let action = skynet_ir::parse_line(1, line).unwrap().unwrap();
    let ctx = GateContext {
        tree: Some(tree),
        obs_id: Some(ObsId(1)),
        live,
        ..GateContext::new(Mode::Drive, "test")
    };
    let envelope = ActionEnvelope::new(action, ObsId(1), ActionSource::User, 1);
    let gated = gate.check_sync(envelope, &ctx);
    (gated.verdict().kind, gated.verdict().rule_id.clone())
}

fn confirm(rule: &str) -> Outcome {
    (VerdictKind::Confirm, Some(rule.to_owned()))
}

fn deny(rule: &str) -> Outcome {
    (VerdictKind::Deny, Some(rule.to_owned()))
}

#[test]
fn background_keys_are_judged_in_the_observed_window_not_the_one_in_front() {
    // Background posts the text to Notepad although a chat window is in front.
    let notepad = tree(
        "notepad.exe",
        "note.txt - Not Defteri",
        &[("document", "Metin Düzenleyici", false)],
        None,
    );
    let chat = live(
        "WhatsApp.exe",
        "WhatsApp",
        Some(("edit", "Bir mesaj yazın")),
    );
    let line = "type \"\\nDönüş pazar\"";
    let action = skynet_ir::parse_line(1, line).unwrap().unwrap();
    let ctx = GateContext {
        tree: Some(&notepad),
        obs_id: Some(ObsId(1)),
        live: Some(&chat),
        ..GateContext::new(Mode::Background, "test")
    };
    let envelope = ActionEnvelope::new(action, ObsId(1), ActionSource::User, 1);
    assert_eq!(
        gate().check_sync(envelope, &ctx).verdict().kind,
        VerdictKind::Allow
    );
    // In Drive the same keys would reach the chat.
    assert_eq!(
        run(&mut gate(), &notepad, Some(&chat), line),
        confirm("builtin:enter")
    );
}

fn live(process: &str, title: &str, node: Option<(&str, &str)>) -> LiveFocus {
    LiveFocus {
        hwnd: 9,
        process_name: process.to_owned(),
        window_title: title.to_owned(),
        pid: 4,
        node: node.map(|(kind, name)| UiNode::new(ElRef::new(1).unwrap(), kind, name)),
    }
}

#[test]
fn longer_and_capitalized_button_names_ask_even_with_an_empty_policy() {
    for (name, rule) in [
        ("Send (Ctrl+Enter)", "builtin:send"),
        ("Mesajı gönder", "builtin:send"),
        ("SİL", "builtin:delete"),
        ("KALDIR", "builtin:delete"),
        ("SATIN AL", "builtin:pay"),
    ] {
        let screen = tree("chrome.exe", "Mail", &[("button", name, false)], None);
        let mut gate = gate_with(Policy::from_toml("").unwrap());
        assert_eq!(
            run(&mut gate, &screen, None, "invoke e1"),
            confirm(rule),
            "{name}"
        );
    }
}

#[test]
fn a_user_rule_that_allows_wins_over_the_built_in_confirmation() {
    let policy = Policy::from_toml(
        "[[rule]]\nid = \"my-chat\"\nwhen.process_in = [\"chat.exe\"]\nverdict = \"allow\"\nreason = \"trusted\"",
    )
    .unwrap();
    let chat = tree("chat.exe", "Chat", &[("button", "Send now", false)], None);
    assert_eq!(
        run(&mut gate_with(policy), &chat, None, "invoke e1"),
        (VerdictKind::Allow, Some("my-chat".to_owned()))
    );
}

#[test]
fn keyboard_sends_ask() {
    let chat = tree(
        "WhatsApp.exe",
        "WhatsApp",
        &[("edit", "Bir mesaj yazın", false)],
        Some(0),
    );
    assert_eq!(
        run(&mut gate(), &chat, None, "type \"merhaba\"").0,
        VerdictKind::Allow
    );
    assert_eq!(
        run(&mut gate(), &chat, None, "keys enter"),
        confirm("builtin:enter")
    );
    assert_eq!(
        run(&mut gate(), &chat, None, "keys ctrl+enter"),
        confirm("builtin:send-keys")
    );
    let mut held = gate();
    run(&mut held, &chat, None, "hold ctrl");
    assert_eq!(
        run(&mut held, &chat, None, "keys enter"),
        confirm("builtin:send-keys")
    );
    let notepad = tree(
        "notepad.exe",
        "Not Defteri",
        &[("document", "Metin Düzenleyici", false)],
        Some(0),
    );
    assert_eq!(
        run(&mut gate(), &notepad, None, "type \"bir\\niki\"").0,
        VerdictKind::Allow
    );
}

#[test]
fn shells_cannot_be_started_from_launchers() {
    let desktop = tree("explorer.exe", "", &[("list", "Desktop", false)], Some(0));
    let mut armed = gate();
    run(&mut armed, &desktop, None, "keys win");
    assert_eq!(
        run(&mut armed, &desktop, None, "type \"powershell\""),
        deny("hard:run-dialog-shell")
    );
    // Typed in two pieces, seen only through the live window.
    let search = live("SearchHost.exe", "Search", Some(("edit", "Search box")));
    let mut split = gate();
    assert_eq!(
        run(&mut split, &desktop, Some(&search), "type \"power\"").0,
        VerdictKind::Allow
    );
    assert_eq!(
        run(&mut split, &desktop, Some(&search), "type \"shell\""),
        deny("hard:run-dialog-shell")
    );
    assert_eq!(
        run(&mut gate(), &desktop, Some(&search), "type \"notepad\"").0,
        VerdictKind::Allow
    );
    assert_eq!(
        run(&mut gate(), &desktop, Some(&search), "keys enter").0,
        VerdictKind::Allow
    );
    for target in ["wt", "wsl", "C:\\\\x\\\\a.bat"] {
        assert_eq!(
            run(&mut gate(), &desktop, None, &format!("open \"{target}\"")),
            deny("hard:open-shell"),
            "{target}"
        );
    }
    assert_eq!(
        run(&mut gate(), &desktop, None, "open \"C:\\\\x\\\\setup.exe\""),
        confirm("builtin:open-program")
    );
}

#[test]
fn terminals_always_ask_and_refuse_destructive_commands() {
    let terminal = tree(
        "WindowsTerminal.exe",
        "x",
        &[("document", "x", false)],
        Some(0),
    );
    let mut gate = SafetyGate::new(
        Policy::default_policy(),
        &SafetyConfig {
            confirmations: false,
            ..SafetyConfig::default()
        },
    );
    gate.start_task("t");
    for line in ["type \"dir\"", "keys enter", "keys ctrl+v"] {
        assert_eq!(
            run(&mut gate, &terminal, None, line),
            confirm("hard:terminal"),
            "{line}"
        );
    }
    assert_eq!(
        run(&mut gate, &terminal, None, "type \"Remove-Item x\""),
        deny("hard:destructive-command")
    );
    // An editor's terminal panel counts too, also when only the live focus shows it.
    let editor = tree("Code.exe", "a.rs", &[("edit", "a.rs", false)], Some(0));
    let panel = live("Code.exe", "a.rs", Some(("edit", "Terminal 1, bash")));
    assert_eq!(
        run(&mut gate, &editor, Some(&panel), "type \"ls\""),
        confirm("hard:terminal")
    );
}

#[test]
fn the_live_focus_decides_not_the_older_observation() {
    let form = tree(
        "app.exe",
        "Login",
        &[("edit", "User", false), ("edit", "Password", true)],
        Some(0),
    );
    // The observation says "User", but Tab moved the focus since.
    let mut password = live("app.exe", "Login", Some(("edit", "Password")));
    password.node.as_mut().unwrap().is_password = true;
    assert_eq!(
        run(&mut gate(), &form, Some(&password), "type \"hunter2\""),
        confirm(CREDENTIAL_RULE)
    );
    // An unknown focus in a window with a password field, and text that tabs onwards.
    let unknown = live("app.exe", "Login", None);
    assert_eq!(
        run(&mut gate(), &form, Some(&unknown), "type \"hunter2\""),
        confirm(CREDENTIAL_RULE)
    );
    assert_eq!(
        run(&mut gate(), &form, None, "type \"ali\\thunter2\""),
        confirm(CREDENTIAL_RULE)
    );
    // Elements that only fail to report the property are no password fields.
    let chat = tree(
        "chrome.exe",
        "Chat",
        &[("pane", "", true), ("edit", "Message", false)],
        None,
    );
    assert_eq!(
        run(&mut gate(), &chat, None, "type \"ali\"").0,
        VerdictKind::Allow
    );
    let user = live("app.exe", "Login", Some(("edit", "User")));
    assert_eq!(
        run(&mut gate(), &form, Some(&user), "type \"ali\"").0,
        VerdictKind::Allow
    );
    // Another protected window came to the front.
    let uac = live("consent.exe", "", None);
    assert_eq!(
        run(&mut gate(), &form, Some(&uac), "type \"x\""),
        deny("hard:protected-target")
    );
}

#[test]
fn a_click_on_a_label_counts_as_pressing_the_button_around_it() {
    use skynet_core::ir::Rect;
    let mut screen = tree(
        "chrome.exe",
        "Mail",
        &[
            ("button", "Mesajı gönder", false),
            ("text", "Gönder ikonu", false),
        ],
        None,
    );
    screen.nodes[0].bounds = Some(Rect::new(0, 0, 100, 40));
    screen.nodes[1].bounds = Some(Rect::new(10, 10, 20, 20));
    assert_eq!(
        run(&mut gate(), &screen, None, "click 15 15"),
        confirm("builtin:send")
    );
}

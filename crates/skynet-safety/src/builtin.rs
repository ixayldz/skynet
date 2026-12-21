//! Built-in confirmations (`docs/06-SAFETY.md` §3a).
//!
//! They run after the user's own rules, so an older or shortened `policy.toml` still asks
//! before the common ways to send, delete or pay. A user rule that matches first wins, and
//! `confirmations = false` relaxes them like any policy confirmation.

use std::sync::LazyLock;

use regex::Regex;
use skynet_core::ir::{Action, Key, MouseButton};
use skynet_core::obs::{Pattern, UiNode, UiTree};

use crate::Verdict;
use crate::shell::is_launcher;

/// Most words a link or list entry may have to count as a button-like command.
const LINK_WORDS: usize = 6;
/// Most words any control name may have; longer names are content, not commands.
const NAME_WORDS: usize = 14;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|_| unreachable!("static regex"))
}

/// Names are folded first (see [`fold`]), so Turkish letters appear in their ASCII form.
static SEND: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\b(?:send|submit|publish|tweet|reply all|gonder|gonderin|yayinla|tumunu yanitla|onayla|approve)\b|^(?:post|share|paylas)\b(?: (?:now|reply|comment|it|post|simdi))?$",
    )
});
/// PowerPoint-style layer commands contain "send" but send nothing.
static NOT_SEND: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"^(?:send (?:to back|backward)|(?:en )?(?:alta|geriye|arkaya) gonder)\b")
});
static DELETE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\b(?:delete|erase|remove|uninstall|discard|sil|kaldir|imha et|don't save|kaydetme|empty (?:recycle bin|trash)|kutusunu bosalt|factory reset)\b",
    )
});
static PAY: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\b(?:pay|buy|purchase|checkout|check out|donate|subscribe|transfer|havale|eft|ode|satin al|abone ol|bagis yap|order now|place (?:your )?order|(?:complete|confirm) (?:order|purchase|payment)|odeme(?:yi)? (?:yap|tamamla|onayla|gonder)|siparis(?:i|imi)? (?:ver|tamamla|onayla)|para (?:gonder|cek|yatir))\b",
    )
});
/// Fields whose Enter searches or navigates.
static SEARCH_FIELD: LazyLock<Regex> =
    LazyLock::new(|| regex(r"\b(?:search|find|filter|ara|arama|aratin|bul|filtrele|filtre)\b"));
/// Names that say a field sends what is typed, or runs it.
static MESSAGE_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\b(?:message|chat|reply|comment|compose|post|tweet|prompt|ask|send|caption|mesaj|mesaji|mesajinizi|sohbet|yanit|yanitla|yorum|gonder|gonderi|sor)\b",
    )
});
static FILE_NAME_FIELD: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^(?:file name|dosya adi|folder|klasor):?$"));
static TERMINAL_NAME: LazyLock<Regex> =
    LazyLock::new(|| regex(r"\b(?:terminal|console|konsol|powershell|pwsh|bash|komut istemi)\b"));

/// Programs where Enter in the document starts a new line or moves to the next cell.
const DOCUMENT_APPS: [&str; 11] = [
    "notepad.exe",
    "notepad++.exe",
    "wordpad.exe",
    "winword.exe",
    "excel.exe",
    "powerpnt.exe",
    "onenote.exe",
    "soffice.bin",
    "swriter.exe",
    "scalc.exe",
    "sublime_text.exe",
];

/// Lowercases `text` and folds the Turkish letters to ASCII, so `SİL`, `Sil` and `sil`, or
/// `KALDIR` and `kaldır`, compare equal. Invisible direction marks are dropped.
pub(crate) fn fold(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .flat_map(char::to_lowercase)
        .filter(|c| *c != '\u{307}')
        .map(|c| match c {
            'ı' => 'i',
            'ö' => 'o',
            'ü' => 'u',
            'ş' => 's',
            'ç' => 'c',
            'ğ' => 'g',
            '’' => '\'',
            other => other,
        })
        .collect()
}

/// `SendButton` → `Send Button`, so an unnamed control can be judged by its automation id.
fn split_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len() + 4);
    let mut lower = false;
    for c in id.chars() {
        if c.is_uppercase() && lower {
            out.push(' ');
        }
        lower = c.is_lowercase();
        out.push(if c == '_' || c == '-' || c == '.' {
            ' '
        } else {
            c
        });
    }
    out
}

/// The folded name of a control, or its automation id when it has no name.
fn label(node: &UiNode) -> String {
    let name = fold(node.name.trim());
    if name.is_empty() {
        fold(&split_id(node.automation_id.trim()))
    } else {
        name
    }
}

/// Controls a person presses. Other types only count when their whole name is a command.
pub(crate) fn is_pressable(control_type: &str) -> bool {
    matches!(
        control_type,
        "button" | "splitbutton" | "menuitem" | "hyperlink"
    )
}

/// Whether pressing `node` sends, deletes or pays, judged by its name.
fn pressed(node: &UiNode) -> Option<Verdict> {
    let name = label(node);
    let words = name.split_whitespace().count();
    let limit = match node.control_type.as_str() {
        "hyperlink" => LINK_WORDS,
        kind if is_pressable(kind) => NAME_WORDS,
        // Text, list entries, custom controls: the name must be the command itself.
        _ => 2,
    };
    if words == 0 || words > limit {
        return None;
    }
    let whole = |re: &Regex| {
        re.find(&name)
            .is_some_and(|m| is_pressable(&node.control_type) || m.len() == name.len())
    };
    if whole(&PAY) {
        return Some(Verdict::confirm("payment or order", "builtin:pay"));
    }
    if whole(&DELETE) {
        return Some(Verdict::confirm(
            "deletes or discards data",
            "builtin:delete",
        ));
    }
    if whole(&SEND) && !NOT_SEND.is_match(&name) {
        return Some(Verdict::confirm(
            "sends, submits or publishes",
            "builtin:send",
        ));
    }
    None
}

fn is_document_app(process: &str) -> bool {
    DOCUMENT_APPS
        .iter()
        .any(|app| app.eq_ignore_ascii_case(process))
}

/// Whether Enter in the focused element may send or submit something.
fn enter_may_submit(focus: Option<&UiNode>, process: &str) -> Option<Verdict> {
    let ask = |reason: &str| Some(Verdict::confirm(reason, "builtin:enter"));
    let Some(node) = focus else {
        // The Start menu runs its best match; what may be typed there is a hard rule. A
        // document program has no field that sends.
        return if is_launcher(process) || is_document_app(process) {
            None
        } else {
            ask("Enter goes to an unknown element and may send or submit")
        };
    };
    match node.control_type.as_str() {
        // Pressing these is judged by their name.
        "button" | "splitbutton" | "checkbox" | "radiobutton" | "hyperlink" | "menuitem"
        | "tabitem" | "listitem" | "treeitem" | "dataitem" | "list" | "tree" | "table"
        | "datagrid" | "headeritem" | "slider" => return None,
        _ => {}
    }
    let name = label(node);
    let writes = MESSAGE_FIELD.is_match(&name) || TERMINAL_NAME.is_match(&name);
    if !writes {
        let single_line = matches!(node.control_type.as_str(), "edit" | "combobox");
        if is_document_app(process)
            || is_launcher(process)
            || (single_line
                && (process.eq_ignore_ascii_case("explorer.exe")
                    || SEARCH_FIELD.is_match(&name)
                    || FILE_NAME_FIELD.is_match(&name)
                    || crate::url::is_address_field(node)))
        {
            return None;
        }
    }
    ask("Enter in this field may send or submit")
}

/// The keys an action presses together, including keys held down earlier.
fn chord(action: &Action, held: &[Key]) -> Vec<Key> {
    let pressed: &[Key] = match action {
        Action::Keys { chord } => chord,
        Action::Hold { key } => std::slice::from_ref(key),
        _ => return Vec::new(),
    };
    let mut all: Vec<Key> = held.iter().filter(|k| k.is_modifier()).copied().collect();
    all.extend(pressed.iter().copied().filter(|k| !held.contains(k)));
    all
}

/// Everything the built-in rules look at.
pub(crate) struct Moment<'a> {
    pub action: &'a Action,
    /// The element the action presses, if any.
    pub target: Option<&'a UiNode>,
    /// The element with the keyboard focus, if known.
    pub focus: Option<&'a UiNode>,
    /// Process of the window that receives the action.
    pub process: &'a str,
    /// Keys held down by earlier `hold` actions.
    pub held: &'a [Key],
}

/// The built-in confirmation for this moment, if one applies.
pub(crate) fn check(moment: &Moment<'_>) -> Option<Verdict> {
    let Moment {
        action,
        target,
        focus,
        process,
        held,
    } = moment;
    let keys = chord(action, held);
    let has = |key: Key| keys.contains(&key);
    if has(Key::Enter) && (has(Key::Ctrl) || has(Key::Win)) && !is_document_app(process) {
        return Some(Verdict::confirm(
            "Ctrl+Enter sends in many apps",
            "builtin:send-keys",
        ));
    }
    if has(Key::Alt)
        && has(Key::Char('s'))
        && ["outlook.exe", "olk.exe"]
            .iter()
            .any(|app| app.eq_ignore_ascii_case(process))
    {
        return Some(Verdict::confirm(
            "Alt+S sends in Outlook",
            "builtin:send-keys",
        ));
    }
    let presses = match action {
        Action::Click { button, .. } => *button == MouseButton::Left,
        Action::Invoke { .. }
        | Action::Toggle { .. }
        | Action::Keys { .. }
        | Action::Hold { .. } => true,
        _ => false,
    };
    if presses && let Some(verdict) = target.and_then(pressed) {
        return Some(verdict);
    }
    if keys == [Key::Enter] {
        return enter_may_submit(*focus, process);
    }
    if let Action::Type { text } = action
        && text.contains('\n')
    {
        // Tab moves the focus in the middle of the text, so a later Enter lands elsewhere.
        let moved = text.trim_end_matches('\n').contains('\t') && !is_document_app(process);
        return enter_may_submit(if moved { None } else { *focus }, process);
    }
    if let Action::Open { target } = action
        && is_program_file(target)
    {
        return Some(Verdict::confirm(
            "runs a program file",
            "builtin:open-program",
        ));
    }
    None
}

/// A path to a program or installer, as opposed to an app name such as `notepad`.
fn is_program_file(target: &str) -> bool {
    let target = target.trim().trim_matches('"');
    let Some(extension) = std::path::Path::new(target).extension() else {
        return false;
    };
    let is = |ext: &str| extension.eq_ignore_ascii_case(ext);
    ["msi", "msix", "appx", "appinstaller"].into_iter().any(is)
        || (is("exe") && target.contains(['\\', '/']))
}

/// Typing may reach a password: the focused element is one, or the focus is not known (or
/// moves during the text) while the window has a password field.
pub(crate) fn may_type_password(
    action: &Action,
    focus: Option<&UiNode>,
    tree: Option<&UiTree>,
) -> bool {
    let Action::Type { text } = action else {
        return false;
    };
    let window_has_one = || tree.is_some_and(|tree| tree.nodes.iter().any(is_password_field));
    match focus {
        Some(node) => is_password_field(node) || (text.contains('\t') && window_has_one()),
        None => window_has_one(),
    }
}

/// A field that takes a password. Elements that merely fail to report the property are also
/// marked as protected in a snapshot, but nobody can type a password into them.
fn is_password_field(node: &UiNode) -> bool {
    node.is_password && (node.control_type == "edit" || node.patterns.contains(&Pattern::Set))
}

/// The focused element is a terminal inside another program (an editor's terminal panel).
pub(crate) fn is_embedded_terminal(focus: Option<&UiNode>) -> bool {
    focus.is_some_and(|node| {
        matches!(
            node.control_type.as_str(),
            "edit" | "document" | "custom" | "group" | "pane"
        ) && TERMINAL_NAME.is_match(&label(node))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use skynet_core::ir::ElRef;

    fn node(kind: &str, name: &str) -> UiNode {
        UiNode::new(ElRef::new(1).unwrap(), kind, name)
    }

    fn rule(kind: &str, name: &str) -> Option<String> {
        pressed(&node(kind, name)).and_then(|v| v.rule_id)
    }

    #[test]
    fn folding_makes_turkish_case_variants_equal() {
        assert_eq!(fold("SİL"), "sil");
        assert_eq!(fold("KALDIR"), fold("kaldır"));
        assert_eq!(
            fold("Gönder \u{202a}(Ctrl-Enter)\u{202c}"),
            "gonder (ctrl-enter)"
        );
    }

    #[test]
    fn command_names_are_recognized_in_both_languages() {
        for name in [
            "Send",
            "Send (Ctrl+Enter)",
            "Gönder \u{202a}(Ctrl-Enter)\u{202c}",
            "Mesajı gönder",
            "Send now",
            "GÖNDER",
            "Submit",
            "Post",
            "Paylaş",
            "Onayla",
        ] {
            assert_eq!(
                rule("button", name).as_deref(),
                Some("builtin:send"),
                "{name}"
            );
        }
        for name in [
            "SİL",
            "KALDIR",
            "Dosyayı sil",
            "Delete draft",
            "Kaydetme",
            "Don’t save",
        ] {
            assert_eq!(
                rule("button", name).as_deref(),
                Some("builtin:delete"),
                "{name}"
            );
        }
        for name in [
            "SATIN AL",
            "Buy now",
            "Ödemeyi tamamla",
            "Havale yap",
            "Siparişi onayla",
        ] {
            assert_eq!(
                rule("button", name).as_deref(),
                Some("builtin:pay"),
                "{name}"
            );
        }
    }

    #[test]
    fn harmless_names_do_not_ask() {
        for name in [
            "Save",
            "Kaydet",
            "Silver theme",
            "Gönderilen öğeler",
            "Sent items",
            "Forward",
            "Send to back",
            "En alta gönder",
            "Siparişlerim",
            "Payment history",
            "New post",
            "Silindir",
        ] {
            assert_eq!(rule("button", name), None, "{name}");
        }
        // Content that merely mentions a command.
        assert_eq!(
            rule(
                "hyperlink",
                "How to send money abroad without paying high fees"
            ),
            None
        );
        assert_eq!(rule("listitem", "Delete old invoices tomorrow"), None);
        assert_eq!(rule("listitem", "Sil").as_deref(), Some("builtin:delete"));
    }

    #[test]
    fn unnamed_controls_are_judged_by_their_id() {
        let mut send = node("button", "");
        send.automation_id = "SendButton".to_owned();
        assert_eq!(
            pressed(&send).unwrap().rule_id.as_deref(),
            Some("builtin:send")
        );
    }

    #[test]
    fn enter_asks_where_it_may_send_and_not_where_it_searches_or_writes() {
        let asks = |kind: &str, name: &str, process: &str| {
            enter_may_submit(Some(&node(kind, name)), process).is_some()
        };
        assert!(asks("edit", "Bir mesaj yazın", "WhatsApp.exe"));
        assert!(asks("document", "Reply", "chrome.exe"));
        assert!(asks("edit", "Email", "chrome.exe"));
        assert!(asks("edit", "Terminal 1, powershell", "Code.exe"));
        assert!(enter_may_submit(None, "chrome.exe").is_some());
        assert!(enter_may_submit(None, "notepad.exe").is_none());
        assert!(!asks("edit", "Address and search bar", "chrome.exe"));
        assert!(!asks("combobox", "Ara", "chrome.exe"));
        assert!(!asks("document", "Metin Düzenleyici", "notepad.exe"));
        assert!(!asks("edit", "Dosya adı:", "mspaint.exe"));
        assert!(!asks("edit", "Yeni klasör", "explorer.exe"));
        assert!(!asks("listitem", "Belgeler", "explorer.exe"));
        // A search field that belongs to a chat still searches; a field that says both asks.
        assert!(asks("edit", "Search or ask", "chrome.exe"));
    }

    #[test]
    fn program_files_ask_but_app_names_do_not() {
        for path in [r"C:\x\setup.exe", r#""C:\x\a.exe""#, "tool.msi"] {
            assert!(is_program_file(path), "{path}");
        }
        for name in [
            "notepad",
            "calc.exe",
            "https://example.com/a",
            r"C:\x\a.txt",
        ] {
            assert!(!is_program_file(name), "{name}");
        }
    }
}

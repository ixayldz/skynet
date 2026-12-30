//! Tier 0 reflex grammar (`docs/07-BRAIN.md` §2): short, deterministic Turkish/English
//! commands that map straight to actions without a model call.
//!
//! The matcher is strict on purpose: anything that looks like a real task ("arama
//! kutusuna kedi yaz", "dosyayı aç") goes to the planner instead of being guessed here.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use skynet_core::ir::{Action, MouseButton, Point};

/// Default scroll amount in wheel notches.
pub const DEFAULT_SCROLL: i32 = 5;
/// "biraz" / "a bit".
const SMALL_SCROLL: i32 = 3;
/// "tekrar" / "again" repeats the last scroll within this window.
pub const REPEAT_WINDOW: Duration = Duration::from_secs(15);
/// Longest unquoted text `yaz …` / `type …` accepts.
const MAX_UNQUOTED_WORDS: usize = 5;

/// What a reflex command asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reflex {
    /// Run these actions (through the safety gate).
    Actions(Vec<Action>),
    /// Click at the pointer (`count` clicks with `button`); the caller maps the pointer
    /// into frame pixels.
    ClickAtPointer {
        /// Button.
        button: MouseButton,
        /// 1 or 2.
        count: u8,
    },
    /// Stop everything (same as Esc×2).
    Kill,
}

/// The first step of a request that is still being spoken, when it can start at once: opening
/// a known program or scrolling, and only when the words after it show that this step was
/// said completely ("not defterini aç ve …"; "açma" would not match). Anything that types,
/// presses, sends, deletes or opens a file or page waits for the final words.
/// Returns the words of the step and its action.
#[must_use]
pub fn early_step(partial: &str) -> Option<(String, Action)> {
    let words: Vec<&str> = partial.split_whitespace().collect();
    let end = words.iter().enumerate().find_map(|(i, word)| {
        let joins = ["ve", "sonra", "ardından", "and", "then"];
        if joins.contains(&normalize(word).as_str()) {
            return Some(i);
        }
        // A mark at the very end only says that the recording ended there.
        (word.ends_with([',', '.', ';']) && i + 1 < words.len()).then_some(i + 1)
    })?;
    let clause = words[..end].join(" ");
    let Some(Reflex::Actions(actions)) = ReflexGrammar::new().match_text(&clause, Instant::now())
    else {
        return None;
    };
    let [action] = actions.as_slice() else {
        return None;
    };
    let harmless = match action {
        Action::Open { target } => !looks_like_location(target),
        Action::Scroll { .. } => true,
        _ => false,
    };
    harmless.then(|| (clause, action.clone()))
}

/// Matches reflex commands and remembers the last scroll for "again".
#[derive(Debug, Default, Clone)]
pub struct ReflexGrammar {
    last_scroll: Option<(i32, i32, Instant)>,
}

/// Lowercase with Turkish dotted/dotless I handled and trailing punctuation removed.
fn normalize(text: &str) -> String {
    let lower: String = text
        .trim()
        .chars()
        .flat_map(|c| match c {
            'I' => vec!['ı'],
            'İ' => vec!['i'],
            c => c.to_lowercase().collect(),
        })
        .collect();
    lower
        .trim_end_matches(['.', '!', '?', ',', '…'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn number(word: &str) -> Option<i32> {
    if let Ok(n) = word.parse::<i32>() {
        return (1..=50).contains(&n).then_some(n);
    }
    let n = match word {
        "bir" | "one" => 1,
        "iki" | "two" => 2,
        "üç" | "three" => 3,
        "dört" | "four" => 4,
        "beş" | "five" => 5,
        "altı" | "six" => 6,
        "yedi" | "seven" => 7,
        "sekiz" | "eight" => 8,
        "dokuz" | "nine" => 9,
        "on" | "ten" => 10,
        _ => return None,
    };
    Some(n)
}

/// Known apps for `<app> aç` / `open <app>` (spoken name → what `open` gets).
fn known_app(name: &str) -> Option<&'static str> {
    let app = match name {
        "not defteri" | "not defterini" | "notepad" => "notepad",
        "hesap makinesi" | "hesap makinesini" | "calculator" | "calc" => "calc",
        "paint" | "paint'i" => "mspaint",
        "dosya gezgini" | "dosya gezginini" | "explorer" | "file explorer" => "explorer",
        "ayarlar" | "ayarları" | "settings" => "ms-settings:",
        "görev yöneticisi" | "görev yöneticisini" | "task manager" => "taskmgr",
        "chrome" | "chrome'u" => "chrome",
        "edge" | "edge'i" => "msedge",
        "firefox" | "firefox'u" => "firefox",
        "word" | "word'ü" => "winword",
        "excel" | "excel'i" => "excel",
        "spotify" | "spotify'ı" => "spotify",
        _ => return None,
    };
    Some(app)
}

/// A path or URL that `open` can take as is.
fn looks_like_location(text: &str) -> bool {
    text.starts_with("http://")
        || text.starts_with("https://")
        || text.starts_with("www.")
        || text.contains(":\\")
        || std::path::Path::new(text)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

/// Spoken key names → IR chord tokens.
fn chord_tokens(text: &str) -> String {
    text.split(['+', ' '])
        .filter(|t| !t.is_empty())
        .map(|token| match token {
            "kontrol" | "control" => "ctrl",
            "giriş" | "enter'a" | "entera" => "enter",
            "sekme" => "tab",
            "boşluk" => "space",
            "sil" => "delete",
            "geri" => "backspace",
            "çıkış" => "esc",
            other => other,
        })
        .collect::<Vec<_>>()
        .join("+")
}

static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)^(?:yaz|type|write)\s+["“](.+)["”]$|^["“](.+)["”]\s+yaz$"#)
        .unwrap_or_else(|_| unreachable!("invariant: constant regex"))
});

static SCROLL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(biraz) )?(aşağı|yukarı|sağa|sola) (?:(biraz) )?kaydır(?: (\w+))?$|^scroll (down|up|left|right)(?: (a bit|\w+))?$|^(?:(\w+) )?(aşağı|yukarı) kaydır$",
    )
    .unwrap_or_else(|_| unreachable!("invariant: constant regex"))
});

impl ReflexGrammar {
    /// Compiles the patterns now so the first spoken command pays no compile cost.
    pub fn warm() {
        LazyLock::force(&QUOTED);
        LazyLock::force(&SCROLL);
    }

    /// A grammar with no history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Matches `text` (a final transcript or typed command); `None` means "ask the planner".
    pub fn match_text(&mut self, text: &str, now: Instant) -> Option<Reflex> {
        let raw = text.trim();
        if let Some(caps) = QUOTED.captures(raw) {
            let inner = caps.get(1).or_else(|| caps.get(2))?;
            return Some(Reflex::Actions(vec![Action::Type {
                text: inner.as_str().to_owned(),
            }]));
        }
        let text = normalize(raw);
        let keys = |chord: &str| -> Option<Reflex> {
            let line = format!("keys {chord}");
            match skynet_ir::parse_line(1, &line) {
                Ok(Some(action)) => Some(Reflex::Actions(vec![action])),
                _ => None,
            }
        };
        match text.as_str() {
            "sonraki sekme" | "next tab" => return keys("ctrl+tab"),
            "önceki sekme" | "previous tab" => return keys("ctrl+shift+tab"),
            "yeni sekme" | "new tab" => return keys("ctrl+t"),
            "sekmeyi kapat" | "close tab" => return keys("ctrl+w"),
            "yakınlaştır" | "zoom in" => return keys("ctrl+="),
            "uzaklaştır" | "zoom out" => return keys("ctrl+-"),
            "geri" | "geri git" | "go back" | "back" => return keys("alt+left"),
            "ileri" | "ileri git" | "go forward" | "forward" => return keys("alt+right"),
            "kopyala" | "copy" => return keys("ctrl+c"),
            "yapıştır" | "paste" => return keys("ctrl+v"),
            "kes" | "cut" => return keys("ctrl+x"),
            "geri al" | "undo" => return keys("ctrl+z"),
            "yinele" | "redo" => return keys("ctrl+y"),
            "tümünü seç" | "hepsini seç" | "select all" => return keys("ctrl+a"),
            "kaydet" | "save" => return keys("ctrl+s"),
            "tıkla" | "click" => {
                return Some(Reflex::ClickAtPointer {
                    button: MouseButton::Left,
                    count: 1,
                });
            }
            "çift tıkla" | "double click" => {
                return Some(Reflex::ClickAtPointer {
                    button: MouseButton::Left,
                    count: 2,
                });
            }
            "sağ tıkla" | "right click" => {
                return Some(Reflex::ClickAtPointer {
                    button: MouseButton::Right,
                    count: 1,
                });
            }
            "dur" | "durdur" | "stop" => return Some(Reflex::Kill),
            "tekrar" | "yine" | "again" => return self.repeat(1.0, now),
            "biraz daha" | "a little more" | "a bit more" => return self.repeat(0.5, now),
            _ => {}
        }
        if let Some(chord) = text
            .strip_prefix("bas ")
            .or_else(|| text.strip_prefix("press "))
            .or_else(|| text.strip_suffix(" tuşuna bas"))
            .or_else(|| text.strip_suffix(" bas"))
        {
            return keys(&chord_tokens(chord));
        }
        if let Some(found) = self.scroll(&text, now) {
            return Some(found);
        }
        if let Some(app) = text
            .strip_suffix(" aç")
            .or_else(|| text.strip_prefix("open "))
            .or_else(|| text.strip_prefix("start "))
        {
            let target = known_app(app)
                .map(str::to_owned)
                .or_else(|| looks_like_location(app).then(|| app.to_owned()))?;
            return Some(Reflex::Actions(vec![Action::Open { target }]));
        }
        // Unquoted text only with the verb first and no second step ("… ve …").
        if let Some(rest) = raw
            .strip_prefix("yaz ")
            .or_else(|| raw.strip_prefix("Yaz "))
            .or_else(|| raw.strip_prefix("type "))
            .or_else(|| raw.strip_prefix("Type "))
        {
            let words: Vec<&str> = rest.split_whitespace().collect();
            let joins = ["ve", "sonra", "and", "then"];
            if !words.is_empty()
                && words.len() <= MAX_UNQUOTED_WORDS
                && !words
                    .iter()
                    .any(|w| joins.contains(&w.to_lowercase().as_str()))
            {
                return Some(Reflex::Actions(vec![Action::Type {
                    text: rest.trim().to_owned(),
                }]));
            }
        }
        None
    }

    fn scroll(&mut self, text: &str, now: Instant) -> Option<Reflex> {
        let caps = SCROLL.captures(text)?;
        let small = caps.get(1).is_some() || caps.get(3).is_some();
        let (direction, amount_word) = if let Some(dir) = caps.get(2) {
            (dir.as_str(), caps.get(4).map(|m| m.as_str()))
        } else if let Some(dir) = caps.get(5) {
            (dir.as_str(), caps.get(6).map(|m| m.as_str()))
        } else {
            (caps.get(8)?.as_str(), caps.get(7).map(|m| m.as_str()))
        };
        let amount = match amount_word {
            Some("a bit" | "biraz") => SMALL_SCROLL,
            Some(word) => number(word)?,
            None if small => SMALL_SCROLL,
            None => DEFAULT_SCROLL,
        };
        let (dx, dy) = match direction {
            "aşağı" | "down" => (0, -amount),
            "yukarı" | "up" => (0, amount),
            "sağa" | "right" => (amount, 0),
            _ => (-amount, 0),
        };
        self.last_scroll = Some((dx, dy, now));
        Some(Reflex::Actions(vec![Action::Scroll { at: None, dx, dy }]))
    }

    fn repeat(&mut self, scale: f32, now: Instant) -> Option<Reflex> {
        let (dx, dy, at) = self.last_scroll?;
        if now.saturating_duration_since(at) > REPEAT_WINDOW {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let scaled = |v: i32| {
            if v == 0 {
                0
            } else {
                ((v as f32 * scale).round() as i32).signum()
                    * ((v as f32 * scale).round() as i32).abs().max(1)
            }
        };
        let (dx, dy) = (scaled(dx), scaled(dy));
        self.last_scroll = Some((dx, dy, now));
        Some(Reflex::Actions(vec![Action::Scroll { at: None, dx, dy }]))
    }
}

/// A pointer click in frame pixels (for [`Reflex::ClickAtPointer`]).
#[must_use]
pub const fn click_at(point: Point, button: MouseButton, count: u8) -> Action {
    Action::Click {
        at: point,
        button,
        count,
    }
}

#[cfg(test)]
mod tests {
    use skynet_core::ir::Key;

    use super::*;

    fn actions(grammar: &mut ReflexGrammar, text: &str) -> Vec<Action> {
        match grammar.match_text(text, Instant::now()) {
            Some(Reflex::Actions(actions)) => actions,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn chord(grammar: &mut ReflexGrammar, text: &str) -> Vec<Key> {
        match actions(grammar, text).as_slice() {
            [Action::Keys { chord }] => chord.clone(),
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn only_complete_harmless_steps_start_while_the_user_speaks() {
        let step = |text: &str| early_step(text).map(|(words, action)| (words, action.op()));
        assert_eq!(
            step("Not defterini aç ve merhaba"),
            Some(("Not defterini aç".to_owned(), "open"))
        );
        assert_eq!(
            step("Open Chrome, then go"),
            Some(("Open Chrome,".to_owned(), "open"))
        );
        assert_eq!(
            step("Aşağı kaydır sonra"),
            Some(("Aşağı kaydır".to_owned(), "scroll"))
        );
        for wait in [
            "Not defterini aç",
            "Not defterini aç.",
            "Not defterini açma ve bekle",
            "https://example.com aç ve oku",
            "C:\\a.exe aç ve bekle",
            "tıkla ve bekle",
            "yaz merhaba, sonra gönder",
            "kaydet ve kapat",
            "raporu sil ve kapat",
            "ve",
            "",
        ] {
            assert_eq!(step(wait), None, "{wait}");
        }
    }

    #[test]
    fn scrolling_in_both_languages_with_amounts() {
        let mut g = ReflexGrammar::new();
        let scroll = |dx, dy| vec![Action::Scroll { at: None, dx, dy }];
        assert_eq!(actions(&mut g, "Aşağı kaydır"), scroll(0, -5));
        assert_eq!(actions(&mut g, "aşağı kaydır 10"), scroll(0, -10));
        assert_eq!(actions(&mut g, "biraz aşağı kaydır"), scroll(0, -3));
        assert_eq!(actions(&mut g, "üç aşağı kaydır"), scroll(0, -3));
        assert_eq!(actions(&mut g, "yukarı kaydır."), scroll(0, 5));
        assert_eq!(actions(&mut g, "scroll down"), scroll(0, -5));
        assert_eq!(actions(&mut g, "Scroll up a bit"), scroll(0, 3));
        assert_eq!(actions(&mut g, "scroll right 2"), scroll(2, 0));
        assert_eq!(g.match_text("aşağı kaydır çok", Instant::now()), None);
    }

    #[test]
    fn again_repeats_the_last_scroll_within_fifteen_seconds() {
        let mut g = ReflexGrammar::new();
        let t0 = Instant::now();
        assert_eq!(g.match_text("tekrar", t0), None, "nothing to repeat yet");
        g.match_text("aşağı kaydır 6", t0);
        assert_eq!(
            g.match_text("biraz daha", t0 + Duration::from_secs(2)),
            Some(Reflex::Actions(vec![Action::Scroll {
                at: None,
                dx: 0,
                dy: -3
            }]))
        );
        assert_eq!(
            g.match_text("again", t0 + Duration::from_secs(3)),
            Some(Reflex::Actions(vec![Action::Scroll {
                at: None,
                dx: 0,
                dy: -3
            }]))
        );
        assert_eq!(g.match_text("tekrar", t0 + Duration::from_secs(30)), None);
    }

    #[test]
    fn keyboard_shortcuts() {
        let mut g = ReflexGrammar::new();
        assert_eq!(chord(&mut g, "sonraki sekme"), [Key::Ctrl, Key::Tab]);
        assert_eq!(chord(&mut g, "New tab"), [Key::Ctrl, Key::Char('t')]);
        assert_eq!(chord(&mut g, "sekmeyi kapat"), [Key::Ctrl, Key::Char('w')]);
        assert_eq!(chord(&mut g, "geri al"), [Key::Ctrl, Key::Char('z')]);
        assert_eq!(chord(&mut g, "geri"), [Key::Alt, Key::Left]);
        assert_eq!(chord(&mut g, "kopyala"), [Key::Ctrl, Key::Char('c')]);
        assert_eq!(chord(&mut g, "bas ctrl+s"), [Key::Ctrl, Key::Char('s')]);
        assert_eq!(chord(&mut g, "press enter"), [Key::Enter]);
        assert_eq!(chord(&mut g, "kontrol s bas"), [Key::Ctrl, Key::Char('s')]);
        assert_eq!(chord(&mut g, "enter tuşuna bas"), [Key::Enter]);
        assert_eq!(
            g.match_text("bas şuraya", Instant::now()),
            None,
            "not a key"
        );
    }

    #[test]
    fn typing_needs_quotes_or_a_short_verb_first_text() {
        let mut g = ReflexGrammar::new();
        let typed = |t: &str| vec![Action::Type { text: t.to_owned() }];
        assert_eq!(
            actions(&mut g, r#"yaz "Merhaba Dünya""#),
            typed("Merhaba Dünya")
        );
        assert_eq!(
            actions(&mut g, r#"type "Hello, World""#),
            typed("Hello, World")
        );
        assert_eq!(actions(&mut g, "yaz merhaba"), typed("merhaba"));
        assert_eq!(actions(&mut g, "Type hello there"), typed("hello there"));
        for task in [
            "arama kutusuna kedi yaz",
            "kedi yaz ve search'e bas",
            "yaz kedi ve ara",
            "yaz bu çok uzun bir cümle olmalı değil mi",
        ] {
            assert_eq!(
                g.match_text(task, Instant::now()),
                None,
                "{task} goes to the planner"
            );
        }
    }

    #[test]
    fn open_only_known_apps_or_locations() {
        let mut g = ReflexGrammar::new();
        let open = |t: &str| {
            vec![Action::Open {
                target: t.to_owned(),
            }]
        };
        assert_eq!(actions(&mut g, "Not defterini aç"), open("notepad"));
        assert_eq!(actions(&mut g, "hesap makinesini aç"), open("calc"));
        assert_eq!(actions(&mut g, "open chrome"), open("chrome"));
        assert_eq!(
            actions(&mut g, "open https://example.com"),
            open("https://example.com")
        );
        assert_eq!(g.match_text("dosyayı aç", Instant::now()), None);
        assert_eq!(
            g.match_text("open the report from yesterday", Instant::now()),
            None
        );
    }

    #[test]
    fn clicks_and_stop() {
        let mut g = ReflexGrammar::new();
        let now = Instant::now();
        assert_eq!(
            g.match_text("Tıkla", now),
            Some(Reflex::ClickAtPointer {
                button: MouseButton::Left,
                count: 1
            })
        );
        assert_eq!(
            g.match_text("çift tıkla", now),
            Some(Reflex::ClickAtPointer {
                button: MouseButton::Left,
                count: 2
            })
        );
        assert_eq!(
            g.match_text("right click", now),
            Some(Reflex::ClickAtPointer {
                button: MouseButton::Right,
                count: 1
            })
        );
        assert_eq!(g.match_text("Dur!", now), Some(Reflex::Kill));
        assert_eq!(g.match_text("STOP", now), Some(Reflex::Kill));
    }

    #[test]
    fn everything_else_goes_to_the_planner() {
        let mut g = ReflexGrammar::new();
        for text in [
            "Ali'ye e-posta gönder",
            "send the report to my manager",
            "Arama kutusuna kedi yaz ve Search'e bas",
            "",
            "kaydır",
        ] {
            assert_eq!(g.match_text(text, Instant::now()), None, "{text}");
        }
    }

    #[test]
    fn matching_is_fast() {
        let mut g = ReflexGrammar::new();
        let _ = g.match_text("warm up the regexes", Instant::now());
        let started = Instant::now();
        for _ in 0..1_000 {
            let _ = g.match_text("aşağı kaydır 3", Instant::now());
            let _ = g.match_text("Arama kutusuna kedi yaz ve Search'e bas", Instant::now());
        }
        let per_match = started.elapsed() / 2_000;
        assert!(per_match < Duration::from_millis(1), "{per_match:?}");
    }
}

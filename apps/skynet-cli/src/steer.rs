//! What a sentence means while a task runs. Only two things are decided by fixed words:
//! giving the task up, and setting it aside or replacing it. Everything else goes to the
//! running planner as it was said, because only it knows what "the other one" is.
//! No partial transcripts.

/// Lowercase words without punctuation.
fn words(text: &str) -> Vec<String> {
    text.replace('İ', "i")
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The whole sentence only gives the running task up ("boş ver", "never mind"). The
/// session goes on; "dur" and "stop" still stop everything.
pub(crate) fn gives_up(text: &str) -> bool {
    matches!(
        words(text).join(" ").as_str(),
        "vazgeç"
            | "vazgeçtim"
            | "tamam vazgeçtim"
            | "yok vazgeçtim"
            | "boşver"
            | "boş ver"
            | "bırak"
            | "bunu bırak"
            | "iptal"
            | "iptal et"
            | "bunu iptal et"
            | "görevi iptal et"
            | "cancel"
            | "cancel it"
            | "cancel that"
            | "cancel the task"
            | "never mind"
            | "nevermind"
            | "forget it"
    )
}

/// Sounds like an objection to what is happening. In a room with other people, only such a
/// sentence may change a running task without Skynet's name.
pub(crate) fn objects(text: &str) -> bool {
    let words = words(text);
    let starts = |phrase: &[&str]| {
        words.len() > phrase.len() && words.iter().zip(phrase).all(|(word, want)| word == want)
    };
    gives_up(text)
        || parse(text).is_some()
        || [
            &["yok"][..],
            &["hayır"],
            &["dur"],
            &["bekle"],
            &["öyle", "değil"],
            &["o", "değil"],
            &["onu", "değil"],
            &["geri", "al"],
            &["yanlış"],
            &["no"],
            &["wait"],
            &["not", "that"],
            &["undo"],
            &["wrong"],
        ]
        .iter()
        .any(|phrase| starts(phrase))
        || matches!(words.join(" ").as_str(), "geri al" | "undo" | "undo that")
}

/// Enough words to be a correction, not a badly heard "yes".
pub(crate) fn says_more(text: &str) -> bool {
    words(text).len() > 1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Replace,
    Interlude,
}

/// Do not interpret mentions of the phrases in quoted or dictated text.
pub(crate) fn parse(text: &str) -> Option<(Change, &str)> {
    let text = text.trim_start();
    for (prefix, change) in [
        ("düzeltme", Change::Replace),
        ("vazgeçtim", Change::Replace),
        ("bunun yerine", Change::Replace),
        ("actually", Change::Replace),
        ("instead", Change::Replace),
        ("correction", Change::Replace),
        ("araya al", Change::Interlude),
        ("bu arada", Change::Interlude),
        ("önce şunu yap", Change::Interlude),
        ("meanwhile", Change::Interlude),
        ("side task", Change::Interlude),
        ("pause and", Change::Interlude),
    ] {
        let split = text.char_indices().nth(prefix.chars().count());
        let Some((at, delimiter)) = split else {
            continue;
        };
        let separator = |c: char| c.is_whitespace() || matches!(c, ',' | ':' | '.' | '!' | '，');
        if !separator(delimiter) || text[..at].replace('İ', "i").to_lowercase() != prefix {
            continue;
        }
        let goal = text[at..].trim_start_matches(separator).trim_end();
        if !goal.chars().any(char::is_alphanumeric) {
            return None;
        }
        return Some((change, goal));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn giving_up_needs_the_whole_sentence() {
        for text in [
            "Vazgeçtim.",
            "boş ver",
            "İptal et!",
            "Never mind.",
            "cancel that",
        ] {
            assert!(gives_up(text), "{text}");
        }
        for text in [
            "iptal düğmesine bas",
            "vazgeçtim, Ada yaz",
            "dur",
            "cancel the meeting",
        ] {
            assert!(!gives_up(text), "{text}");
        }
    }

    #[test]
    fn objections_are_told_apart_from_room_talk() {
        for text in [
            "Yok, öbürü",
            "Dur, geri al",
            "geri al",
            "Öyle değil, daha büyük",
            "No, the other one",
            "Boş ver",
            "Bunun yerine Word aç",
        ] {
            assert!(objects(text), "{text}");
        }
        for text in [
            "akşama ne yiyoruz",
            "yok",
            "notlar nerede",
            "normal bir gün",
        ] {
            assert!(!objects(text), "{text}");
        }
        assert!(says_more("evet ama önce konuyu yaz") && !says_more("Evit."));
    }

    #[test]
    fn only_delimited_prefixes_change_a_running_task() {
        assert_eq!(
            parse("  Düzeltme, Ayşe yaz."),
            Some((Change::Replace, "Ayşe yaz."))
        );
        assert_eq!(
            parse("VAZGEÇTİM: Ada yaz"),
            Some((Change::Replace, "Ada yaz"))
        );
        assert_eq!(
            parse("Instead, open Word"),
            Some((Change::Replace, "open Word"))
        );
        assert_eq!(
            parse("Bu arada, saati söyle"),
            Some((Change::Interlude, "saati söyle"))
        );
        assert_eq!(
            parse("Meanwhile: Open Calculator"),
            Some((Change::Interlude, "Open Calculator"))
        );
        for other in [
            "düzeltmeler",
            "insteadOf",
            "write 'instead, send'",
            "vazgeçtim...",
            "meanwhile",
            "evet",
            "stop",
        ] {
            assert_eq!(parse(other), None);
        }
    }
}

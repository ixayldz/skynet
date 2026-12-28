//! Explicit changes of goal in a running spoken session. No partial transcripts.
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

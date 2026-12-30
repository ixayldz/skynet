//! Decides whether a sentence heard in a hands-free session was meant for Skynet. The
//! microphone also hears other people, calls and videos (`docs/06-SAFETY.md` §4): a new
//! conversation starts with the name, and only a "yes" with the name approves a step.

use std::time::{Duration, Instant};

use crate::confirm::parse_yes_no;

/// After Skynet answered, the next sentence needs no name for this long.
pub(crate) const OPEN_FOR: Duration = Duration::from_secs(30);

/// About how long `text` takes to speak; the open time starts after it.
pub(crate) fn reading_time(text: &str) -> Duration {
    let letters = u64::try_from(text.chars().count()).unwrap_or(u64::MAX);
    Duration::from_millis(letters.saturating_mul(75)).min(Duration::from_secs(120))
}

/// How speech recognition writes "Skynet" (measured with Turkish speech, 2026-12-22).
const NAMES: [&str; 5] = ["skynet", "skaynet", "iskaynet", "kaynet", "skynett"];
/// Words allowed before the name ("hey Skynet", "peki şimdi Skynet").
const BEFORE: usize = 2;

/// What the session is doing when a sentence arrives.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Now {
    /// A confirmation waits for yes or no.
    pub confirming: bool,
    /// The planner asked a question.
    pub asking: bool,
    /// A task runs.
    pub running: bool,
    /// The sentence is a stop command.
    pub stop: bool,
    /// The sentence objects to what is happening ("yok, öbürü").
    pub objects: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Meant for Skynet: handle it as if the talk key had been held.
    ForSkynet,
    /// Only the name was said.
    Called,
    /// A "yes" that could have come from anyone.
    YesNeedsName,
    Ignore,
}

pub(crate) struct Conversation {
    open_until: Instant,
    /// The current sentence began while the conversation was open.
    in_time: bool,
}

impl Conversation {
    /// The person just started the session, so the first sentence needs no name.
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            open_until: now + OPEN_FOR,
            in_time: false,
        }
    }

    /// Skynet answered or was called: the next sentence is likely for it.
    pub(crate) fn keep_open(&mut self, now: Instant) {
        self.open_until = now + OPEN_FOR;
    }

    /// Somebody starts to speak; `true` when Skynet expects it. `asked` is when it asked the
    /// question that is still open.
    pub(crate) fn speech_began(&mut self, now: Instant, asked: Option<Instant>) -> bool {
        self.in_time = now < self.open_until || asked.is_some_and(|at| now < at + OPEN_FOR);
        self.in_time
    }

    pub(crate) fn judge(&self, words: &Words, now: Now) -> Verdict {
        if now.confirming {
            return match parse_yes_no(&words.text) {
                Some(false) => Verdict::ForSkynet,
                Some(true) if words.named => Verdict::ForSkynet,
                Some(true) => Verdict::YesNeedsName,
                None if words.named => Verdict::ForSkynet,
                None => Verdict::Ignore,
            };
        }
        if now.stop && now.running {
            return Verdict::ForSkynet;
        }
        if words.named && words.text.is_empty() {
            return Verdict::Called;
        }
        let expected = words.named || (self.in_time && (now.asking || !now.running || now.objects));
        if expected {
            Verdict::ForSkynet
        } else {
            Verdict::Ignore
        }
    }
}

/// A sentence without the name.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Words {
    pub text: String,
    pub named: bool,
}

/// Takes the name off the start ("Hey Skynet, aç") or the end ("evet Skynet").
pub(crate) fn strip_name(sentence: &str) -> Words {
    let spaced = space_after_commas(sentence);
    let tokens: Vec<&str> = spaced.split_whitespace().collect();
    let plain = |token: &str| {
        token
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    };
    // The name may be written as two words ("Sky Net").
    let name_at = |at: usize| {
        let one = plain(tokens[at]);
        if NAMES.contains(&one.as_str()) {
            return Some(1);
        }
        let two = one + &plain(tokens.get(at + 1)?);
        (NAMES.contains(&two.as_str())).then_some(2)
    };
    let tidy = |words: &[&str]| {
        words
            .join(" ")
            .trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '。' | '，'))
            .to_owned()
    };
    for at in 0..tokens.len().min(BEFORE + 1) {
        if let Some(len) = name_at(at) {
            let after = tidy(&tokens[at + len..]);
            // "Evet Skynet" ends with the name; "hey Skynet" is only a call.
            let text = if after.is_empty() && at > 0 && !is_greeting(&plain(tokens[at - 1])) {
                tidy(&tokens[..at])
            } else {
                after
            };
            return Words { text, named: true };
        }
    }
    for len in [1, 2] {
        if let Some(at) = tokens.len().checked_sub(len)
            && name_at(at) == Some(len)
        {
            return Words {
                text: tidy(&tokens[..at]),
                named: true,
            };
        }
    }
    Words {
        text: sentence.trim().to_owned(),
        named: false,
    }
}

/// Recognition may write "SkyNet,not defterini aç". Numbers such as 3,5 stay together.
fn space_after_commas(sentence: &str) -> String {
    let mut out = String::with_capacity(sentence.len() + 4);
    let mut chars = sentence.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        let mark = matches!(c, ',' | '，' | '。' | '!' | '?' | ':');
        if mark && chars.peek().is_some_and(|next| next.is_alphabetic()) {
            out.push(' ');
        }
    }
    out
}

fn is_greeting(word: &str) -> bool {
    [
        "hey", "ey", "merhaba", "merhabas", "selam", "hi", "hello", "ok", "okay",
    ]
    .contains(&word)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stripped(sentence: &str) -> (String, bool) {
        let words = strip_name(sentence);
        (words.text, words.named)
    }

    #[test]
    fn the_name_is_found_as_recognition_writes_it() {
        for (heard, text) in [
            ("SkyNet not defterini aç.", "not defterini aç"),
            ("SkyNet,hayıR.", "hayıR"),
            ("SkyNet,not alanına Ayşe yaz.", "not alanına Ayşe yaz"),
            ("Sky Net。", ""),
            ("Evet, SkyNet.", "Evet"),
            ("Hey Skynet, sesi kıs", "sesi kıs"),
            ("Eis kaynet sesi kıs.", "sesi kıs"),
            ("Merhaba Skynet!", ""),
            ("Bir de bunu kaydet Skynet", "Bir de bunu kaydet"),
        ] {
            assert_eq!(stripped(heard), (text.to_owned(), true), "{heard}");
        }
        for heard in ["İnternet bağlantısını kontrol et.", "Suyu kaynat", ""] {
            assert!(!stripped(heard).1, "{heard}");
        }
    }

    #[test]
    fn a_stranger_cannot_start_or_approve_anything() {
        let start = Instant::now();
        let mut talk = Conversation::new(start);
        let judge = |talk: &Conversation, text: &str, now| talk.judge(&strip_name(text), now);
        let idle = Now::default();
        assert!(!talk.speech_began(start + OPEN_FOR, None));
        assert_eq!(judge(&talk, "Bütün dosyaları sil", idle), Verdict::Ignore);
        assert_eq!(judge(&talk, "Skynet notu aç", idle), Verdict::ForSkynet);
        assert_eq!(judge(&talk, "Skynet", idle), Verdict::Called);

        let confirming = Now {
            confirming: true,
            running: true,
            ..idle
        };
        // Even inside an open conversation.
        assert!(talk.speech_began(start, None));
        assert_eq!(judge(&talk, "Evet", confirming), Verdict::YesNeedsName);
        assert_eq!(judge(&talk, "Skynet evet", confirming), Verdict::ForSkynet);
        assert_eq!(judge(&talk, "Hayır", confirming), Verdict::ForSkynet);
        assert_eq!(judge(&talk, "Güzel film", confirming), Verdict::Ignore);
    }

    #[test]
    fn a_reply_opens_the_conversation_and_stop_always_works() {
        let start = Instant::now();
        let mut talk = Conversation::new(start);
        let later = start + Duration::from_secs(300);
        talk.keep_open(later);
        assert!(talk.speech_began(later + Duration::from_secs(29), None));
        let words = strip_name("Aynısını Mehmet için yap");
        assert_eq!(talk.judge(&words, Now::default()), Verdict::ForSkynet);
        assert!(!talk.speech_began(later + Duration::from_secs(31), None));
        assert_eq!(talk.judge(&words, Now::default()), Verdict::Ignore);
        let running = Now {
            running: true,
            stop: true,
            ..Now::default()
        };
        assert_eq!(talk.judge(&strip_name("dur"), running), Verdict::ForSkynet);
        let asking = Now {
            asking: true,
            running: true,
            ..Now::default()
        };
        let answer = strip_name("Zeynep");
        let asked = Some(later + Duration::from_secs(100));
        assert!(talk.speech_began(later + Duration::from_secs(120), asked));
        assert_eq!(talk.judge(&answer, asking), Verdict::ForSkynet);
        assert!(!talk.speech_began(later + Duration::from_secs(131), asked));
        assert_eq!(talk.judge(&answer, asking), Verdict::Ignore);
    }
}

//! Secret redaction for error and log lines.
//!
//! `redact()` scrubs anything that looks like an API key, bearer token or long
//! base64 blob so it can be safely logged, displayed or put into an error
//! (`docs/06-SAFETY.md` §6, `docs/04-MODEL-ADAPTERS.md` §2).

use std::sync::LazyLock;

use regex::Regex;

/// Replacement text for scrubbed values.
pub const REDACTED: &str = "[REDACTED]";

/// Vendor-prefixed keys: `sk-...` (`OpenAI`, Anthropic `sk-ant-...`), `pk-...`, `rk-...`.
static PREFIXED_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:sk|pk|rk)-[A-Za-z0-9_-]{8,}").unwrap_or_else(|_| unreachable!("static regex"))
});

/// Google API keys (`AIza...`).
static GOOGLE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"AIza[0-9A-Za-z_-]{16,}").unwrap_or_else(|_| unreachable!("static regex"))
});

/// Google OAuth access tokens (`ya29....`).
static GOOGLE_OAUTH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"ya29\.[0-9A-Za-z_-]{10,}").unwrap_or_else(|_| unreachable!("static regex"))
});

/// GitHub tokens (`ghp_...`, `gho_...`, `ghu_...`, `ghs_...`, `github_pat_...`).
static GITHUB_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:gh[pous]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})")
        .unwrap_or_else(|_| unreachable!("static regex"))
});

/// Known secret headers: `x-api-key: ...`, `x-goog-api-key: ...`, `api_key=...`, `authorization: ...`.
static SECRET_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)((?:x-api-key|x-goog-api-key|api[-_]?key|authorization)\s*[:=]\s*["']?)([^\s"',;&]{8,})"#)
        .unwrap_or_else(|_| unreachable!("static regex"))
});

/// `Bearer <token>` / `Basic <token>` authentication schemes.
static AUTH_SCHEME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(bearer|basic)[ \t]+[A-Za-z0-9._~+/=-]{8,}")
        .unwrap_or_else(|_| unreachable!("static regex"))
});

/// A long run of base64-ish characters (API keys, session tokens, opaque blobs).
static LONG_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z0-9+/_-]{40,}={0,2}").unwrap_or_else(|_| unreachable!("static regex"))
});

/// Returns every key-like substring of `input` (same patterns as [`redact`]), in order.
///
/// Used by the safety gate to remember secrets shown on screen so they cannot be typed
/// into another field (`docs/06-SAFETY.md` §2).
#[must_use]
pub fn find_secrets(input: &str) -> Vec<String> {
    let mut found = Vec::new();
    for re in [
        &*PREFIXED_KEY,
        &*GOOGLE_KEY,
        &*GOOGLE_OAUTH,
        &*GITHUB_TOKEN,
        &*LONG_TOKEN,
    ] {
        for m in re.find_iter(input) {
            let text = m.as_str().to_owned();
            if !found.iter().any(|known: &String| known.contains(&text)) {
                found.push(text);
            }
        }
    }
    found
}

/// Returns `input` with key-like strings replaced by `[REDACTED]`.
///
/// Idempotent: `redact(&redact(s)) == redact(s)`.
#[must_use]
pub fn redact(input: &str) -> String {
    let mut out = input.to_owned();

    // Specific, prefixed tokens first so the whole key (including its prefix) is removed.
    for re in [
        &*PREFIXED_KEY,
        &*GOOGLE_KEY,
        &*GOOGLE_OAUTH,
        &*GITHUB_TOKEN,
        &*LONG_TOKEN,
    ] {
        out = re.replace_all(&out, REDACTED).into_owned();
    }

    // `x-api-key: <value>` → keep the header name, scrub the value.
    out = SECRET_HEADER
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            format!("{}{}", &caps[1], REDACTED)
        })
        .into_owned();

    // `Bearer <token>` → keep the scheme word, scrub the token.
    out = AUTH_SCHEME
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            format!("{} {}", &caps[1], REDACTED)
        })
        .into_owned();

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_scrubbed(input: &str, must_keep: &[&str], must_not_contain: &[&str]) {
        let out = redact(input);
        for needle in must_not_contain {
            assert!(
                !out.contains(needle),
                "secret leaked: {needle:?} in {out:?}"
            );
        }
        for needle in must_keep {
            assert!(out.contains(needle), "missing {needle:?} in {out:?}");
        }
        assert!(out.contains(REDACTED), "no redaction marker in {out:?}");
        assert_eq!(redact(&out), out, "redact must be idempotent");
    }

    #[test]
    fn scrubs_openai_keys() {
        assert_scrubbed(
            "error: Incorrect API key provided: sk-proj-AbCdEf1234567890GhIjKlMnOpQrSt",
            &["error: Incorrect API key provided: "],
            &["sk-proj-", "AbCdEf1234567890"],
        );
        assert_scrubbed(
            "using sk-1234567890abcdef",
            &["using "],
            &["sk-1234567890abcdef"],
        );
    }

    #[test]
    fn scrubs_anthropic_keys() {
        assert_scrubbed(
            "invalid x-api-key: sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789",
            &["invalid x-api-key: "],
            &["sk-ant-", "abcdefghijklmnopqrstuvwxyz0123456789"],
        );
    }

    #[test]
    fn scrubs_google_keys() {
        assert_scrubbed(
            "request failed for key AIzaSyD-1234567890abcdefghijklmnopqrstuv",
            &["request failed for key "],
            &["AIzaSyD", "1234567890abcdefghijklmnopqrstuv"],
        );
        assert_scrubbed(
            "token ya29.a0AfH6SMBx1234567890abcdef",
            &["token "],
            &["ya29.", "a0AfH6SMBx"],
        );
    }

    #[test]
    fn scrubs_bearer_tokens_and_secret_headers() {
        assert_scrubbed(
            "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig",
            &["Bearer "],
            &["eyJhbGciOiJIUzI1NiJ9", "payload.sig"],
        );
        assert_scrubbed(
            "x-goog-api-key: abcdef1234567890",
            &["x-goog-api-key: "],
            &["abcdef1234567890"],
        );
        assert_scrubbed(
            "authorization=Basic dXNlcjpwYXNzd29yZA==",
            &["authorization="],
            &["dXNlcjpwYXNzd29yZA=="],
        );
    }

    #[test]
    fn scrubs_long_base64_blobs() {
        let blob = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9wcXJzdHV2";
        assert_scrubbed(
            &format!("payload={blob}&x=1"),
            &["payload=", "&x=1"],
            &[blob],
        );
    }

    #[test]
    fn scrubs_github_tokens() {
        assert_scrubbed(
            "remote: ghp_1234567890abcdefghijklmnopqrstuvwxyz rejected",
            &["remote: ", " rejected"],
            &["ghp_1234567890"],
        );
    }

    #[test]
    fn finds_secrets_without_duplicates() {
        let text =
            "key sk-proj-AbCdEf1234567890GhIjKl and AIzaSyD-1234567890abcdefghijklmnopqrstuv";
        let found = find_secrets(text);
        assert_eq!(
            found,
            vec![
                "sk-proj-AbCdEf1234567890GhIjKl".to_owned(),
                "AIzaSyD-1234567890abcdefghijklmnopqrstuv".to_owned()
            ]
        );
        assert_eq!(find_secrets("nothing secret here"), Vec::<String>::new());
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for text in [
            "",
            "the task-master opened 3 files in 120 ms",
            "disk-full-risk is not a key",
            "Authorization header missing",
            "bearer of good news",
            "id 550e8400-e29b-41d4-a716-446655440000 not found",
            "Merhaba Ayşe, yarın 17:00'de oradayım.",
        ] {
            assert_eq!(redact(text), text, "ordinary text changed");
        }
    }
}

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
    Regex::new(r"(?i)\b(bearer|basic)[ \t]+([A-Za-z0-9._~+/=-]{8,})")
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
    let mut remember = |text: &str| {
        if text != REDACTED && !found.iter().any(|known: &String| known.contains(text)) {
            found.push(text.to_owned());
        }
    };
    for re in [
        &*PREFIXED_KEY,
        &*GOOGLE_KEY,
        &*GOOGLE_OAUTH,
        &*GITHUB_TOKEN,
        &*LONG_TOKEN,
    ] {
        for m in re.find_iter(input) {
            remember(m.as_str());
        }
    }
    // Persisted drafts and the safety gate need the credential value without the scheme.
    for re in [&*SECRET_HEADER, &*AUTH_SCHEME] {
        for captures in re.captures_iter(input) {
            remember(&captures[2]);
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

    // Use deterministic, generated test data so no literal credential is stored in the repo.
    fn fixture(prefix: &str, length: usize) -> String {
        format!("{prefix}{}", "X".repeat(length))
    }

    #[test]
    fn scrubs_openai_keys() {
        for key in [fixture("sk-proj-", 30), fixture("sk-", 16)] {
            let prefix = "error: Incorrect API key provided: ";
            assert_scrubbed(&format!("{prefix}{key}"), &[prefix], &["sk-", "XXXX"]);
        }
    }

    #[test]
    fn scrubs_anthropic_keys() {
        let key = fixture("sk-ant-api03-", 36);
        assert_scrubbed(
            &format!("invalid x-api-key: {key}"),
            &["invalid x-api-key: "],
            &["sk-ant-", "XXXX"],
        );
    }

    #[test]
    fn scrubs_google_keys() {
        let api = fixture("AIzaSyD-", 32);
        let oauth = fixture("ya29.", 26);
        assert_scrubbed(
            &format!("request failed for key {api}"),
            &["request failed for key "],
            &["AIzaSyD", "XXXX"],
        );
        assert_scrubbed(&format!("token {oauth}"), &["token "], &["ya29.", "XXXX"]);
    }

    #[test]
    fn scrubs_bearer_tokens_and_secret_headers() {
        // Exercise the full header without embedding a token-shaped credential in source.
        let token = ["test-header", "test-payload", "test-signature"].join(".");
        assert_scrubbed(
            &format!("Authorization: Bearer {token}"),
            &["Bearer "],
            &["test-header", "test-payload", "test-signature"],
        );
        assert_scrubbed(
            "x-goog-api-key: abcdef1234567890",
            &["x-goog-api-key: "],
            &["abcdef1234567890"],
        );
        let basic = format!("{}Qg==", "QkJC".repeat(4));
        assert_scrubbed(
            &format!("authorization=Basic {basic}"),
            &["authorization="],
            &[&basic],
        );
    }

    #[test]
    fn scrubs_long_base64_blobs() {
        let blob = "QkJC".repeat(16);
        assert_scrubbed(
            &format!("payload={blob}&x=1"),
            &["payload=", "&x=1"],
            &[&blob],
        );
    }

    #[test]
    fn scrubs_github_tokens() {
        let token = fixture("ghp_", 36);
        assert_scrubbed(
            &format!("remote: {token} rejected"),
            &["remote: ", " rejected"],
            &["ghp_", "XXXX"],
        );
    }

    #[test]
    fn finds_secrets_without_duplicates() {
        let first = fixture("sk-proj-", 30);
        let second = fixture("AIzaSyD-", 32);
        let found = find_secrets(&format!("key {first} and {second}, then {first}"));
        assert_eq!(found, vec![first, second]);
        assert_eq!(find_secrets("nothing secret here"), Vec::<String>::new());
    }

    #[test]
    fn finds_unprefixed_header_values_and_skips_redaction_markers() {
        let value = fixture("test-", 12);
        for header in ["Authorization: Bearer", "Basic", "X-Api-Key:", "api_key="] {
            let input = format!("{header} {value}");
            assert_eq!(find_secrets(&input), vec![value.clone()]);
            assert_eq!(find_secrets(&redact(&input)), Vec::<String>::new());
        }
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

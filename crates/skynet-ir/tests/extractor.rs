//! T1.2 acceptance: the `act` argument extractor gives the same lines however the JSON
//! deltas are split (`docs/03-ACTION-IR.md` §4).

use proptest::prelude::*;
use skynet_ir::{ActExtractor, ExtractError, parse_line};

/// Realistic arguments: escapes, Turkish text, an emoji (surrogate pair as `\u` escapes),
/// whitespace, and an unrelated key before and after `lines`.
const ARGS: &str = "{ \"why\": {\"a\": [1, 2.5e3, true, null, \"x\"]},\n  \"lines\" : [\n    \"focus e4\",\n    \"type \\\"Merhaba dünya\\\\n\\\"\",\n    \"set e7 \\\"\\u0130stanbul \\ud83d\\ude00\\\"\",\n    \"keys ctrl+s\", \"say \\\"tab\\there\\\"\"\n  ], \"done\": false }";

fn expected() -> Vec<String> {
    vec![
        "focus e4".to_owned(),
        "type \"Merhaba dünya\\n\"".to_owned(),
        "set e7 \"İstanbul 😀\"".to_owned(),
        "keys ctrl+s".to_owned(),
        "say \"tab\there\"".to_owned(),
    ]
}

fn run(chunks: &[&[u8]]) -> (Vec<String>, Result<(), ExtractError>) {
    let mut ex = ActExtractor::new();
    let mut lines = Vec::new();
    for chunk in chunks {
        lines.extend(ex.push_bytes(chunk).into_iter().map(|line| line.text));
    }
    (lines, ex.finish())
}

#[test]
fn whole_input_gives_all_lines() {
    let (lines, result) = run(&[ARGS.as_bytes()]);
    assert_eq!(lines, expected());
    assert_eq!(result, Ok(()));
}

#[test]
fn split_at_every_byte_position_gives_the_same_lines() {
    let bytes = ARGS.as_bytes();
    for split in 0..=bytes.len() {
        let (lines, result) = run(&[&bytes[..split], &bytes[split..]]);
        assert_eq!(lines, expected(), "split at byte {split}");
        assert_eq!(result, Ok(()), "split at byte {split}");
    }
}

#[test]
fn one_byte_at_a_time_gives_the_same_lines() {
    let chunks: Vec<&[u8]> = ARGS.as_bytes().chunks(1).collect();
    let (lines, result) = run(&chunks);
    assert_eq!(lines, expected());
    assert_eq!(result, Ok(()));
}

#[test]
fn extracted_lines_parse_with_the_line_grammar() {
    let (lines, _) = run(&[ARGS.as_bytes()]);
    for (index, line) in lines.iter().enumerate() {
        let parsed = parse_line(u32::try_from(index + 1).unwrap(), line);
        assert!(matches!(parsed, Ok(Some(_))), "{line:?} -> {parsed:?}");
    }
}

#[test]
fn items_are_numbered_from_one() {
    let mut ex = ActExtractor::new();
    let lines = ex.push(r#"{"lines":["a","b","c"]}"#);
    let numbers: Vec<u32> = lines.iter().map(|line| line.line_no).collect();
    assert_eq!(numbers, vec![1, 2, 3]);
}

#[test]
fn empty_lines_array_is_valid() {
    let (lines, result) = run(&[br#"{"lines": []}"#]);
    assert!(lines.is_empty());
    assert_eq!(result, Ok(()));
}

#[test]
fn lines_given_as_one_string_are_split_on_newlines() {
    let (lines, result) = run(&[br#"{"lines": "focus e4\ntype \"x\""}"#]);
    assert_eq!(lines, vec!["focus e4".to_owned(), "type \"x\"".to_owned()]);
    assert_eq!(result, Ok(()));
}

#[test]
fn nested_lines_keys_are_not_emitted() {
    let (lines, result) = run(&[br#"{"meta": {"lines": ["no"]}, "lines": ["yes"]}"#]);
    assert_eq!(lines, vec!["yes".to_owned()]);
    assert_eq!(result, Ok(()));
}

#[test]
fn lines_before_an_error_are_still_emitted() {
    let (lines, result) = run(&[br#"{"lines": ["ok 1", "ok 2", ]}"#]);
    assert_eq!(lines, vec!["ok 1".to_owned(), "ok 2".to_owned()]);
    assert!(
        matches!(result, Err(ExtractError::Invalid { .. })),
        "{result:?}"
    );
}

#[test]
fn malformed_inputs_are_errors() {
    for bad in [
        &br#"["focus e1"]"#[..],
        br#"{"lines": ["a" "b"]}"#,
        br#"{"lines": ["\q"]}"#,
        br#"{"lines": ["\u12G4"]}"#,
        br#"{"lines": ["a"]} extra"#,
        b"{\"lines\": [\"raw\nnewline\"]}",
    ] {
        let (_, result) = run(&[bad]);
        assert!(
            matches!(result, Err(ExtractError::Invalid { .. })),
            "{:?} -> {result:?}",
            String::from_utf8_lossy(bad)
        );
    }
}

#[test]
fn lone_surrogates_become_replacement_characters() {
    let (lines, result) = run(&[br#"{"lines": ["a\ud83db", "\ude00"]}"#]);
    assert_eq!(lines, vec!["a\u{FFFD}b".to_owned(), "\u{FFFD}".to_owned()]);
    assert_eq!(result, Ok(()));
}

proptest! {
    /// Arbitrary item text, serialized by serde-style escaping and split into random chunks,
    /// comes back unchanged.
    #[test]
    fn random_items_and_chunkings_round_trip(
        items in prop::collection::vec("[a-zA-Z0-9 ğüşıöçİĞÜŞÖÇ\"\\\\\t\n😀/]{0,20}", 0..6),
        cuts in prop::collection::vec(0usize..400, 0..12),
    ) {
        let json = format!(
            "{{\"lines\":[{}]}}",
            items.iter().map(|item| escape(item)).collect::<Vec<_>>().join(",")
        );
        let bytes = json.as_bytes();
        let mut points: Vec<usize> = cuts.into_iter().map(|c| c % (bytes.len() + 1)).collect();
        points.sort_unstable();
        let mut chunks = Vec::new();
        let mut start = 0;
        for point in points {
            chunks.push(&bytes[start..point]);
            start = point;
        }
        chunks.push(&bytes[start..]);
        let (lines, result) = run(&chunks);
        prop_assert_eq!(lines, items);
        prop_assert_eq!(result, Ok(()));
    }
}

/// Minimal JSON string escaping; non-ASCII above the BMP is written as `\u` surrogate pairs
/// to exercise that path too.
fn escape(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) > 0xFFFF => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

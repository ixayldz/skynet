//! Streaming line splitter (`docs/03-ACTION-IR.md` §3).
//!
//! Accepts arbitrary chunk boundaries, including boundaries inside `\r\n` pairs
//! and inside multibyte UTF-8 characters.

/// A complete line emitted by [`LineSplitter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// 1-based position of the line in the stream (blank and comment lines count).
    pub line_no: u32,
    /// Line text without its trailing `\n` or `\r\n`.
    pub text: String,
}

/// Incrementally splits a streamed reply into complete lines.
#[derive(Debug, Default)]
pub struct LineSplitter {
    buffer: Vec<u8>,
    next_line_no: u32,
}

impl LineSplitter {
    /// Creates an empty splitter whose first line is line 1.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buffer: Vec::new(),
            next_line_no: 1,
        }
    }

    /// Feeds a UTF-8 chunk and returns every complete line it finished.
    pub fn push(&mut self, chunk: &str) -> Vec<Line> {
        self.push_bytes(chunk.as_bytes())
    }

    /// Feeds raw bytes and returns every complete line they finished.
    ///
    /// A newline byte never occurs inside a multibyte UTF-8 sequence, so complete
    /// lines are always valid UTF-8 even when a chunk splits a character.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<Line> {
        self.buffer.extend_from_slice(chunk);
        let mut lines = Vec::new();
        let mut start = 0;
        let mut next_line_no = self.next_line_no;
        while let Some(offset) = self.buffer[start..].iter().position(|&b| b == b'\n') {
            let end = start + offset;
            let mut line_bytes = &self.buffer[start..end];
            if line_bytes.last() == Some(&b'\r') {
                line_bytes = &line_bytes[..line_bytes.len() - 1];
            }
            lines.push(Line {
                line_no: next_line_no,
                text: String::from_utf8_lossy(line_bytes).into_owned(),
            });
            next_line_no += 1;
            start = end + 1;
        }
        self.next_line_no = next_line_no;
        if start > 0 {
            self.buffer.drain(..start);
        }
        lines
    }

    /// Flushes an unterminated final line once the stream has ended.
    ///
    /// Returns `None` when the remaining buffer is empty.
    pub fn finish(&mut self) -> Option<Line> {
        if self.buffer.is_empty() {
            return None;
        }
        let mut line_bytes = std::mem::take(&mut self.buffer);
        if line_bytes.last() == Some(&b'\r') {
            line_bytes.pop();
        }
        let line = Line {
            line_no: self.next_line_no,
            text: String::from_utf8_lossy(&line_bytes).into_owned(),
        };
        self.next_line_no += 1;
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn splits_multiple_lines_in_one_chunk() {
        let mut splitter = LineSplitter::new();
        let lines = splitter.push("first\r\nsecond\nthird\n");
        assert_eq!(texts(&lines), ["first", "second", "third"]);
        assert_eq!(lines[0].line_no, 1);
        assert_eq!(lines[2].line_no, 3);
        assert_eq!(splitter.finish(), None);
    }

    #[test]
    fn keeps_partial_lines_until_a_newline_arrives() {
        let mut splitter = LineSplitter::new();
        assert_eq!(splitter.push("cli"), vec![]);
        let lines = splitter.push("ck 1 2\nfo");
        assert_eq!(texts(&lines), ["click 1 2"]);
        let rest = splitter.finish().unwrap();
        assert_eq!(rest.line_no, 2);
        assert_eq!(rest.text, "fo");
        assert_eq!(splitter.finish(), None);
    }

    #[test]
    fn handles_crlf_split_across_chunks() {
        let mut splitter = LineSplitter::new();
        assert_eq!(splitter.push("one\r"), vec![]);
        let lines = splitter.push("\ntwo\n");
        assert_eq!(texts(&lines), ["one", "two"]);
    }

    #[test]
    fn counts_blank_lines_in_the_line_numbers() {
        let mut splitter = LineSplitter::new();
        let lines = splitter.push("a\n\nb\n");
        assert_eq!(texts(&lines), ["a", "", "b"]);
        assert_eq!(lines[1].line_no, 2);
        assert_eq!(lines[2].line_no, 3);
    }

    #[test]
    fn handles_chunks_split_inside_multibyte_utf8() {
        let stream = "say \"ğüşiöç\"\ndone \"tamam\"\n";
        let expected: Vec<Line> = {
            let mut whole = LineSplitter::new();
            whole.push(stream)
        };
        for size in 1..=stream.len() {
            let mut splitter = LineSplitter::new();
            let mut got = Vec::new();
            for chunk in stream.as_bytes().chunks(size) {
                got.extend(splitter.push_bytes(chunk));
            }
            assert_eq!(got, expected, "chunk size {size}");
        }
    }

    #[test]
    fn finish_keeps_line_numbers_increasing() {
        let mut splitter = LineSplitter::new();
        assert_eq!(
            splitter.push("a\nb"),
            vec![Line {
                line_no: 1,
                text: "a".to_owned(),
            }]
        );
        let rest = splitter.finish().unwrap();
        assert_eq!(rest.line_no, 2);
        assert_eq!(rest.text, "b");
        let next = splitter.push("c\n");
        assert_eq!(next[0].line_no, 3);
        assert_eq!(splitter.finish(), None);
    }

    #[test]
    fn lone_carriage_return_inside_a_line_is_kept() {
        let mut splitter = LineSplitter::new();
        let lines = splitter.push("a\rb\n");
        assert_eq!(texts(&lines), ["a\rb"]);
    }

    #[test]
    fn random_chunk_boundaries_match_the_whole_stream() {
        let stream = "focus e4\r\n# comment\n- type \"Merhaba Ayşe,\\nYarın 17:00'de oradayım.\"\n```\nkeys ctrl+shift+t\nset e21 \"ğüşiöç 😀\"\n\ninvoke e25\r\n";
        let expected = {
            let mut whole = LineSplitter::new();
            let mut lines = whole.push(stream);
            lines.extend(whole.finish());
            lines
        };
        let mut state = 0x9E37_79B9_u32;
        for _ in 0..200 {
            let mut splitter = LineSplitter::new();
            let mut got = Vec::new();
            let mut offset = 0;
            while offset < stream.len() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let max = (stream.len() - offset).min(7);
                let take = 1 + (state as usize % max);
                let mut end = offset + take;
                while end < stream.len() && !stream.is_char_boundary(end) {
                    end += 1;
                }
                got.extend(splitter.push_bytes(&stream.as_bytes()[offset..end]));
                offset = end;
            }
            got.extend(splitter.finish());
            assert_eq!(got, expected);
        }
    }

    #[test]
    fn empty_and_multiline_chunks_behave() {
        let mut splitter = LineSplitter::new();
        assert_eq!(splitter.push(""), vec![]);
        assert_eq!(splitter.push_bytes(&[]), vec![]);
        let lines = splitter.push("\n\n");
        assert_eq!(texts(&lines), ["", ""]);
        assert_eq!(lines[0].line_no, 1);
        assert_eq!(lines[1].line_no, 2);
    }
}

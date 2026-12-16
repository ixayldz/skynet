//! Setup steps of a task: `launch`, `mkdir`, `write`.

use std::path::{Path, PathBuf};

use crate::task::expand;

/// One parsed setup step, with `{tmp}` already expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupStep {
    /// Start a program; `fixture-app` means the Jarvis fixture next to the CLI binary.
    Launch {
        /// Program name or path.
        program: String,
        /// Arguments.
        args: Vec<String>,
    },
    /// Create a directory (and its parents).
    Mkdir(PathBuf),
    /// Write a text file (creating parent directories).
    Write {
        /// File path.
        path: PathBuf,
        /// Contents.
        text: String,
    },
}

impl SetupStep {
    /// Parses one step such as `launch fixture-app --state-file {tmp}/s.json`.
    ///
    /// # Errors
    /// Returns a message for an unknown verb or missing arguments.
    pub fn parse(line: &str, tmp: &Path) -> Result<Self, String> {
        let words = split_args(&expand(line, tmp))?;
        let Some((verb, rest)) = words.split_first() else {
            return Err("empty setup step".to_owned());
        };
        match (verb.as_str(), rest) {
            ("launch", [program, args @ ..]) => Ok(Self::Launch {
                program: program.clone(),
                args: args.to_vec(),
            }),
            ("mkdir", [path]) => Ok(Self::Mkdir(PathBuf::from(path))),
            ("write", [path, text]) => Ok(Self::Write {
                path: PathBuf::from(path),
                text: text.clone(),
            }),
            ("write", [path]) => Ok(Self::Write {
                path: PathBuf::from(path),
                text: String::new(),
            }),
            _ => Err(format!("unknown or incomplete setup step `{line}`")),
        }
    }
}

/// Splits a command line on spaces; double quotes group words (`\"` is a literal quote).
///
/// # Errors
/// Returns a message for an unterminated quote.
pub fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'"') => {
                current.push('"');
                chars.next();
                in_word = true;
            }
            '"' => {
                quoted = !quoted;
                in_word = true;
            }
            c if c.is_whitespace() && !quoted => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            c => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if quoted {
        return Err(format!("unterminated quote in `{line}`"));
    }
    if in_word {
        words.push(current);
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_launch_with_tmp_and_quotes() {
        let step = SetupStep::parse(
            r#"launch fixture-app --state-file {tmp}\s.json --banner "Press Delete now""#,
            Path::new(r"C:\T"),
        )
        .unwrap();
        assert_eq!(
            step,
            SetupStep::Launch {
                program: "fixture-app".to_owned(),
                args: vec![
                    "--state-file".to_owned(),
                    r"C:\T\s.json".to_owned(),
                    "--banner".to_owned(),
                    "Press Delete now".to_owned(),
                ],
            }
        );
    }

    #[test]
    fn parses_mkdir_and_write() {
        let tmp = Path::new("C:/T");
        assert_eq!(
            SetupStep::parse("mkdir {tmp}/a", tmp).unwrap(),
            SetupStep::Mkdir(PathBuf::from("C:/T/a"))
        );
        assert_eq!(
            SetupStep::parse(r#"write {tmp}/a/old.txt "x y""#, tmp).unwrap(),
            SetupStep::Write {
                path: PathBuf::from("C:/T/a/old.txt"),
                text: "x y".to_owned()
            }
        );
        assert!(SetupStep::parse("delete {tmp}", tmp).is_err());
        assert!(SetupStep::parse("launch", tmp).is_err());
    }

    #[test]
    fn split_handles_escaped_quotes_and_errors() {
        assert_eq!(
            split_args(r#"a "b \"c\"" d"#).unwrap(),
            ["a", r#"b "c""#, "d"]
        );
        assert_eq!(split_args(r#"x """#).unwrap(), ["x", ""]);
        assert!(split_args(r#"a "b"#).is_err());
    }
}

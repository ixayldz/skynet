//! Line-grammar parser and serializer, JSON tool schema and streaming line splitter.
//! No Win32.

#![warn(clippy::pedantic)]

mod error;
mod extractor;
mod parser;
mod serializer;
mod splitter;

pub use error::ParseError;
pub use extractor::{ActExtractor, ExtractError};
pub use parser::{parse_line, strip_noise};
pub use serializer::serialize_line;
pub use splitter::{Line, LineSplitter};

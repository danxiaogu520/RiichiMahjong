use std::error::Error;
use std::fmt;
use std::io::Read;

use super::Event;
use flate2::read::GzDecoder;

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MjaiError {
    Json { line: Option<usize>, detail: String },
    Io(String),
    Utf8(String),
}

impl fmt::Display for MjaiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json {
                line: Some(line),
                detail,
            } => write!(f, "MJAI JSONL line {line}: {detail}"),
            Self::Json { line: None, detail } => write!(f, "MJAI JSON: {detail}"),
            Self::Io(detail) => write!(f, "MJAI I/O: {detail}"),
            Self::Utf8(detail) => write!(f, "MJAI UTF-8: {detail}"),
        }
    }
}

impl Error for MjaiError {}

pub fn encode_jsonl(events: &[Event]) -> Result<String, MjaiError> {
    let mut out = String::new();
    for event in events {
        out.push_str(&event.to_json_line()?);
        out.push('\n');
    }
    Ok(out)
}

pub fn decode_jsonl(input: &str) -> Result<Vec<Event>, MjaiError> {
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut events = Vec::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let event = serde_json::from_str::<Event>(line).map_err(|e| MjaiError::Json {
            line: Some(index + 1),
            detail: e.to_string(),
        })?;
        events.push(event);
    }
    Ok(events)
}

/// Decodes plain UTF-8 or `.gz`-compressed MJAI JSONL bytes.
pub fn decode_jsonl_bytes(bytes: &[u8]) -> Result<Vec<Event>, MjaiError> {
    let decompressed;
    let raw = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut decoder = GzDecoder::new(bytes);
        let mut buf = Vec::new();
        decoder
            .read_to_end(&mut buf)
            .map_err(|e| MjaiError::Io(e.to_string()))?;
        decompressed = buf;
        decompressed.as_slice()
    } else {
        bytes
    };
    let text = std::str::from_utf8(raw).map_err(|e| MjaiError::Utf8(e.to_string()))?;
    decode_jsonl(text)
}

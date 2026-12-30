use std::borrow::Borrow;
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
    encode_events(events)
}

pub(super) fn encode_events(
    events: impl IntoIterator<Item = impl Borrow<Event>>,
) -> Result<String, MjaiError> {
    let mut out = Vec::new();
    for event in events {
        serde_json::to_writer(&mut out, event.borrow()).map_err(|e| MjaiError::Json {
            line: None,
            detail: e.to_string(),
        })?;
        out.push(b'\n');
    }
    Ok(String::from_utf8(out).expect("serde_json emits UTF-8"))
}

// An internally tagged enum buffers every field before visiting its
// variant. Draws and discards dominate long replays and share one shape.
// Use that shape only for an exact match. Other events, extra fields and
// all errors go through Event so they keep its compatibility and diagnostics.
pub(super) fn decode_event(line: &str) -> serde_json::Result<Event> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct TileAction<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
        actor: u8,
        pai: String,
        tsumogiri: Option<bool>,
    }

    // The encoder puts the tag first. Other key orders and spacing are
    // accepted by the general decoder without a speculative parse.
    if line.starts_with(r#"{"type":"tsumo""#) || line.starts_with(r#"{"type":"dahai""#) {
        if let Ok(TileAction {
            kind,
            actor,
            pai,
            tsumogiri,
        }) = serde_json::from_str(line)
        {
            match kind {
                "tsumo" => return Ok(Event::Tsumo { actor, pai }),
                "dahai" => {
                    return Ok(Event::Dahai {
                        actor,
                        pai,
                        tsumogiri,
                    })
                }
                _ => {}
            }
        }
    }
    serde_json::from_str(line)
}

pub fn decode_jsonl(input: &str) -> Result<Vec<Event>, MjaiError> {
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    // Cap the initial scan and allocation for unvalidated input. Longer
    // streams grow normally. Even the shortest event needs a type field.
    let capacity = text
        .lines()
        .take(4096)
        .filter(|line| line.len() >= r#"{"type":"none"}"#.len())
        .count();
    let mut events = Vec::with_capacity(capacity);
    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let event = decode_event(line).map_err(|e| MjaiError::Json {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_actions_preserve_event_values_and_diagnostics() {
        for line in [
            r#"{"type":"tsumo","actor":0,"pai":"?"}"#,
            r#"{"actor":2,"pai":"5pr","tsumogiri":true,"type":"dahai"}"#,
            r#"{"type":"dahai","actor":1,"pai":"1m"}"#,
            r#"{"type":"dahai","actor":0,"pai":"1m","tsumogiri":null}"#,
            r#"{"type":"tsumo","actor":1,"pai":"\u0031m","extra":42}"#,
            r#"{"type":"tsumo","actor":2,"pai":"E","tsumogiri":"ignored"}"#,
            r#"{"type":"t\u0073umo","actor":3,"pai":"E"}"#,
            r#"{"type":"tsumo","actor":0,"actor":1,"pai":"E"}"#,
            r#"{"type":"tsumo","type":"dahai","actor":1,"pai":"E"}"#,
            r#"{"type":"dahai","actor":0,"pai":"E","tsumogiri":1}"#,
            r#"{"type":"dahai","actor":1,"pai":null}"#,
            r#"{"type":"tsumo","actor":256,"pai":"P"}"#,
            r#"{"type":"dahai","actor":0}"#,
            r#"["tsumo",1,"E",null]"#,
            r#"{"type":"tsumo","actor":1,"pai":"E""#,
        ] {
            assert_eq!(
                decode_event(line).map_err(|e| e.to_string()),
                serde_json::from_str::<Event>(line).map_err(|e| e.to_string()),
                "{line}"
            );
        }
    }
}

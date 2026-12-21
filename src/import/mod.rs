//! Parse external logs directly into typed observations.
//!
//! ~~~rust
//! use riichi_mahjong::{import,record::Progress};
//! let log = br#"{"type":"start_game","names":["A","B","C","D"]}
//! {"type":"end_game"}"#;
//! let record = import::parse(log)?;
//! assert_eq!(record.progress(),Progress::Finished);
//! assert_eq!(record.players.len(),4);
//! # Ok::<(),riichi_mahjong::import::ReplayError>(())
//! ~~~
pub mod majsoul;
pub mod mjai;
mod model;
pub mod riichi_city;
pub mod tenhou;
mod util;
use crate::record::Record;
pub use model::ReplayError;
use serde_json::Value;

/// Auto-detects and parses replay bytes from any supported platform (transparently decompressing `.gz`).
///
/// Detection order:
/// 1. Tenhou XML (`<mjloggm` / `<?xml`)
/// 2. Tenhou `tenhou.net/6/#json=...` URL
/// 3. UTF-8 JSON / JSONL:
///    - Riichi City native JSON (`handRecord` / `data.handRecord`)
///    - Tenhou `tenhou.net/6` JSON (`log` array)
///    - Decoded Mahjong Soul JSON (action array or `actions` / `records` / `head`)
///    - MJAI JSONL (lines containing `"type"`)
/// 4. Native Mahjong Soul Protobuf binary (`ResGameRecord` / `Wrapper` / `GameDetailRecords`)
pub fn parse(bytes: &[u8]) -> Result<Record, ReplayError> {
    let raw = util::maybe_decompress_gzip(bytes)?;
    if let Ok(text) = util::decode_utf8(&raw) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(ReplayError::Format("empty replay input".into()));
        }
        if trimmed.starts_with('<') {
            return tenhou::parse_xml(trimmed);
        }
        if trimmed.contains("#json=") {
            return tenhou::parse_json(trimmed);
        }
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                if is_riichi_city_json(&val) {
                    return riichi_city::parse_json(trimmed);
                }
                if is_tenhou_json(&val) {
                    return tenhou::parse_json(trimmed);
                }
                if is_majsoul_json(&val) {
                    return majsoul::parse_json(trimmed);
                }
                if is_mjai_event(&val) {
                    return mjai::parse_jsonl(text);
                }
            } else if trimmed
                .lines()
                .next()
                .and_then(|line| serde_json::from_str::<Value>(line).ok())
                .is_some_and(|first| is_mjai_event(&first))
            {
                // The first event identifies JSONL. Keep the original line
                // numbers and propagate any later decoding or replay error.
                return mjai::parse_jsonl(text);
            }
            return Err(ReplayError::UnsupportedFormat(
                "unrecognized JSON replay structure".into(),
            ));
        }
    }
    majsoul::parse_protobuf(&raw)
}

fn is_mjai_event(v: &Value) -> bool {
    v.get("type").is_some_and(Value::is_string)
}

fn is_riichi_city_json(v: &Value) -> bool {
    v.get("handRecord").is_some()
        || v.get("hand_record").is_some()
        || v.get("data")
            .and_then(Value::as_object)
            .is_some_and(|d| d.contains_key("handRecord") || d.contains_key("hand_record"))
}

fn is_tenhou_json(v: &Value) -> bool {
    v.get("log").and_then(Value::as_array).is_some()
}

fn is_majsoul_json(v: &Value) -> bool {
    if let Some(arr) = v.as_array() {
        return arr.first().and_then(|item| item.get("name")).is_some();
    }
    let Some(obj) = v.as_object() else {
        return false;
    };
    obj.contains_key("actions")
        || obj.contains_key("records")
        || obj.contains_key("head")
        || obj
            .get("data")
            .and_then(Value::as_object)
            .is_some_and(|d| d.contains_key("actions") || d.contains_key("records"))
}

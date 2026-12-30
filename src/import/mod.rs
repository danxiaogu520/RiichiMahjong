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

/// Inclusive byte limits for [`parse_with_limits`]. Each limit defaults to
/// `None` (unlimited). A limit of zero permits only empty data at that stage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParseLimits {
    /// Size of the original slice, before gzip detection.
    pub max_input_bytes: Option<usize>,
    /// Size of the plain replay or the output of each gzip decoding pass.
    pub max_decompressed_bytes: Option<usize>,
}

/// Auto-detects and parses replay bytes from any supported platform (transparently decompressing `.gz`).
/// Use [`parse_with_limits`] to bound input and decoded sizes.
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
    parse_with_limits(bytes, ParseLimits::default())
}

/// Parses the same formats as [`parse`], checking the original input before
/// decoding and limiting each gzip read to at most one byte beyond the cap.
/// These limits apply to replay bytes, not the memory used by parsed objects.
///
/// ```
/// use riichi_mahjong::import::{parse_with_limits, ParseLimits, ReplayError};
/// let limits = ParseLimits {
///     max_input_bytes: Some(1024 * 1024),
///     max_decompressed_bytes: Some(8 * 1024 * 1024),
/// };
/// let log = br#"{"type":"start_game","names":["A","B","C","D"]}
/// {"type":"end_game"}"#;
/// let game = parse_with_limits(log, limits)?;
/// assert_eq!(game.players.len(), 4);
/// # Ok::<(), ReplayError>(())
/// ```
pub fn parse_with_limits(bytes: &[u8], limits: ParseLimits) -> Result<Record, ReplayError> {
    if let Some(limit) = limits.max_input_bytes {
        if bytes.len() > limit {
            return Err(ReplayError::InputTooLarge {
                limit,
                actual: bytes.len(),
            });
        }
    }
    let raw = util::decompress_with_limit(bytes, limits.max_decompressed_bytes)?;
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
            if has_tenhou_log(trimmed) {
                match tenhou::parse_json(trimmed) {
                    // Let the general detector distinguish malformed JSON
                    // from a well-formed log with a wrong field type.
                    Err(ReplayError::Json(_)) => {}
                    result => return result,
                }
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                if is_riichi_city_json(&val) {
                    return riichi_city::parse_value(&val);
                }
                if is_tenhou_json(&val) {
                    return tenhou::parse_json(trimmed);
                }
                if is_majsoul_json(&val) {
                    return majsoul::parse_value(&val);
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
    majsoul::parse_protobuf_with_limit(&raw, limits.max_decompressed_bytes)
}

// Skip the large log array while checking higher-priority City keys.
// The substring check only avoids probing unrelated inputs. Escaped
// field names are still recognized in the general detection path.
fn has_tenhou_log(text: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Probe {
        #[serde(rename = "log")]
        _log: Vec<serde::de::IgnoredAny>,
        #[serde(flatten)]
        other: Value,
    }
    text.starts_with('{')
        && text.contains("\"log\"")
        && serde_json::from_str::<Probe>(text).is_ok_and(|p| !is_riichi_city_json(&p.other))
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

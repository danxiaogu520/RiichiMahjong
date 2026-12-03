//! Native multi-platform replay parsers, unified replay model, MJAI export, and legality/settlement auditing.
//!
//! Supported formats:
//! - **Tenhou**: `.mjlog` XML (plain/gzip) and `tenhou.net/6` JSON (plain/gzip/URL)
//! - **Mahjong Soul**: native Protobuf (`ResGameRecord` / `Wrapper` / `GameDetailRecords`) and decoded JSON
//! - **Riichi City**: native `handRecord` / `handEventRecord` JSON (including `data` wrappers and CityLogs Tenhou JSON)
//! - **MJAI JSONL** (plain/gzip) and native [`GameRecord`] / [`ArchivedRecord`] export
//!
//! # Example
//!
//! ```rust
//! use riichi_mahjong::replay::{self, ReplayPlatform};
//!
//! let mjai_log = concat!(
//!     "{\"type\":\"start_game\",\"names\":[\"A\",\"B\",\"C\",\"D\"]}\n",
//!     "{\"type\":\"end_game\"}\n",
//! );
//! let parsed = replay::parse_auto(mjai_log.as_bytes())?;
//! assert_eq!(parsed.platform, ReplayPlatform::Mjai);
//! assert_eq!(parsed.players.len(), 4);
//! # Ok::<(), riichi_mahjong::replay::ReplayError>(())
//! ```

mod audit;
mod game_end_audit;
pub mod majsoul;
pub mod mjai;
mod model;
mod native;
pub mod riichi_city;
mod settlement_audit;
pub mod tenhou;
mod util;

use serde_json::Value;

use crate::record::{ArchivedRecord, GameRecord};

pub use audit::{LegalityWarning, ReplayAudit, RoundAudit};
pub use game_end_audit::GameEndAudit;
pub use settlement_audit::{CalculatedSettlement, SettlementAudit};
pub use model::{
    Replay, ReplayError, ReplayPlatform, ReplayPlayer, ReplayRound, ReplaySettlement, ReplayWinner,
    ReplayYaku,
};

impl Replay {
    /// Builds a unified [`Replay`] from a native [`GameRecord`] (4-player or 3-player).
    pub fn from_game_record(
        record: &GameRecord,
        names: Option<Vec<String>>,
    ) -> Result<Self, ReplayError> {
        native::from_game_record(record, names)
    }

    /// Builds a unified [`Replay`] from an [`ArchivedRecord`] preserving display metadata.
    pub fn from_archived_record(archived: &ArchivedRecord) -> Result<Self, ReplayError> {
        native::from_archived_record(archived)
    }
}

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
pub fn parse_auto(bytes: &[u8]) -> Result<Replay, ReplayError> {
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
                if val.get("type").and_then(Value::as_str).is_some() {
                    return mjai::parse_jsonl(trimmed);
                }
            }
            // 多行 JSONL（MJAI）
            if trimmed.lines().filter(|l| !l.trim().is_empty()).count() >= 1 {
                if let Ok(replay) = mjai::parse_jsonl(trimmed) {
                    return Ok(replay);
                }
            }
            return Err(ReplayError::UnsupportedFormat(
                "unrecognized JSON replay structure".into(),
            ));
        }
    }
    majsoul::parse_protobuf(&raw)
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
    let Some(obj) = v.as_object() else { return false };
    obj.contains_key("actions")
        || obj.contains_key("records")
        || obj.contains_key("head")
        || obj
            .get("data")
            .and_then(Value::as_object)
            .is_some_and(|d| d.contains_key("actions") || d.contains_key("records"))
}

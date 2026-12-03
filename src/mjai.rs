//! MJAI JSONL event model, tile naming conversion, and codecs.
//!
//! Shared by both real-time Mortal AI integration and external replay import/export.

use std::error::Error;
use std::fmt;
use std::io::Read;

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};

use crate::core::{Seat, Tile, TileType};
use crate::rules::AkaDora;

/// A standard MJAI protocol event (including 3-player `kita` / `nukidora` extension).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    None,
    StartGame {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        names: Vec<String>,
    },
    StartKyoku {
        bakaze: String,
        dora_marker: String,
        kyoku: u8,
        honba: u16,
        kyotaku: u16,
        oya: u8,
        scores: Vec<i32>,
        tehais: Vec<Vec<String>>,
    },
    Tsumo {
        actor: u8,
        pai: String,
    },
    Dahai {
        actor: u8,
        pai: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tsumogiri: Option<bool>,
    },
    Chi {
        actor: u8,
        target: u8,
        pai: String,
        consumed: [String; 2],
    },
    Pon {
        actor: u8,
        target: u8,
        pai: String,
        consumed: [String; 2],
    },
    Daiminkan {
        actor: u8,
        target: u8,
        pai: String,
        consumed: [String; 3],
    },
    Ankan {
        actor: u8,
        consumed: [String; 4],
    },
    Kakan {
        actor: u8,
        pai: String,
        consumed: [String; 3],
    },
    #[serde(alias = "nukidora")]
    Kita {
        actor: u8,
        pai: String,
    },
    Dora {
        dora_marker: String,
    },
    Reach {
        actor: u8,
    },
    ReachAccepted {
        actor: u8,
    },
    Hora {
        actor: u8,
        target: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pai: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deltas: Option<Vec<i32>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ura_markers: Option<Vec<String>>,
    },
    Ryukyoku {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deltas: Option<Vec<i32>>,
    },
    EndKyoku,
    EndGame,
}

impl Event {
    pub const fn actor(&self) -> Option<u8> {
        match *self {
            Self::Tsumo { actor, .. }
            | Self::Dahai { actor, .. }
            | Self::Chi { actor, .. }
            | Self::Pon { actor, .. }
            | Self::Daiminkan { actor, .. }
            | Self::Ankan { actor, .. }
            | Self::Kakan { actor, .. }
            | Self::Kita { actor, .. }
            | Self::Reach { actor }
            | Self::ReachAccepted { actor }
            | Self::Hora { actor, .. } => Some(actor),
            Self::Ryukyoku { actor, .. } => actor,
            Self::None
            | Self::StartGame { .. }
            | Self::StartKyoku { .. }
            | Self::Dora { .. }
            | Self::EndKyoku
            | Self::EndGame => None,
        }
    }

    pub const fn is_in_game_announce(&self) -> bool {
        matches!(self, Self::ReachAccepted { .. } | Self::Dora { .. } | Self::Hora { .. })
    }

    pub fn to_json_line(&self) -> Result<String, MjaiError> {
        serde_json::to_string(self).map_err(|e| MjaiError::Json { line: None, detail: e.to_string() })
    }

    pub fn from_json_line(line: &str) -> Result<Self, MjaiError> {
        serde_json::from_str(line).map_err(|e| MjaiError::Json { line: None, detail: e.to_string() })
    }
}

/// Optional inference metadata emitted by Mortal (Q-values, legal mask, shanten, furiten, etc.).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q_values: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_bits: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_greedy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_size: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval_time_ns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shanten: Option<i8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_furiten: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kan_select: Option<Box<Metadata>>,
}

/// An MJAI event paired with optional Mortal `meta` diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventExt {
    #[serde(flatten)]
    pub event: Event,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Metadata>,
}

impl EventExt {
    pub const fn no_meta(event: Event) -> Self {
        Self { event, meta: None }
    }
}

impl From<Event> for EventExt {
    fn from(event: Event) -> Self {
        Self::no_meta(event)
    }
}

#[derive(Serialize)]
struct WireEventWithCanAct<'a> {
    #[serde(flatten)]
    event: &'a Event,
    #[serde(skip_serializing_if = "Option::is_none")]
    can_act: Option<bool>,
}

/// Serializes an event to a single JSON line, optionally attaching the `can_act` field recognized by Mortal.
pub fn encode_with_can_act(event: &Event, can_act: Option<bool>) -> Result<String, MjaiError> {
    serde_json::to_string(&WireEventWithCanAct { event, can_act })
        .map_err(|e| MjaiError::Json { line: None, detail: e.to_string() })
}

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
            Self::Json { line: Some(line), detail } => write!(f, "MJAI JSONL line {line}: {detail}"),
            Self::Json { line: None, detail } => write!(f, "MJAI JSON: {detail}"),
            Self::Io(detail) => write!(f, "MJAI I/O: {detail}"),
            Self::Utf8(detail) => write!(f, "MJAI UTF-8: {detail}"),
        }
    }
}

impl Error for MjaiError {}

pub fn tile_name(tile: Tile, aka: AkaDora) -> String {
    tile_type_name(tile.tile_type(), aka.is_aka(tile))
}

pub(crate) fn tile_type_name(kind: TileType, red: bool) -> String {
    match kind.index() {
        27..=33 => ["E", "S", "W", "N", "P", "F", "C"][kind.index() - 27].into(),
        index => {
            let suit = char::from(b"mps"[index / 9]);
            let rank = index % 9 + 1;
            if red { format!("{rank}{suit}r") } else { format!("{rank}{suit}") }
        }
    }
}

/// Parses a known MJAI tile string into `(TileType, is_red)`. Hidden tile `?` returns `None`.
pub fn parse_tile(name: &str) -> Option<(TileType, bool)> {
    match name.as_bytes() {
        [honor] => {
            let index = b"ESWNPFC".iter().position(|h| h == honor)?;
            Some((TileType::from_index(27 + index as u8)?, false))
        }
        [rank @ b'1'..=b'9', suit] | [rank @ b'5', suit, b'r'] => {
            let suit = b"mps".iter().position(|s| s == suit)? as u8;
            Some((TileType::from_index(9 * suit + rank - b'1')?, name.len() == 3))
        }
        _ => None,
    }
}

pub fn is_hidden_tile(name: &str) -> bool {
    name == "?"
}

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
        let event = serde_json::from_str::<Event>(line)
            .map_err(|e| MjaiError::Json { line: Some(index + 1), detail: e.to_string() })?;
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
        decoder.read_to_end(&mut buf).map_err(|e| MjaiError::Io(e.to_string()))?;
        decompressed = buf;
        decompressed.as_slice()
    } else {
        bytes
    };
    let text = std::str::from_utf8(raw).map_err(|e| MjaiError::Utf8(e.to_string()))?;
    decode_jsonl(text)
}

/// Filters an omniscient MJAI event stream for `observer`, masking other seats' starting hands and draws as `?`.
pub fn filter_for_seat(events: &[Event], observer: Seat) -> Vec<Event> {
    let observer_id = observer.index() as u8;
    events
        .iter()
        .map(|event| match event {
            Event::StartKyoku {
                bakaze,
                dora_marker,
                kyoku,
                honba,
                kyotaku,
                oya,
                scores,
                tehais,
            } => Event::StartKyoku {
                bakaze: bakaze.clone(),
                dora_marker: dora_marker.clone(),
                kyoku: *kyoku,
                honba: *honba,
                kyotaku: *kyotaku,
                oya: *oya,
                scores: scores.clone(),
                tehais: tehais
                    .iter()
                    .enumerate()
                    .map(|(seat_idx, hand)| {
                        if seat_idx == observer.index() {
                            hand.clone()
                        } else {
                            vec!["?".into(); hand.len()]
                        }
                    })
                    .collect(),
            },
            Event::Tsumo { actor, pai } => Event::Tsumo {
                actor: *actor,
                pai: if *actor == observer_id { pai.clone() } else { "?".into() },
            },
            other => other.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn tiles_round_trip_with_and_without_red_fives() {
        for id in 0u8..136 {
            let tile = Tile::from_id(id).unwrap();
            let with_aka = tile_name(tile, AkaDora::STANDARD_FOUR_PLAYER);
            let parsed = parse_tile(&with_aka).unwrap();
            assert_eq!(parsed, (tile.tile_type(), AkaDora::STANDARD_FOUR_PLAYER.is_aka(tile)));

            let without_aka = tile_name(tile, AkaDora::Disabled);
            let parsed_no_aka = parse_tile(&without_aka).unwrap();
            assert_eq!(parsed_no_aka, (tile.tile_type(), false));
        }
        assert_eq!(parse_tile("?"), None);
        assert!(is_hidden_tile("?"));
        assert_eq!(parse_tile("0m"), None);
        assert_eq!(parse_tile("4mr"), None);
    }

    #[test]
    fn jsonl_and_gzip_round_trip_with_kita_alias_and_seat_masking() {
        let jsonl = concat!(
            "{\"type\":\"start_game\",\"names\":[\"a\",\"b\",\"c\"]}\n",
            "{\"type\":\"start_kyoku\",\"bakaze\":\"E\",\"dora_marker\":\"5sr\",\"kyoku\":1,\"honba\":0,\"kyotaku\":0,\"oya\":0,\"scores\":[35000,35000,35000],\"tehais\":[[\"1m\",\"9m\"],[\"1p\",\"2p\"],[\"1s\",\"2s\"]]}\n",
            "{\"type\":\"tsumo\",\"actor\":0,\"pai\":\"N\"}\n",
            "{\"type\":\"nukidora\",\"actor\":0,\"pai\":\"N\"}\n",
            "{\"type\":\"tsumo\",\"actor\":1,\"pai\":\"3p\"}\n",
            "{\"type\":\"end_kyoku\"}\n",
            "{\"type\":\"end_game\"}\n",
        );
        let events = decode_jsonl(jsonl).unwrap();
        assert_eq!(events.len(), 7);
        assert!(matches!(&events[3], Event::Kita { actor: 0, pai } if pai == "N"));

        let encoded = encode_jsonl(&events).unwrap();
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(encoded.as_bytes()).unwrap();
        let compressed = gz.finish().unwrap();
        assert_eq!(decode_jsonl_bytes(&compressed).unwrap(), events);

        let south = filter_for_seat(&events, Seat::SOUTH);
        let Event::StartKyoku { tehais, .. } = &south[1] else { unreachable!() };
        assert_eq!(tehais[0], vec!["?", "?"]);
        assert_eq!(tehais[1], vec!["1p", "2p"]);
        assert_eq!(tehais[2], vec!["?", "?"]);
        assert_eq!(south[2], Event::Tsumo { actor: 0, pai: "?".into() });
        assert_eq!(south[4], Event::Tsumo { actor: 1, pai: "3p".into() });
    }

    #[test]
    fn can_act_and_meta_wire_format_match_mortal() {
        let line = encode_with_can_act(&Event::Tsumo { actor: 0, pai: "5pr".into() }, Some(false)).unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["type"], "tsumo");
        assert_eq!(value["actor"], 0);
        assert_eq!(value["pai"], "5pr");
        assert_eq!(value["can_act"], false);

        let reply: EventExt = serde_json::from_str(
            r#"{"type":"dahai","actor":0,"pai":"5pr","tsumogiri":true,"meta":{"q_values":[0.1,-0.2],"mask_bits":3,"is_greedy":true,"shanten":1,"at_furiten":false}}"#,
        )
        .unwrap();
        assert_eq!(
            reply.event,
            Event::Dahai { actor: 0, pai: "5pr".into(), tsumogiri: Some(true) }
        );
        let meta = reply.meta.unwrap();
        assert_eq!(meta.mask_bits, Some(3));
        assert_eq!(meta.shanten, Some(1));
        assert_eq!(meta.at_furiten, Some(false));
    }
}

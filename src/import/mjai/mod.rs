//! MJAI JSONL import and export.
mod codec;
mod event;
mod tile;
use crate::core::{GameMode, SeatMap};
mod export;
mod observation;
pub use codec::{decode_jsonl, decode_jsonl_bytes, encode_jsonl, MjaiError};
pub use event::{filter_for_seat, Event};
pub(crate) use tile::tile_type_name;
pub use tile::{is_hidden_tile, parse_tile, tile_name};

use super::{
    util::{default_players, maybe_decompress_gzip},
    ReplayError,
};
use crate::record::{Event as Fact, Record, RecordSource, ReplaySettlement, ReplayWinner};
/// Parses plain or `.gz`-compressed MJAI JSONL replay bytes (4-player or 3-player).
pub fn parse_jsonl_bytes(bytes: &[u8]) -> Result<Record, ReplayError> {
    let raw = maybe_decompress_gzip(bytes)?;
    let events = decode_jsonl_bytes(&raw).map_err(|e| ReplayError::Json(e.to_string()))?;
    from_events(events)
}

/// Parses a UTF-8 MJAI JSONL replay string.
pub fn parse_jsonl(input: &str) -> Result<Record, ReplayError> {
    let events = decode_jsonl(input).map_err(|e| ReplayError::Json(e.to_string()))?;
    from_events(events)
}

pub fn from_events(events: Vec<Event>) -> Result<Record, ReplayError> {
    let names = events
        .iter()
        .find_map(|e| match e {
            Event::StartGame { names } => Some(names.as_slice()),
            _ => None,
        })
        .unwrap_or_default();
    let count = events
        .iter()
        .find_map(|e| match e {
            Event::StartKyoku { scores, .. } => Some(scores.len()),
            _ => None,
        })
        .unwrap_or(names.len());
    let mode = match count {
        3 => GameMode::ThreePlayer,
        4 => GameMode::FourPlayer,
        _ => return Err(ReplayError::Format("invalid MJAI player count".into())),
    };
    let mut record = Record::new(super::model::preset(RecordSource::Mjai, mode, None, true));
    record.source = RecordSource::Mjai;
    record.inferred_rules = true;
    record.players = default_players(mode, names);
    record.events.reserve(events.len());
    let mut index = None;

    for e in events {
        let Some(fact) = e.observation(mode)? else {
            continue;
        };
        if matches!(fact, Fact::RoundStarted { .. }) {
            index = Some(index.map_or(0, |i: usize| i + 1));
        }
        if let Some(i) = index {
            match &fact {
                Fact::Win {
                    seat,
                    from,
                    tile,
                    deltas: delta,
                    ..
                } => {
                    let result =
                        record
                            .settlements
                            .entry(i)
                            .or_insert_with(|| ReplaySettlement::Agari {
                                winners: vec![],
                                deltas: Some(SeatMap::filled(mode, 0i32)),
                            });
                    if let ReplaySettlement::Agari { winners, deltas } = result {
                        if let (Some(total), Some(delta)) = (deltas.as_mut(), delta) {
                            for (s, amount) in delta.iter() {
                                total[s] = total[s]
                                    .checked_add(*amount)
                                    .ok_or_else(|| ReplayError::Format("delta overflow".into()))?;
                            }
                        } else {
                            *deltas = None;
                        }
                        winners.push(ReplayWinner {
                            seat: *seat,
                            from: *from,
                            winning_tile: *tile,
                            han: None,
                            fu: None,
                            points: None,
                            yakuman: false,
                            yaku: vec![],
                            deltas: *delta,
                        });
                    }
                }
                Fact::DrawnRound {
                    declarer,
                    reason,
                    deltas: delta,
                } => {
                    record.settlements.insert(
                        i,
                        ReplaySettlement::Draw {
                            reason: reason.clone(),
                            declarer: *declarer,
                            tenpai: None,
                            deltas: *delta,
                        },
                    );
                }
                _ => {}
            }
        }
        record.events.push(fact);
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::{Seat, Tile},
        rules::AkaDora,
    };
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn tiles_round_trip_with_and_without_red_fives() {
        for id in 0u8..136 {
            let tile = Tile::from_id(id).unwrap();
            let with_aka = tile_name(tile, AkaDora::STANDARD_FOUR_PLAYER);
            let parsed = parse_tile(&with_aka).unwrap();
            assert_eq!(
                parsed,
                (tile.tile_type(), AkaDora::STANDARD_FOUR_PLAYER.is_aka(tile))
            );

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
        let Event::StartKyoku { tehais, .. } = &south[1] else {
            unreachable!()
        };
        assert_eq!(tehais[0], vec!["?", "?"]);
        assert_eq!(tehais[1], vec!["1p", "2p"]);
        assert_eq!(tehais[2], vec!["?", "?"]);
        assert_eq!(
            south[2],
            Event::Tsumo {
                actor: 0,
                pai: "?".into()
            }
        );
        assert_eq!(
            south[4],
            Event::Tsumo {
                actor: 1,
                pai: "3p".into()
            }
        );
    }
}

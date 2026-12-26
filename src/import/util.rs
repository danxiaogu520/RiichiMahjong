use std::borrow::Cow;
use std::io::Read;

use flate2::read::GzDecoder;

use crate::core::{GameMode, Seat, SeatMap, Tile, TileType};
use crate::record::TileFace;

use super::ReplayError;

pub(crate) fn maybe_decompress_gzip(bytes: &[u8]) -> Result<Cow<'_, [u8]>, ReplayError> {
    decompress_with_limit(bytes, None)
}

pub(super) fn decompress_with_limit(
    bytes: &[u8],
    limit: Option<usize>,
) -> Result<Cow<'_, [u8]>, ReplayError> {
    let raw = if bytes.starts_with(&[0x1f, 0x8b]) {
        // Read one extra byte to distinguish EOF exactly at the limit from
        // oversized output, without expanding the rest of the stream.
        let read_limit = limit.map_or(u64::MAX, |n| (n as u64).saturating_add(1));
        let mut out = Vec::new();
        GzDecoder::new(bytes)
            .take(read_limit)
            .read_to_end(&mut out)
            .map_err(|e| ReplayError::Io(e.to_string()))?;
        Cow::Owned(out)
    } else {
        Cow::Borrowed(bytes)
    };
    if let Some(limit) = limit {
        if raw.len() > limit {
            return Err(ReplayError::DecompressedTooLarge { limit });
        }
    }
    Ok(raw)
}

pub(crate) fn decode_utf8(bytes: &[u8]) -> Result<&str, ReplayError> {
    let text = std::str::from_utf8(bytes).map_err(|e| ReplayError::Utf8(e.to_string()))?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text))
}

pub(crate) fn wind_from_index(index: u8) -> Result<TileType, ReplayError> {
    match index {
        0 => Ok(TileType::EAST),
        1 => Ok(TileType::SOUTH),
        2 => Ok(TileType::WEST),
        3 => Ok(TileType::NORTH),
        other => Err(ReplayError::Format(format!(
            "invalid round wind index {other}"
        ))),
    }
}

pub(crate) fn seat_from_u8(index: u8, mode: GameMode) -> Result<Seat, ReplayError> {
    Seat::from_index_in(usize::from(index), mode)
        .ok_or_else(|| ReplayError::Format(format!("seat index {index} out of range for {mode:?}")))
}

pub(crate) fn seat_map_from_vec<T>(
    mode: GameMode,
    values: Vec<T>,
    field: &str,
) -> Result<SeatMap<T>, ReplayError> {
    if values.len() != mode.player_count() {
        return Err(ReplayError::Format(format!(
            "{field} expected {} entries for {mode:?}, found {}",
            mode.player_count(),
            values.len()
        )));
    }
    SeatMap::try_from(values).map_err(|e| ReplayError::Format(format!("{field}: {e}")))
}

/// Converts a Tenhou 0..=135 physical tile ID to a tile face.
pub(crate) fn parse_tenhou_xml_tile(id: u8, red_fives: bool) -> Result<TileFace, ReplayError> {
    let tile = Tile::from_id(id).ok_or_else(|| ReplayError::InvalidTile(id.to_string()))?;
    let aka = if red_fives {
        crate::rules::AkaDora::STANDARD_FOUR_PLAYER
    } else {
        crate::rules::AkaDora::Disabled
    };
    Ok(TileFace::physical(tile, aka))
}

/// Converts a `tenhou.net/6` numeric tile code (`11..=19`, `21..=29`, `31..=39`, `41..=47`, `51..=53`) to a tile face.
pub(crate) fn parse_tenhou6_tile(code: u16) -> Result<TileFace, ReplayError> {
    let idx = match code {
        11..=19 => code - 11,
        21..=29 => code - 12,
        31..=39 => code - 13,
        41..=47 => code - 14,
        51..=53 => 4 + (code - 51) * 9,
        _ => return Err(ReplayError::InvalidTile(format!("tenhou tile {code}"))),
    };
    Ok(TileFace {
        copy: None,
        kind: TileType::from_index(idx as u8).expect("validated index"),
        red: code >= 51,
    })
}
pub(crate) fn parse_majsoul_tile(raw: &str) -> Result<TileFace, ReplayError> {
    let bytes = raw.trim().as_bytes();
    let invalid = || ReplayError::InvalidTile(raw.into());
    let (idx, red) = match bytes {
        [rank @ b'1'..=b'7', b'z'] => (27 + rank - b'1', false),
        [honor] => (
            27 + b"ESWNPFC"
                .iter()
                .position(|x| x == honor)
                .ok_or_else(invalid)? as u8,
            false,
        ),
        [r @ b'0'..=b'9', suit] | [r @ b'5', suit, b'r'] => {
            let offset = b"mps".iter().position(|x| x == suit).ok_or_else(invalid)? as u8 * 9;
            let red = *r == b'0' || bytes.len() == 3;
            (offset + if red { 4 } else { r - b'1' }, red)
        }
        _ => return Err(invalid()),
    };
    Ok(TileFace {
        copy: None,
        kind: TileType::from_index(idx).ok_or_else(invalid)?,
        red,
    })
}
pub(crate) fn parse_riichi_city_tile(id: u32) -> Result<Option<TileFace>, ReplayError> {
    let idx = match id {
        0 => return Ok(None),
        1..=9 => id + 8,
        0x11..=0x19 => id + 1,
        0x21..=0x29 => id - 0x21,
        0x31 | 0x41 | 0x51 | 0x61 | 0x71 | 0x81 | 0x91 => 24 + (id >> 4),
        0x105 => 13,
        0x115 => 22,
        0x125 => 4,
        _ => return Err(ReplayError::InvalidTile(format!("riichi city tile {id:x}"))),
    };
    Ok(Some(TileFace {
        copy: None,
        kind: TileType::from_index(idx as u8).expect("validated index"),
        red: id > 0xff,
    }))
}
pub(crate) fn is_same_tile_kind(a: &TileFace, b: &TileFace) -> bool {
    a.kind == b.kind
}

/// Percent-decodes UTF-8 nicknames from Tenhou XML `<UN n0="..."/>` attributes.
pub(crate) fn percent_decode_utf8(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn default_players(
    mode: GameMode,
    names: &[String],
) -> SeatMap<crate::record::ReplayPlayer> {
    SeatMap::from_fn(mode, |seat| {
        let name = names.get(seat.index()).cloned().unwrap_or_default();
        crate::record::ReplayPlayer::simple(seat, name)
    })
}

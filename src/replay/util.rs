use std::borrow::Cow;
use std::io::Read;

use flate2::read::GzDecoder;

use crate::core::{GameMode, Seat, SeatMap, Tile, TileType};
use crate::mjai;

use super::ReplayError;

pub(crate) fn maybe_decompress_gzip(bytes: &[u8]) -> Result<Cow<'_, [u8]>, ReplayError> {
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut decoder = GzDecoder::new(bytes);
        let mut out = Vec::new();
        decoder.read_to_end(&mut out).map_err(|e| ReplayError::Io(e.to_string()))?;
        Ok(Cow::Owned(out))
    } else {
        Ok(Cow::Borrowed(bytes))
    }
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
        other => Err(ReplayError::Format(format!("invalid round wind index {other}"))),
    }
}

pub(crate) fn wind_from_mjai(name: &str) -> Result<TileType, ReplayError> {
    match name {
        "E" => Ok(TileType::EAST),
        "S" => Ok(TileType::SOUTH),
        "W" => Ok(TileType::WEST),
        "N" => Ok(TileType::NORTH),
        other => Err(ReplayError::Format(format!("invalid MJAI wind `{other}`"))),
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

/// Converts a Tenhou 0..=135 physical tile ID to an MJAI tile string.
pub(crate) fn parse_tenhou_xml_tile(id: u8, red_fives: bool) -> Result<String, ReplayError> {
    let tile = Tile::from_id(id).ok_or_else(|| ReplayError::InvalidTile(id.to_string()))?;
    let aka = if red_fives {
        crate::rules::AkaDora::STANDARD_FOUR_PLAYER
    } else {
        crate::rules::AkaDora::Disabled
    };
    Ok(mjai::tile_name(tile, aka))
}

/// Converts a `tenhou.net/6` numeric tile code (`11..=19`, `21..=29`, `31..=39`, `41..=47`, `51..=53`) to an MJAI tile string.
pub(crate) fn parse_tenhou6_tile(code: u16) -> Result<String, ReplayError> {
    match code {
        11..=19 => Ok(format!("{}m", code - 10)),
        21..=29 => Ok(format!("{}p", code - 20)),
        31..=39 => Ok(format!("{}s", code - 30)),
        41 => Ok("E".into()),
        42 => Ok("S".into()),
        43 => Ok("W".into()),
        44 => Ok("N".into()),
        45 => Ok("P".into()),
        46 => Ok("F".into()),
        47 => Ok("C".into()),
        51 => Ok("5mr".into()),
        52 => Ok("5pr".into()),
        53 => Ok("5sr".into()),
        other => Err(ReplayError::InvalidTile(format!("tenhou6 tile {other}"))),
    }
}

/// Normalizes a Mahjong Soul tile string (`0m/0p/0s`, `1m..9s`, `1z..7z`) or MJAI tile string to MJAI format.
pub(crate) fn parse_majsoul_tile(raw: &str) -> Result<String, ReplayError> {
    let s = raw.trim();
    if s == "?" {
        return Ok("?".into());
    }
    if mjai::parse_tile(s).is_some() {
        return Ok(s.to_string());
    }
    match s.as_bytes() {
        [b'0', b'm'] => Ok("5mr".into()),
        [b'0', b'p'] => Ok("5pr".into()),
        [b'0', b's'] => Ok("5sr".into()),
        [rank @ b'1'..=b'7', b'z'] => {
            Ok(["E", "S", "W", "N", "P", "F", "C"][usize::from(rank - b'1')].into())
        }
        [rank @ b'1'..=b'9', suit @ (b'm' | b'p' | b's')] => {
            Ok(format!("{}{}", *rank as char, *suit as char))
        }
        _ => Err(ReplayError::InvalidTile(format!("majsoul tile `{raw}`"))),
    }
}

/// Converts a Riichi City tile ID to an MJAI tile string; `0x00` (empty/hidden) returns `Ok(None)`.
pub(crate) fn parse_riichi_city_tile(id: u32) -> Result<Option<String>, ReplayError> {
    let name = match id {
        0x00 => return Ok(None),
        0x01..=0x09 => format!("{}p", id),
        0x11..=0x19 => format!("{}s", id - 0x10),
        0x21..=0x29 => format!("{}m", id - 0x20),
        0x31 => "E".into(),
        0x41 => "S".into(),
        0x51 => "W".into(),
        0x61 => "N".into(),
        0x71 => "P".into(),
        0x81 => "F".into(),
        0x91 => "C".into(),
        0x105 => "5pr".into(),
        0x115 => "5sr".into(),
        0x125 => "5mr".into(),
        other => return Err(ReplayError::InvalidTile(format!("riichi_city tile 0x{other:x}"))),
    };
    Ok(Some(name))
}

pub(crate) fn is_same_tile_kind(a: &str, b: &str) -> bool {
    match (mjai::parse_tile(a), mjai::parse_tile(b)) {
        (Some((ka, _)), Some((kb, _))) => ka == kb,
        _ => false,
    }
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

pub(crate) fn default_players(mode: GameMode, names: &[String]) -> SeatMap<super::ReplayPlayer> {
    SeatMap::from_fn(mode, |seat| {
        let name = names.get(seat.index()).cloned().unwrap_or_default();
        super::ReplayPlayer::simple(seat, name)
    })
}

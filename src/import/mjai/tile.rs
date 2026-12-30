use crate::core::{Tile, TileType};
use crate::rules::AkaDora;

pub fn tile_name(tile: Tile, aka: AkaDora) -> String {
    tile_type_name(tile.tile_type(), aka.is_aka(tile))
}

pub(crate) fn tile_type_name(kind: TileType, red: bool) -> String {
    match kind.index() {
        27..=33 => ["E", "S", "W", "N", "P", "F", "C"][kind.index() - 27].into(),
        index => {
            let mut name = String::with_capacity(2 + usize::from(red));
            name.push(char::from(b'1' + (index % 9) as u8));
            name.push(char::from(b"mps"[index / 9]));
            if red {
                name.push('r');
            }
            name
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
            Some((
                TileType::from_index(9 * suit + rank - b'1')?,
                name.len() == 3,
            ))
        }
        _ => None,
    }
}

pub fn is_hidden_tile(name: &str) -> bool {
    name == "?"
}

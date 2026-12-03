use super::tile::check_unique;
use super::{CoreError, Tile, TileType};
use serde::{Deserialize, Serialize};

const MAX_KITAS: usize = 4;

/// Declared 3-player kita (North) tiles in declaration order (at most 4 physical North tiles).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Tile>")]
pub struct KitaTiles(Vec<Tile>);

impl KitaTiles {
    pub fn new(tiles: Vec<Tile>) -> Result<Self, CoreError> {
        if tiles.len() > MAX_KITAS {
            return Err(CoreError::TooManyKitas);
        }
        for &tile in &tiles {
            if tile.tile_type() != TileType::NORTH {
                return Err(CoreError::NotNorthTile(tile));
            }
        }
        check_unique(tiles.iter().copied())?;
        Ok(Self(tiles))
    }

    pub fn as_slice(&self) -> &[Tile] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, tile: Tile) -> bool {
        self.0.contains(&tile)
    }

    pub fn push(&mut self, tile: Tile) -> Result<(), CoreError> {
        if tile.tile_type() != TileType::NORTH {
            return Err(CoreError::NotNorthTile(tile));
        }
        if self.len() >= MAX_KITAS {
            return Err(CoreError::TooManyKitas);
        }
        if self.contains(tile) {
            return Err(CoreError::DuplicateTile(tile));
        }
        self.0.push(tile);
        Ok(())
    }
}

impl TryFrom<Vec<Tile>> for KitaTiles {
    type Error = CoreError;

    fn try_from(tiles: Vec<Tile>) -> Result<Self, Self::Error> {
        Self::new(tiles)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::test_support::{assert_round_trip, tile};

    #[test]
    fn enforces_north_tiles_uniqueness_and_order() {
        let mut kita = KitaTiles::default();
        assert!(kita.is_empty());
        let n2 = tile(TileType::NORTH, 2);
        let n0 = tile(TileType::NORTH, 0);
        let east = tile(TileType::EAST, 0);

        assert_eq!(kita.push(east), Err(CoreError::NotNorthTile(east)));
        kita.push(n2).unwrap();
        kita.push(n0).unwrap();
        assert_eq!(kita.as_slice(), &[n2, n0]);
        assert_eq!(kita.push(n2), Err(CoreError::DuplicateTile(n2)));
        assert_round_trip(&kita);

        kita.push(tile(TileType::NORTH, 1)).unwrap();
        kita.push(tile(TileType::NORTH, 3)).unwrap();
        assert_eq!(kita.len(), 4);
        assert_eq!(kita.push(n0), Err(CoreError::TooManyKitas));
        assert!(serde_json::from_str::<KitaTiles>("[120,120]").is_err());
        assert!(serde_json::from_str::<KitaTiles>("[108]").is_err());
        assert!(serde_json::from_str::<KitaTiles>("[120,121,122,123,120]").is_err());
    }
}

#[cfg(feature = "record")]
use super::TileType;
use super::{Tile, TrackerError};
use crate::core::TileSet;
use crate::engine::query::VisibleTiles;
use crate::rules::AkaDora;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TileCopyPool {
    tile_set: TileSet,
    #[cfg(feature = "record")]
    aka: AkaDora,
    // A copy stays visible for the rest of the round, even when it moves
    // from a hand to a discard and then to a meld. Hidden tiles never enter this set.
    pub(super) visible: VisibleTiles,
}

impl TileCopyPool {
    pub(super) fn new(tile_set: TileSet, _aka: AkaDora) -> Self {
        Self {
            tile_set,
            #[cfg(feature = "record")]
            aka: _aka,
            visible: VisibleTiles::new(),
        }
    }

    pub(super) fn mark_physical(&mut self, tile: Tile) -> Result<(), TrackerError> {
        if !self.tile_set.contains_tile(tile) {
            return Err(TrackerError::InvalidTile(tile.tile_type().to_string()));
        }
        self.visible.mark(tile);
        Ok(())
    }

    #[cfg(feature = "record")]
    pub(super) fn resolve(&mut self, face: &crate::record::TileFace) -> Result<Tile, TrackerError> {
        let Some(copy) = face.copy else {
            return self.allocate(face.kind, face.red);
        };
        let tile = face
            .kind
            .with_copy(copy)
            .ok_or_else(|| TrackerError::InvalidTile(format!("{face:?}")))?;
        if self.visible.contains(tile) || self.aka.is_aka(tile) != face.red {
            return Err(TrackerError::InvalidTile(format!("{face:?}")));
        }
        self.mark_physical(tile)?;
        Ok(tile)
    }

    #[cfg(feature = "record")]
    pub(super) fn allocate(&mut self, kind: TileType, is_red: bool) -> Result<Tile, TrackerError> {
        let sample = kind.with_copy(0).expect("copy 0");
        if !self.tile_set.contains_tile(sample) {
            return Err(TrackerError::InvalidTile(kind.to_string()));
        }
        for copy in 0u8..4 {
            let tile = kind.with_copy(copy).expect("copy 0..4");
            if !self.visible.contains(tile) && self.aka.is_aka(tile) == is_red {
                self.visible.mark(tile);
                return Ok(tile);
            }
        }
        for copy in 0u8..4 {
            let tile = kind.with_copy(copy).expect("copy 0..4");
            if !self.visible.contains(tile) {
                self.visible.mark(tile);
                return Ok(tile);
            }
        }
        Err(TrackerError::TileExhausted(kind))
    }
}

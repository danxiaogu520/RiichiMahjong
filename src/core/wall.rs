use super::tile::check_unique;
use super::{CoreError, GameMode, Suit, Tile, TileType};
use serde::{Deserialize, Serialize, Serializer};

const FOUR_WALL_LEN: usize = 136;
// 四麻有 4 张岭上牌（135..=132）与 14 张王牌（初始活牌区 0..122）。
// 5 组表/里宝牌指示牌与三麻统一采用按幢成对交替排列（上层表宝牌、下层里宝牌），
// 对应物理王牌及雀魂/一番街 paishan 尾端 14 张的交替结构。
const FOUR_DORA_POSITIONS: [usize; 5] = [131, 129, 127, 125, 123];
const FOUR_URA_POSITIONS: [usize; 5] = [130, 128, 126, 124, 122];

const THREE_WALL_LEN: usize = 108;
// 三麻有 8 张岭上牌（107..=100）与 14 张王牌（初始活牌区 0..94）。
// 5 组表/里宝牌指示牌按幢成对排列于 99..=90：第 K 杠发生时前移 K 格，
// 满足 front <= 94 - K <= 98 - 2K（K=0..=4），始终与已摸活牌严格不相交。
const THREE_DORA_POSITIONS: [usize; 5] = [99, 97, 95, 93, 91];
const THREE_URA_POSITIONS: [usize; 5] = [98, 96, 94, 92, 90];

#[derive(Debug, Clone, PartialEq, Eq)]
enum WallTiles {
    FourPlayer([Tile; FOUR_WALL_LEN]),
    ThreePlayer([Tile; THREE_WALL_LEN]),
}

impl WallTiles {
    const fn mode(&self) -> GameMode {
        match self {
            Self::FourPlayer(_) => GameMode::FourPlayer,
            Self::ThreePlayer(_) => GameMode::ThreePlayer,
        }
    }

    fn as_slice(&self) -> &[Tile] {
        match self {
            Self::FourPlayer(tiles) => tiles,
            Self::ThreePlayer(tiles) => tiles,
        }
    }
}

/// Fixed tile wall. Live draws advance `front`; replacement (rinshan) draws decrement `back` and shrink the live wall.
/// Four-player walls hold 136 tiles (4 rinshan, 122 initial live); three-player walls hold 108 tiles (8 rinshan, 94 initial live).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WireWall")]
pub struct Wall {
    #[serde(serialize_with = "serialize_tiles")]
    tiles: WallTiles,
    front: usize,
    back: usize,
}

fn serialize_tiles<S: Serializer>(tiles: &WallTiles, serializer: S) -> Result<S::Ok, S::Error> {
    tiles.as_slice().serialize(serializer)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireWall {
    tiles: Vec<Tile>,
    front: usize,
    back: usize,
}

impl Wall {
    /// Builds a fresh wall from its tiles: 136 tiles for 4-player, 108 tiles for 3-player.
    pub fn new(tiles: impl AsRef<[Tile]>) -> Result<Self, CoreError> {
        let slice = tiles.as_ref();
        let mode = match slice.len() {
            FOUR_WALL_LEN => GameMode::FourPlayer,
            THREE_WALL_LEN => GameMode::ThreePlayer,
            len => return Err(CoreError::InvalidWallLength(len)),
        };
        Self::new_for_mode(mode, slice)
    }

    pub fn new_for_mode(mode: GameMode, tiles: impl AsRef<[Tile]>) -> Result<Self, CoreError> {
        let slice = tiles.as_ref();
        let storage = match mode {
            GameMode::FourPlayer => WallTiles::FourPlayer(
                <[Tile; FOUR_WALL_LEN]>::try_from(slice)
                    .map_err(|_| CoreError::InvalidWallLength(slice.len()))?,
            ),
            GameMode::ThreePlayer => WallTiles::ThreePlayer(
                <[Tile; THREE_WALL_LEN]>::try_from(slice)
                    .map_err(|_| CoreError::InvalidWallLength(slice.len()))?,
            ),
        };
        Self::from_parts(storage, 0, Self::initial_back_for(mode))
    }

    const fn initial_back_for(mode: GameMode) -> usize {
        mode.wall_len() - 1
    }

    const fn last_back_for(mode: GameMode) -> usize {
        Self::initial_back_for(mode) - mode.rinshan_count()
    }

    const fn live_end_for(mode: GameMode, back: usize) -> usize {
        mode.initial_live_end() - (Self::initial_back_for(mode) - back)
    }

    fn from_parts(tiles: WallTiles, front: usize, back: usize) -> Result<Self, CoreError> {
        let mode = tiles.mode();
        let initial_back = Self::initial_back_for(mode);
        let last_back = Self::last_back_for(mode);
        if !(last_back..=initial_back).contains(&back) || front > Self::live_end_for(mode, back) {
            return Err(CoreError::InvalidWallPointers { front, back });
        }
        let tile_set = mode.tile_set();
        for &tile in tiles.as_slice() {
            if !tile_set.contains_tile(tile) {
                return Err(CoreError::InvalidWallTile(tile));
            }
        }
        // 固定长度、属于牌组、无重复三者共同保证该牌组全部实体各出现一次。
        check_unique(tiles.as_slice().iter().copied())?;
        Ok(Self { tiles, front, back })
    }

    pub const fn mode(&self) -> GameMode {
        self.tiles.mode()
    }

    pub fn tiles(&self) -> &[Tile] {
        self.tiles.as_slice()
    }

    pub fn front(&self) -> usize {
        self.front
    }

    pub fn back(&self) -> usize {
        self.back
    }

    pub fn is_fresh(&self) -> bool {
        self.front == 0 && self.back == Self::initial_back_for(self.mode())
    }

    pub fn live_end(&self) -> usize {
        Self::live_end_for(self.mode(), self.back)
    }

    pub fn live_remaining(&self) -> usize {
        self.live_end() - self.front
    }

    pub fn rinshan_remaining(&self) -> usize {
        self.back - Self::last_back_for(self.mode())
    }

    pub fn draw_live(&mut self) -> Result<Tile, CoreError> {
        if self.live_remaining() == 0 {
            return Err(CoreError::LiveWallEmpty);
        }
        let tile = self.tiles.as_slice()[self.front];
        self.front += 1;
        Ok(tile)
    }

    pub fn draw_rinshan(&mut self) -> Result<Tile, CoreError> {
        if self.rinshan_remaining() == 0 {
            return Err(CoreError::RinshanEmpty);
        }
        if self.live_remaining() == 0 {
            return Err(CoreError::LiveWallEmpty);
        }
        let tile = self.tiles.as_slice()[self.back];
        self.back -= 1;
        Ok(tile)
    }

    pub fn dora_positions(mode: GameMode) -> &'static [usize; 5] {
        match mode {
            GameMode::FourPlayer => &FOUR_DORA_POSITIONS,
            GameMode::ThreePlayer => &THREE_DORA_POSITIONS,
        }
    }

    pub fn ura_positions(mode: GameMode) -> &'static [usize; 5] {
        match mode {
            GameMode::FourPlayer => &FOUR_URA_POSITIONS,
            GameMode::ThreePlayer => &THREE_URA_POSITIONS,
        }
    }

    /// Builds a fresh wall from a 2-character-per-tile sequence string (for example `"1m2m0p..."`,
    /// compatible with Mahjong Soul and Riichi City `paishan` encodings).
    ///
    /// Red fives (`0m`/`0p`/`0s`) are allocated from low copy indices (`0, 1, ...`) and regular
    /// fives (`5m`/`5p`/`5s`) from high copy indices (`3, 2, ...`), supporting 0-red, 3-red, and 4-red rules.
    pub fn from_tile_sequence(mode: GameMode, sequence: &str) -> Result<Self, CoreError> {
        let bytes = sequence.as_bytes();
        let (chunks, remainder) = bytes.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(CoreError::InvalidTileSequence(format!(
                "odd byte length {}",
                bytes.len()
            )));
        }
        let tile_count = chunks.len();
        if tile_count != mode.wall_len() {
            return Err(CoreError::InvalidWallLength(tile_count));
        }

        let tile_set = mode.tile_set();
        // 每个牌种维护两端游标：lo 供普通/赤五从 0 向上分配，hi 供普通 5 从 3 向下分配。
        let mut next_lo = [0u8; 34];
        let mut next_hi = [3u8; 34];
        let mut tiles = Vec::with_capacity(tile_count);

        for (index, chunk) in chunks.iter().enumerate() {
            let (kind, is_red) = parse_tile_sequence_token(chunk).ok_or_else(|| {
                let token = String::from_utf8_lossy(chunk).into_owned();
                CoreError::InvalidTileSequence(format!("invalid tile `{token}` at index {index}"))
            })?;
            let sample = kind.with_copy(0).expect("valid copy 0");
            if !tile_set.contains_tile(sample) {
                return Err(CoreError::InvalidWallTile(sample));
            }
            let slot = kind.index();
            if next_lo[slot] > next_hi[slot] {
                return Err(CoreError::InvalidTileSequence(format!(
                    "more than four copies of {kind} at index {index}"
                )));
            }
            let copy = if kind.is_number() && kind.ordinal() == 5 && !is_red {
                let c = next_hi[slot];
                if c == 0 {
                    // 下一次会触发 next_lo > next_hi
                    next_lo[slot] = 4;
                } else {
                    next_hi[slot] -= 1;
                }
                c
            } else {
                let c = next_lo[slot];
                next_lo[slot] += 1;
                c
            };
            tiles.push(kind.with_copy(copy).expect("allocated copy within 0..=3"));
        }

        Self::new_for_mode(mode, tiles)
    }

    /// Exports a 2-character-per-tile sequence string; `is_aka` selects which tiles render as `0m`/`0p`/`0s`.
    pub fn to_tile_sequence(&self, is_aka: impl Fn(Tile) -> bool) -> String {
        let mut out = String::with_capacity(self.tiles().len() * 2);
        for &tile in self.tiles() {
            let kind = tile.tile_type();
            if is_aka(tile) && kind.is_number() && kind.ordinal() == 5 {
                let suit = match kind.suit() {
                    Suit::Man => 'm',
                    Suit::Pin => 'p',
                    Suit::Sou => 's',
                    _ => unreachable!(),
                };
                out.push('0');
                out.push(suit);
            } else {
                use std::fmt::Write;
                let _ = write!(out, "{kind}");
            }
        }
        out
    }

    pub fn dora_indicator(&self, index: usize) -> Option<Tile> {
        Self::dora_positions(self.mode())
            .get(index)
            .map(|&position| self.tiles.as_slice()[position])
    }

    pub fn ura_indicator(&self, index: usize) -> Option<Tile> {
        Self::ura_positions(self.mode())
            .get(index)
            .map(|&position| self.tiles.as_slice()[position])
    }
}

fn parse_tile_sequence_token(chunk: &[u8; 2]) -> Option<(TileType, bool)> {
    let digit = chunk[0];
    let suit = chunk[1];
    match (digit, suit) {
        (b'0', b'm') => Some((TileType::MAN_5, true)),
        (b'0', b'p') => Some((TileType::PIN_5, true)),
        (b'0', b's') => Some((TileType::SOU_5, true)),
        (b'1'..=b'9', b'm') => Some((TileType::from_suit_ordinal(Suit::Man, digit - b'0')?, false)),
        (b'1'..=b'9', b'p') => Some((TileType::from_suit_ordinal(Suit::Pin, digit - b'0')?, false)),
        (b'1'..=b'9', b's') => Some((TileType::from_suit_ordinal(Suit::Sou, digit - b'0')?, false)),
        (b'1'..=b'4', b'z') => Some((
            TileType::from_suit_ordinal(Suit::Wind, digit - b'0')?,
            false,
        )),
        (b'5'..=b'7', b'z') => Some((
            TileType::from_suit_ordinal(Suit::Dragon, digit - b'4')?,
            false,
        )),
        _ => None,
    }
}

impl TryFrom<WireWall> for Wall {
    type Error = CoreError;

    fn try_from(value: WireWall) -> Result<Self, Self::Error> {
        let storage = match value.tiles.len() {
            FOUR_WALL_LEN => WallTiles::FourPlayer(value.tiles.try_into().expect("len 136")),
            THREE_WALL_LEN => WallTiles::ThreePlayer(value.tiles.try_into().expect("len 108")),
            len => return Err(CoreError::InvalidWallLength(len)),
        };
        Self::from_parts(storage, value.front, value.back)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::test_support::assert_round_trip;
    use crate::core::{TileSet, TileType};
    use serde_json::{json, Value};

    fn ordered_4p() -> [Tile; FOUR_WALL_LEN] {
        std::array::from_fn(|index| Tile::from_id(index as u8).expect("fixture index is 0..136"))
    }

    fn ordered_3p() -> [Tile; THREE_WALL_LEN] {
        TileSet::ThreePlayer
            .tiles()
            .collect::<Vec<_>>()
            .try_into()
            .expect("108 sanma tiles")
    }

    #[test]
    fn validates_length_and_permutation_without_sorting() {
        let mut order = ordered_4p();
        order.rotate_left(47);
        let mut wall = Wall::new(order).expect("valid rotated wall");
        assert_eq!(wall.mode(), GameMode::FourPlayer);
        assert!(wall.is_fresh());
        assert_eq!(wall.tiles(), &order);
        assert_eq!(wall.draw_live(), Ok(order[0]));
        assert!(!wall.is_fresh());
        assert_eq!(wall.draw_rinshan(), Ok(order[135]));
        assert_eq!(wall.tiles(), &order);
        assert_eq!(
            Wall::new(&order[..135]),
            Err(CoreError::InvalidWallLength(135))
        );
        let mut too_many = order.to_vec();
        too_many.push(order[0]);
        assert_eq!(Wall::new(too_many), Err(CoreError::InvalidWallLength(137)));
        order[135] = order[0];
        assert_eq!(Wall::new(order), Err(CoreError::DuplicateTile(order[0])));
    }

    #[test]
    fn sanma_wall_rejects_excluded_manzu_and_tracks_eight_rinshan_draws() {
        let mut order = ordered_3p();
        order.rotate_left(19);
        let mut wall = Wall::new(order).expect("valid 3p wall");
        assert_eq!(wall.mode(), GameMode::ThreePlayer);
        assert!(wall.is_fresh());
        assert_eq!((wall.front(), wall.back(), wall.live_end()), (0, 107, 94));
        assert_eq!(wall.live_remaining(), 94);
        assert_eq!(wall.rinshan_remaining(), 8);

        for i in 0..8 {
            assert_eq!(wall.draw_rinshan(), Ok(order[107 - i]));
            assert_eq!(wall.rinshan_remaining(), 7 - i);
            assert_eq!(wall.live_end(), 93 - i);
        }
        assert_eq!(wall.draw_rinshan(), Err(CoreError::RinshanEmpty));
        assert_eq!(wall.live_end(), 86);
        for i in 0..5 {
            assert_eq!(wall.dora_indicator(i), Some(order[99 - 2 * i]));
            assert_eq!(wall.ura_indicator(i), Some(order[98 - 2 * i]));
        }
        assert_round_trip(&wall);

        let mut bad = ordered_3p();
        let man5 = TileType::MAN_5.with_copy(0).unwrap();
        bad[0] = man5;
        assert_eq!(Wall::new(bad), Err(CoreError::InvalidWallTile(man5)));
        assert_eq!(
            Wall::new_for_mode(GameMode::ThreePlayer, ordered_4p()),
            Err(CoreError::InvalidWallLength(136))
        );
    }

    #[test]
    fn front_back_dead_wall_and_indicators_stay_disjoint() {
        let order = ordered_4p();
        for replacement_count in 0..=4 {
            let mut wall = Wall::new(order).expect("valid wall");
            assert_eq!((wall.front(), wall.back(), wall.live_end()), (0, 135, 122));
            for i in 0..replacement_count {
                assert_eq!(wall.draw_live(), Ok(order[i]));
                assert_eq!(wall.draw_rinshan(), Ok(order[135 - i]));
                assert_eq!(wall.live_remaining(), 122 - 2 * (i + 1));
                assert_eq!(wall.rinshan_remaining(), 4 - i - 1);
            }
            assert_eq!(wall.live_end(), 122 - replacement_count);
            for &tile in &order[wall.front()..wall.live_end()] {
                assert_eq!(wall.draw_live(), Ok(tile));
            }
            assert_eq!(wall.live_remaining(), 0);
            let before = wall.clone();
            assert_eq!(wall.draw_live(), Err(CoreError::LiveWallEmpty));
            let expected_error = if replacement_count == 4 {
                CoreError::RinshanEmpty
            } else {
                CoreError::LiveWallEmpty
            };
            assert_eq!(wall.draw_rinshan(), Err(expected_error));
            assert_eq!(wall, before);
            for i in 0..5 {
                assert_eq!(wall.dora_indicator(i), Some(order[131 - 2 * i]));
                assert_eq!(wall.ura_indicator(i), Some(order[130 - 2 * i]));
            }
            for i in [5, usize::MAX] {
                assert_eq!(wall.dora_indicator(i), None);
                assert_eq!(wall.ura_indicator(i), None);
            }
            assert_round_trip(&wall);
        }
    }

    #[test]
    fn last_live_tile_can_be_moved_into_the_dead_wall() {
        let order = ordered_4p();
        let mut wall = Wall::new(order).expect("valid wall");
        for &tile in &order[..121] {
            assert_eq!(wall.draw_live(), Ok(tile));
        }
        assert_eq!(wall.live_remaining(), 1);
        assert_eq!(wall.draw_rinshan(), Ok(order[135]));
        assert_eq!(wall.live_remaining(), 0);
        assert_eq!(wall.rinshan_remaining(), 3);
        assert_eq!(wall.draw_live(), Err(CoreError::LiveWallEmpty));
    }

    #[test]
    fn exhausted_rinshan_does_not_consume_a_live_tile() {
        let order = ordered_4p();
        let mut wall = Wall::new(order).expect("valid wall");
        for &tile in order[132..136].iter().rev() {
            assert_eq!(wall.draw_rinshan(), Ok(tile));
        }
        assert_eq!(wall.draw_rinshan(), Err(CoreError::RinshanEmpty));
        assert_eq!(wall.live_remaining(), 118);
        assert_eq!(wall.draw_live(), Ok(order[0]));
    }

    #[test]
    fn serde_restores_next_draws_and_checks_all_pointer_bounds() {
        let mut wall = Wall::new(ordered_4p()).expect("valid wall");
        wall.draw_live().expect("live tile");
        wall.draw_rinshan().expect("replacement tile");
        let encoded = serde_json::to_value(&wall).expect("serialize wall");
        let mut restored: Wall = serde_json::from_value(encoded.clone()).expect("restore wall");
        assert_eq!(restored.draw_live(), wall.draw_live());
        assert_eq!(restored.draw_rinshan(), wall.draw_rinshan());

        for (back, live_end) in [(135, 122), (134, 121), (133, 120), (132, 119), (131, 118)] {
            let mut value = encoded.clone();
            value["back"] = json!(back);
            value["front"] = json!(live_end);
            assert!(serde_json::from_value::<Wall>(value.clone()).is_ok());
            value["front"] = json!(live_end + 1);
            assert!(serde_json::from_value::<Wall>(value).is_err());
        }
        for back in [0, 130, 136, usize::MAX] {
            let mut value = encoded.clone();
            value["back"] = json!(back);
            assert!(serde_json::from_value::<Wall>(value).is_err());
        }
        for key in ["tiles", "front", "back"] {
            let mut value = encoded.clone();
            value.as_object_mut().expect("wall object").remove(key);
            assert!(serde_json::from_value::<Wall>(value).is_err());
        }
        let mut duplicate = encoded.clone();
        duplicate["tiles"][135] = json!(0);
        assert!(serde_json::from_value::<Wall>(duplicate).is_err());
        let mut invalid_tile = encoded.clone();
        invalid_tile["tiles"][0] = json!(136);
        assert!(serde_json::from_value::<Wall>(invalid_tile).is_err());
        let mut short = encoded.clone();
        short["tiles"] = json!([]);
        assert!(serde_json::from_value::<Wall>(short).is_err());
        let mut unknown = encoded;
        unknown["extra"] = Value::Bool(true);
        assert!(serde_json::from_value::<Wall>(unknown).is_err());
    }

    #[test]
    fn tile_sequence_round_trips_three_red_four_player_and_four_red_three_player() {
        let four = Wall::new(ordered_4p()).expect("valid 4p wall");
        let encoded_4p = four.to_tile_sequence(|t| {
            t.copy_index() == 0 && t.tile_type().is_number() && t.tile_type().ordinal() == 5
        });
        assert_eq!(encoded_4p.len(), 272);
        let decoded_4p = Wall::from_tile_sequence(GameMode::FourPlayer, &encoded_4p)
            .expect("parse 4p tile sequence");
        assert_eq!(
            decoded_4p.to_tile_sequence(|t| t.copy_index() == 0
                && t.tile_type().is_number()
                && t.tile_type().ordinal() == 5),
            encoded_4p
        );
        // 统一王牌按幢成对布局：第 0 组表/里指示牌在 131 / 130
        assert_eq!(decoded_4p.dora_indicator(0), Some(decoded_4p.tiles()[131]));
        assert_eq!(decoded_4p.ura_indicator(0), Some(decoded_4p.tiles()[130]));

        // 三麻四赤（2 张赤 5p + 2 张赤 5s）
        let three = Wall::new(ordered_3p()).expect("valid 3p wall");
        let is_four_red = |t: Tile| {
            t.copy_index() < 2 && matches!(t.tile_type(), TileType::PIN_5 | TileType::SOU_5)
        };
        let encoded_3p = three.to_tile_sequence(is_four_red);
        assert_eq!(encoded_3p.len(), 216);
        let decoded_3p = Wall::from_tile_sequence(GameMode::ThreePlayer, &encoded_3p)
            .expect("parse 3p tile sequence");
        assert_eq!(decoded_3p.to_tile_sequence(is_four_red), encoded_3p);
        assert_eq!(
            decoded_3p
                .tiles()
                .iter()
                .filter(|&&t| is_four_red(t))
                .count(),
            4
        );

        assert!(matches!(
            Wall::from_tile_sequence(GameMode::FourPlayer, "1m"),
            Err(CoreError::InvalidWallLength(1))
        ));
        assert!(matches!(
            Wall::from_tile_sequence(GameMode::FourPlayer, "1"),
            Err(CoreError::InvalidTileSequence(_))
        ));
    }
}

use serde::{Deserialize, Serialize};

use crate::core::{Tile, TileSet, TileType};
use crate::rules::{AgariRules, UraDora};

use super::yaku::AgariContextView;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoraHan {
    pub omote: u8,
    pub aka: u8,
    pub ura: u8,
    pub kita: u8,
}

impl DoraHan {
    pub fn total(&self) -> u16 {
        u16::from(self.omote) + u16::from(self.aka) + u16::from(self.ura) + u16::from(self.kita)
    }
}

pub(super) fn dora_from_indicator(indicator: TileType, tile_set: TileSet) -> TileType {
    if tile_set == TileSet::ThreePlayer {
        match indicator {
            TileType::MAN_1 => return TileType::MAN_9,
            TileType::MAN_9 => return TileType::MAN_1,
            _ => {}
        }
    }
    let suit = indicator.suit();
    let count = suit.tile_type_count() as u32;
    let next = (u32::from(indicator.ordinal()) % count + 1) as u8;
    TileType::from_suit_ordinal(suit, next).expect("wrapped ordinal belongs to the same suit")
}

fn indicator_han(tiles: &[Tile], kita: &[Tile], indicators: &[Tile], tile_set: TileSet) -> u8 {
    indicators
        .iter()
        .map(|indicator| {
            let target = dora_from_indicator(indicator.tile_type(), tile_set);
            tiles
                .iter()
                .chain(kita)
                .filter(|tile| tile.tile_type() == target)
                .count() as u8
        })
        .sum()
}

/// Counts dora across `tiles` (concealed hand, all meld tiles, and the winning tile).
/// In 3-player mahjong, declared kita tiles add `kita` dora han and also count toward
/// omote/ura dora whenever West is a dora indicator.
pub(super) fn count_dora(
    tiles: &[Tile],
    context: &AgariContextView<'_>,
    rules: &AgariRules,
) -> DoraHan {
    let tile_set = context.mode.tile_set();
    let ura_limit = match (context.riichi.is_active(), rules.ura_dora) {
        (false, _) | (_, UraDora::Disabled) => 0,
        (true, UraDora::FirstIndicator) => 1,
        (true, UraDora::AllRevealed) => context.dora_indicators.len(),
    };
    let ura_count = ura_limit
        .min(context.dora_indicators.len())
        .min(context.ura_indicators.len());

    DoraHan {
        omote: indicator_han(tiles, context.kita, context.dora_indicators, tile_set),
        aka: tiles.iter().filter(|tile| rules.is_aka(**tile)).count() as u8,
        ura: indicator_han(
            tiles,
            context.kita,
            &context.ura_indicators[..ura_count],
            tile_set,
        ),
        kita: context.kita.len() as u8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algorithm::{AgariContext, AgariMethod, AgariRiichi};
    use crate::core::{GameMode, Suit};
    use crate::rules::{AkaDora, AkaTileSet, GameConfig, GameLength};

    fn copy(kind: TileType, index: u8) -> Tile {
        kind.with_copy(index).expect("valid copy")
    }

    #[test]
    fn indicator_cycles_are_independent() {
        for (last, first) in [
            (TileType::MAN_9, TileType::MAN_1),
            (TileType::PIN_9, TileType::PIN_1),
            (TileType::SOU_9, TileType::SOU_1),
            (TileType::NORTH, TileType::EAST),
            (TileType::CHUN, TileType::HAKU),
        ] {
            assert_eq!(dora_from_indicator(last, TileSet::FourPlayer), first);
        }
        for suit in [Suit::Man, Suit::Pin, Suit::Sou, Suit::Wind, Suit::Dragon] {
            let types: Vec<_> = suit.tile_types().collect();
            for (i, &kind) in types.iter().enumerate() {
                assert_eq!(
                    dora_from_indicator(kind, TileSet::FourPlayer),
                    types[(i + 1) % types.len()]
                );
            }
        }

        // 三麻下 1m 与 9m 互为指示牌与宝牌，其余花色同四麻（西 -> 北）。
        assert_eq!(
            dora_from_indicator(TileType::MAN_1, TileSet::ThreePlayer),
            TileType::MAN_9
        );
        assert_eq!(
            dora_from_indicator(TileType::MAN_9, TileSet::ThreePlayer),
            TileType::MAN_1
        );
        assert_eq!(
            dora_from_indicator(TileType::PIN_9, TileSet::ThreePlayer),
            TileType::PIN_1
        );
        assert_eq!(
            dora_from_indicator(TileType::WEST, TileSet::ThreePlayer),
            TileType::NORTH
        );
    }

    #[test]
    fn repeated_indicators_red_fives_and_all_three_ura_modes() {
        let tiles = [
            copy(TileType::MAN_5, 0),
            copy(TileType::MAN_5, 1),
            copy(TileType::HAKU, 0),
        ];
        let mut context = AgariContext {
            mode: GameMode::FourPlayer,
            round_wind: TileType::EAST,
            seat_wind: TileType::SOUTH,
            method: AgariMethod::Ron,
            riichi: AgariRiichi::Normal { ippatsu: false },
            kita: Vec::new(),
            dora_indicators: vec![copy(TileType::MAN_4, 0), copy(TileType::MAN_4, 1)],
            ura_indicators: vec![copy(TileType::CHUN, 0), copy(TileType::MAN_4, 2)],
        };
        let mut rules = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan).agari;
        rules.aka_dora = AkaDora::STANDARD_FOUR_PLAYER;

        for (mode, expected) in [
            (UraDora::Disabled, 0),
            (UraDora::FirstIndicator, 1),
            (UraDora::AllRevealed, 3),
        ] {
            rules.ura_dora = mode;
            let dora = count_dora(&tiles, &AgariContextView::from(&context), &rules);
            assert_eq!(
                dora,
                DoraHan {
                    omote: 4,
                    aka: 1,
                    ura: expected,
                    kita: 0
                }
            );
            assert_eq!(dora.total(), 5 + u16::from(expected));
        }

        context.riichi = AgariRiichi::None;
        rules.aka_dora = AkaDora::Disabled;
        assert_eq!(
            count_dora(&tiles, &AgariContextView::from(&context), &rules),
            DoraHan {
                omote: 4,
                aka: 0,
                ura: 0,
                kita: 0
            }
        );
    }

    #[test]
    fn configurable_aka_supports_sanma_four_red_and_custom_tiles() {
        let tiles = [
            copy(TileType::PIN_5, 0),
            copy(TileType::PIN_5, 1),
            copy(TileType::SOU_5, 1),
            copy(TileType::PIN_3, 0),
        ];
        let context = AgariContext {
            mode: GameMode::ThreePlayer,
            round_wind: TileType::EAST,
            seat_wind: TileType::SOUTH,
            method: AgariMethod::Ron,
            riichi: AgariRiichi::None,
            kita: Vec::new(),
            dora_indicators: Vec::new(),
            ura_indicators: Vec::new(),
        };
        let mut rules = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan).agari;
        rules.aka_dora = AkaDora::THREE_PLAYER_FOUR_RED;
        assert_eq!(
            count_dora(&tiles, &AgariContextView::from(&context), &rules).aka,
            3
        );

        rules.aka_dora = AkaDora::Custom(AkaTileSet::EMPTY.with(copy(TileType::PIN_3, 0)));
        assert_eq!(
            count_dora(&tiles, &AgariContextView::from(&context), &rules).aka,
            1
        );
    }

    #[test]
    fn sanma_kita_counts_as_kita_and_indicator_dora() {
        let tiles = [
            copy(TileType::MAN_9, 0),
            copy(TileType::PIN_5, 0),
            copy(TileType::NORTH, 0),
        ];
        let context = AgariContext {
            mode: GameMode::ThreePlayer,
            round_wind: TileType::EAST,
            seat_wind: TileType::SOUTH,
            method: AgariMethod::Ron,
            riichi: AgariRiichi::Normal { ippatsu: false },
            kita: vec![copy(TileType::NORTH, 1), copy(TileType::NORTH, 2)],
            dora_indicators: vec![copy(TileType::MAN_1, 0), copy(TileType::WEST, 0)],
            ura_indicators: vec![copy(TileType::WEST, 1), copy(TileType::PIN_1, 0)],
        };
        let rules = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan).agari;
        let dora = count_dora(&tiles, &AgariContextView::from(&context), &rules);
        // omote: 1m->9m (1) + west->north (1 in hand + 2 in kita = 3) = 4
        // aka: 5p#0 = 1
        // ura: west->north (1 in hand + 2 in kita = 3) = 3
        // kita: 2
        assert_eq!(
            dora,
            DoraHan {
                omote: 4,
                aka: 1,
                ura: 3,
                kita: 2
            }
        );
        assert_eq!(dora.total(), 10);
    }
}

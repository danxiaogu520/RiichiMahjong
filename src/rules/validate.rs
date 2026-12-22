use std::fmt;

use serde::{Deserialize, Serialize};

use crate::core::{Tile, TileType};

use super::{AkaDora, DealerStop, GameConfig, GameMode, PlacementBonus, RankTies, TieRemainder};

/// Abortive draw kinds restricted to 4-player games (forbidden in 3-player mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbortiveDrawKind {
    FourWindDiscards,
    FourRiichi,
    TripleRon,
}

impl AbortiveDrawKind {
    const fn field_name(self) -> &'static str {
        match self {
            Self::FourWindDiscards => "four_wind_discards",
            Self::FourRiichi => "four_riichi",
            Self::TripleRon => "triple_ron",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum RulesError {
    ZeroHonbaPoints,
    EmptyAkaDora,
    InvalidAkaCount {
        man: u8,
        pin: u8,
        sou: u8,
    },
    AkaTileOutsideMode {
        mode: GameMode,
        tile: Tile,
    },
    IndivisibleNotenPool {
        mode: GameMode,
        points: u32,
    },
    MissingTargetPoints,
    UnusedTargetPoints,
    KitaRequiresThreePlayer,
    UnsupportedAbortiveDraw {
        kind: AbortiveDrawKind,
    },
    PlacementModeMismatch {
        expected: GameMode,
        found: GameMode,
    },
    InvalidTieUnit {
        points: i32,
        /// 1-based placement (`1..=player_count`).
        place: usize,
        /// `None` for fixed placement tables; `Some(k)` for floating-uma row `k` (`0..=player_count`).
        #[serde(deserialize_with = "Option::<usize>::deserialize")]
        floating_count: Option<usize>,
    },
}

impl fmt::Display for RulesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroHonbaPoints => f.write_str(
                "settlement.honba.ron and settlement.honba.tsumo_per_payer must be positive when present; use null for no honba",
            ),
            Self::EmptyAkaDora => f.write_str(
                "agari.aka_dora must contain at least one tile when enabled; use disabled otherwise",
            ),
            Self::InvalidAkaCount { man, pin, sou } => write!(
                f,
                "agari.aka_dora.red_fives ({man}, {pin}, {sou}) exceeds four copies per suit"
            ),
            Self::AkaTileOutsideMode { mode, tile } => write!(
                f,
                "aka tile {} ({}) does not belong to {mode:?}",
                tile.id(),
                tile.tile_type()
            ),
            Self::IndivisibleNotenPool { mode, points } => match mode {
                GameMode::FourPlayer => write!(
                    f,
                    "settlement.noten_pool ({points}) must be divisible by both 2 and 3 in four-player mode"
                ),
                GameMode::ThreePlayer => write!(
                    f,
                    "settlement.noten_pool ({points}) must be divisible by 2 in three-player mode"
                ),
            },
            Self::MissingTargetPoints => f.write_str(
                "end.target_points is required by extend_one_wind or a first_at_target dealer stop",
            ),
            Self::UnusedTargetPoints => f.write_str(
                "end.target_points must be null when neither extension nor a dealer stop uses it",
            ),
            Self::KitaRequiresThreePlayer => {
                f.write_str("agari.kita is only supported in three-player mode")
            }
            Self::UnsupportedAbortiveDraw { kind } => write!(
                f,
                "play.abortive_draw.{} is not supported in three-player mode",
                kind.field_name()
            ),
            Self::PlacementModeMismatch { expected, found } => write!(
                f,
                "ranking.placement is configured for {found:?}, expected {expected:?}"
            ),
            Self::InvalidTieUnit { points, place, floating_count } => {
                if let Some(count) = floating_count {
                    write!(f, "ranking.placement.by_floating_count.by_count[{count}]")?;
                } else {
                    f.write_str("ranking.placement.fixed")?;
                }
                write!(f, " has {points} points at place {place}; expected a multiple of 100")
            }
        }
    }
}

impl std::error::Error for RulesError {}

impl GameConfig {
    /// Validates internal consistency across all rule fields (custom hybrid rule sets are supported).
    pub fn validate(&self) -> Result<(), RulesError> {
        if self.mode == GameMode::FourPlayer && self.agari.kita {
            return Err(RulesError::KitaRequiresThreePlayer);
        }

        if self.mode == GameMode::ThreePlayer {
            let abort = self.play.abortive_draw;
            if abort.four_wind_discards {
                return Err(RulesError::UnsupportedAbortiveDraw {
                    kind: AbortiveDrawKind::FourWindDiscards,
                });
            }
            if abort.four_riichi {
                return Err(RulesError::UnsupportedAbortiveDraw {
                    kind: AbortiveDrawKind::FourRiichi,
                });
            }
            if abort.triple_ron {
                return Err(RulesError::UnsupportedAbortiveDraw {
                    kind: AbortiveDrawKind::TripleRon,
                });
            }
        }

        match self.agari.aka_dora {
            AkaDora::Disabled => {}
            AkaDora::RedFives { man, pin, sou } => {
                if man > 4 || pin > 4 || sou > 4 {
                    return Err(RulesError::InvalidAkaCount { man, pin, sou });
                }
                if man == 0 && pin == 0 && sou == 0 {
                    return Err(RulesError::EmptyAkaDora);
                }
                if self.mode == GameMode::ThreePlayer && man > 0 {
                    return Err(RulesError::AkaTileOutsideMode {
                        mode: self.mode,
                        tile: TileType::MAN_5.with_copy(0).expect("valid 5m copy"),
                    });
                }
            }
            AkaDora::Custom(set) => {
                if set.is_empty() {
                    return Err(RulesError::EmptyAkaDora);
                }
                let tile_set = self.mode.tile_set();
                for tile in set.iter() {
                    if !tile_set.contains_tile(tile) {
                        return Err(RulesError::AkaTileOutsideMode {
                            mode: self.mode,
                            tile,
                        });
                    }
                }
            }
        }

        if let Some(honba) = self.settlement.honba {
            if honba.ron == 0 || honba.tsumo_per_payer == 0 {
                return Err(RulesError::ZeroHonbaPoints);
            }
        }

        let noten_pool = self.settlement.noten_pool;
        let divisor = match self.mode {
            GameMode::FourPlayer => 6,
            GameMode::ThreePlayer => 2,
        };
        if !noten_pool.is_multiple_of(divisor) {
            return Err(RulesError::IndivisibleNotenPool {
                mode: self.mode,
                points: noten_pool,
            });
        }

        let last_dealer = self.end.last_dealer;
        let uses_target = self.end.extend_one_wind
            || last_dealer.on_agari == DealerStop::FirstAtTarget
            || last_dealer.on_tenpai == DealerStop::FirstAtTarget;
        match (uses_target, self.end.target_points) {
            (true, None) => return Err(RulesError::MissingTargetPoints),
            (false, Some(_)) => return Err(RulesError::UnusedTargetPoints),
            _ => {}
        }

        let placement_mode = self.ranking.placement.mode();
        if placement_mode != self.mode {
            return Err(RulesError::PlacementModeMismatch {
                expected: self.mode,
                found: placement_mode,
            });
        }

        if self.ranking.ties == RankTies::Share(TieRemainder::SeatOrder) {
            match &self.ranking.placement {
                PlacementBonus::Fixed(row) => validate_tie_units(row.as_slice(), None)?,
                PlacementBonus::ByFloatingCount { by_count, .. } => {
                    for floating_count in 0..by_count.row_count() {
                        let row = by_count.row(floating_count).expect("row within bounds");
                        validate_tie_units(row, Some(floating_count))?;
                    }
                }
            }
        }

        Ok(())
    }
}

fn validate_tie_units(points: &[i32], floating_count: Option<usize>) -> Result<(), RulesError> {
    for (index, &points) in points.iter().enumerate() {
        if points.rem_euclid(100) != 0 {
            return Err(RulesError::InvalidTieUnit {
                points,
                place: index + 1,
                floating_count,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{
        AkaTileSet, DoubleYakumanRules, FloatingBonus, GameLength, HonbaRules, LastDealerRules,
        PlacementRow,
    };
    use serde_json::json;

    #[test]
    fn zero_honba_is_distinct_from_no_honba() {
        let mut config = GameConfig::npm();
        config.settlement.honba = Some(HonbaRules {
            ron: 0,
            tsumo_per_payer: 100,
        });
        assert_eq!(config.validate(), Err(RulesError::ZeroHonbaPoints));
        config.settlement.honba = Some(HonbaRules {
            ron: 300,
            tsumo_per_payer: 0,
        });
        assert_eq!(config.validate(), Err(RulesError::ZeroHonbaPoints));
        config.settlement.honba = None;
        assert_eq!(config.validate(), Ok(()));
        config.settlement.honba = Some(HonbaRules {
            ron: 300,
            tsumo_per_payer: 100,
        });
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn aka_dora_rules_validate_counts_emptiness_and_mode_tiles() {
        let mut four = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
        four.agari.aka_dora = AkaDora::RedFives {
            man: 0,
            pin: 0,
            sou: 0,
        };
        assert_eq!(four.validate(), Err(RulesError::EmptyAkaDora));
        four.agari.aka_dora = AkaDora::RedFives {
            man: 1,
            pin: 5,
            sou: 1,
        };
        assert_eq!(
            four.validate(),
            Err(RulesError::InvalidAkaCount {
                man: 1,
                pin: 5,
                sou: 1
            })
        );
        four.agari.aka_dora = AkaDora::Custom(AkaTileSet::EMPTY);
        assert_eq!(four.validate(), Err(RulesError::EmptyAkaDora));
        let red_3p = TileType::PIN_3.with_copy(0).unwrap();
        four.agari.aka_dora = AkaDora::Custom(AkaTileSet::EMPTY.with(red_3p));
        assert_eq!(four.validate(), Ok(()));

        let mut sanma = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
        sanma.agari.aka_dora = AkaDora::THREE_PLAYER_FOUR_RED;
        assert_eq!(sanma.validate(), Ok(()));
        sanma.agari.aka_dora = AkaDora::STANDARD_FOUR_PLAYER;
        assert_eq!(
            sanma.validate(),
            Err(RulesError::AkaTileOutsideMode {
                mode: GameMode::ThreePlayer,
                tile: TileType::MAN_5.with_copy(0).unwrap(),
            })
        );
        let excluded = TileType::MAN_3.with_copy(0).unwrap();
        sanma.agari.aka_dora = AkaDora::Custom(AkaTileSet::EMPTY.with(excluded));
        assert_eq!(
            sanma.validate(),
            Err(RulesError::AkaTileOutsideMode {
                mode: GameMode::ThreePlayer,
                tile: excluded,
            })
        );
    }

    #[test]
    fn noten_pool_must_split_evenly_for_every_tenpai_count() {
        let mut config = GameConfig::npm();
        for points in [1, 2, 3, 4, 5, 1_000, u32::MAX] {
            config.settlement.noten_pool = points;
            assert_eq!(
                config.validate(),
                Err(RulesError::IndivisibleNotenPool {
                    mode: GameMode::FourPlayer,
                    points,
                })
            );
        }
        for points in [0, 6, 600, 3_000, u32::MAX - 3] {
            config.settlement.noten_pool = points;
            assert_eq!(config.validate(), Ok(()), "{points}");
        }

        let mut sanma = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
        for points in [1, 3, 5, 1_001, u32::MAX] {
            sanma.settlement.noten_pool = points;
            assert_eq!(
                sanma.validate(),
                Err(RulesError::IndivisibleNotenPool {
                    mode: GameMode::ThreePlayer,
                    points,
                })
            );
        }
        for points in [0, 2, 1_000, 2_000, 3_000] {
            sanma.settlement.noten_pool = points;
            assert_eq!(sanma.validate(), Ok(()), "3p {points}");
        }
    }

    #[test]
    fn mode_specific_rules_are_enforced() {
        let mut four = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
        four.agari.kita = true;
        assert_eq!(four.validate(), Err(RulesError::KitaRequiresThreePlayer));

        let mut four_bad_placement = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
        four_bad_placement.ranking.placement =
            PlacementBonus::Fixed(PlacementRow::Three([15_000, 0, -15_000]));
        assert_eq!(
            four_bad_placement.validate(),
            Err(RulesError::PlacementModeMismatch {
                expected: GameMode::FourPlayer,
                found: GameMode::ThreePlayer,
            })
        );

        let mut three = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
        three.agari.kita = false;
        assert_eq!(three.validate(), Ok(()));

        three.play.abortive_draw.four_wind_discards = true;
        assert_eq!(
            three.validate(),
            Err(RulesError::UnsupportedAbortiveDraw {
                kind: AbortiveDrawKind::FourWindDiscards,
            })
        );
        three.play.abortive_draw.four_wind_discards = false;

        three.play.abortive_draw.four_riichi = true;
        assert_eq!(
            three.validate(),
            Err(RulesError::UnsupportedAbortiveDraw {
                kind: AbortiveDrawKind::FourRiichi,
            })
        );
        three.play.abortive_draw.four_riichi = false;

        three.play.abortive_draw.triple_ron = true;
        assert_eq!(
            three.validate(),
            Err(RulesError::UnsupportedAbortiveDraw {
                kind: AbortiveDrawKind::TripleRon,
            })
        );
        three.play.abortive_draw.triple_ron = false;

        three.ranking.placement =
            PlacementBonus::Fixed(PlacementRow::Four([15_000, 5_000, -5_000, -15_000]));
        assert_eq!(
            three.validate(),
            Err(RulesError::PlacementModeMismatch {
                expected: GameMode::ThreePlayer,
                found: GameMode::FourPlayer,
            })
        );
    }

    #[test]
    fn every_target_consumer_requires_a_target_independently() {
        let mut config = GameConfig::npm();
        for extension in [false, true] {
            for on_agari in [
                DealerStop::Disabled,
                DealerStop::First,
                DealerStop::FirstAtTarget,
            ] {
                for on_tenpai in [
                    DealerStop::Disabled,
                    DealerStop::First,
                    DealerStop::FirstAtTarget,
                ] {
                    config.end.extend_one_wind = extension;
                    config.end.last_dealer = LastDealerRules {
                        on_agari,
                        on_tenpai,
                    };
                    let needs_target =
                        extension || [on_agari, on_tenpai].contains(&DealerStop::FirstAtTarget);

                    config.end.target_points = None;
                    let expected = if needs_target {
                        Err(RulesError::MissingTargetPoints)
                    } else {
                        Ok(())
                    };
                    assert_eq!(config.validate(), expected);

                    config.end.target_points = Some(30_000);
                    let expected = if needs_target {
                        Ok(())
                    } else {
                        Err(RulesError::UnusedTargetPoints)
                    };
                    assert_eq!(config.validate(), expected);
                }
            }
        }
    }

    #[test]
    fn fixed_table_reports_the_actual_place_and_points() {
        let mut config = GameConfig::m_league();
        for (index, invalid) in [1, -1, 123, -199].into_iter().enumerate() {
            let mut points = [0; 4];
            points[index] = invalid;
            config.ranking.placement = PlacementBonus::Fixed(PlacementRow::Four(points));
            let error = config.validate().expect_err("non-hundred placement");
            assert_eq!(
                error,
                RulesError::InvalidTieUnit {
                    points: invalid,
                    place: index + 1,
                    floating_count: None,
                }
            );
            let message = error.to_string();
            assert!(message.contains("ranking.placement.fixed"));
            assert!(message.contains(&format!("place {}", index + 1)));
        }
        config.ranking.placement = PlacementBonus::Fixed(PlacementRow::Four([100, 0, -100, -200]));
        assert_eq!(config.validate(), Ok(()));

        let mut sanma = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
        sanma.ranking.ties = RankTies::Share(TieRemainder::SeatOrder);
        sanma.ranking.placement = PlacementBonus::Fixed(PlacementRow::Three([100, 50, -150]));
        assert_eq!(
            sanma.validate(),
            Err(RulesError::InvalidTieUnit {
                points: 50,
                place: 2,
                floating_count: None,
            })
        );
    }

    #[test]
    fn floating_table_reports_each_possible_row_and_place() {
        let mut config = GameConfig::jpml_official();
        config.ranking.ties = RankTies::Share(TieRemainder::SeatOrder);
        for row in 0..5 {
            for column in 0..4 {
                let mut by_count = [[0; 4]; 5];
                by_count[row][column] = -101;
                config.ranking.placement = PlacementBonus::ByFloatingCount {
                    threshold: 30_000,
                    by_count: FloatingBonus::Four(by_count),
                };
                let error = config.validate().expect_err("non-hundred placement");
                assert_eq!(
                    error,
                    RulesError::InvalidTieUnit {
                        points: -101,
                        place: column + 1,
                        floating_count: Some(row),
                    }
                );
                let message = error.to_string();
                assert!(message.contains(&format!("by_count[{row}]")));
                assert!(message.contains(&format!("place {}", column + 1)));
            }
        }
    }

    #[test]
    fn tie_units_at_both_i32_limits_report_the_exact_entry() {
        let mut config = GameConfig::m_league();
        config.ranking.ties = RankTies::Share(TieRemainder::SeatOrder);
        let low = i32::MIN / 100 * 100;
        let high = i32::MAX / 100 * 100;
        config.ranking.placement = PlacementBonus::Fixed(PlacementRow::Four([high, 0, 0, low]));
        assert_eq!(config.validate(), Ok(()));

        for invalid in [i32::MIN, i32::MAX] {
            config.ranking.placement =
                PlacementBonus::Fixed(PlacementRow::Four([high, invalid, 0, low]));
            assert_eq!(
                config.validate(),
                Err(RulesError::InvalidTieUnit {
                    points: invalid,
                    place: 2,
                    floating_count: None,
                })
            );

            let mut by_count = [[high, 0, 0, low]; 5];
            by_count[4][2] = invalid;
            config.ranking.placement = PlacementBonus::ByFloatingCount {
                threshold: 30_000,
                by_count: FloatingBonus::Four(by_count),
            };
            assert_eq!(
                config.validate(),
                Err(RulesError::InvalidTieUnit {
                    points: invalid,
                    place: 3,
                    floating_count: Some(4),
                })
            );
        }
    }

    #[test]
    fn exact_sharing_and_seat_order_do_not_require_hundred_point_bonuses() {
        let mut config = GameConfig::m_league();
        config.ranking.placement = PlacementBonus::Fixed(PlacementRow::Four([101, 1, -1, -101]));
        for ties in [RankTies::Share(TieRemainder::Exact), RankTies::SeatOrder] {
            config.ranking.ties = ties;
            assert_eq!(config.validate(), Ok(()));
        }
    }

    #[test]
    fn unrelated_rule_choices_remain_independent() {
        let mut config = GameConfig::mu_league();
        config.length = GameLength::Tonpuu;
        config.settlement.noten_pool = 3_000;
        config.agari.double_yakuman = DoubleYakumanRules {
            suuankou_tanki: true,
            ..config.agari.double_yakuman
        };
        assert!(!config.agari.stack_yakuman);
        assert_eq!(config.validate(), Ok(()));

        config.settlement.noten_pool = 0;
        config.settlement.honba = Some(HonbaRules::STANDARD_FOUR_PLAYER);
        config.play.riichi.min_points = Some(0);
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn errors_have_readable_messages_and_strict_wire_payloads() {
        let errors = [
            RulesError::ZeroHonbaPoints,
            RulesError::EmptyAkaDora,
            RulesError::InvalidAkaCount {
                man: 5,
                pin: 1,
                sou: 1,
            },
            RulesError::AkaTileOutsideMode {
                mode: GameMode::ThreePlayer,
                tile: TileType::MAN_5.with_copy(0).unwrap(),
            },
            RulesError::IndivisibleNotenPool {
                mode: GameMode::FourPlayer,
                points: 3,
            },
            RulesError::IndivisibleNotenPool {
                mode: GameMode::ThreePlayer,
                points: 3,
            },
            RulesError::MissingTargetPoints,
            RulesError::UnusedTargetPoints,
            RulesError::KitaRequiresThreePlayer,
            RulesError::UnsupportedAbortiveDraw {
                kind: AbortiveDrawKind::FourWindDiscards,
            },
            RulesError::UnsupportedAbortiveDraw {
                kind: AbortiveDrawKind::FourRiichi,
            },
            RulesError::UnsupportedAbortiveDraw {
                kind: AbortiveDrawKind::TripleRon,
            },
            RulesError::PlacementModeMismatch {
                expected: GameMode::ThreePlayer,
                found: GameMode::FourPlayer,
            },
            RulesError::InvalidTieUnit {
                points: -1,
                place: 4,
                floating_count: None,
            },
            RulesError::InvalidTieUnit {
                points: 1,
                place: 1,
                floating_count: Some(0),
            },
        ];

        for error in errors {
            let as_error: &dyn std::error::Error = &error;
            assert!(!as_error.to_string().is_empty());
            assert!(as_error.source().is_none());
            let value = serde_json::to_value(&error).expect("serialize rule error");
            let decoded: RulesError =
                serde_json::from_value(value).expect("deserialize rule error");
            assert_eq!(decoded, error);
        }

        let missing = json!({"invalid_tie_unit": {"points": 1, "place": 2}});
        assert!(serde_json::from_value::<RulesError>(missing).is_err());
        let extra =
            json!({"indivisible_noten_pool": {"mode": "four_player", "points": 3, "extra": true}});
        assert!(serde_json::from_value::<RulesError>(extra).is_err());
    }
}

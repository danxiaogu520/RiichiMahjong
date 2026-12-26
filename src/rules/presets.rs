use serde::{Deserialize, Serialize};

use super::{
    AbortiveDrawRules, AgariRules, AkaDora, DealerOpening, DealerRepeat, DealerStop,
    DoubleYakumanRules, EndRules, FinalRiichiSticks, FloatingBonus, FuritenEnd, GameConfig,
    GameLength, GameMode, HonbaPayers, HonbaRules, KanDora, KanRevealPoint, KazoeLimit, KuikaeBan,
    LastDealerRules, MultiRonHonba, MultiRonRiichiSticks, PairFu, PaoHonba, PaoPriorSets,
    PaoRonPayment, PaoRules, PaoScope, PlacementBonus, PlacementRow, PlayRules, RankTies,
    RankingRules, RiichiAnkan, RiichiRules, RiichiStickSplit, RiichiWall, RonClaims, RonHonba,
    SettlementRules, TenpaiTiles, TieRemainder, Tobi, TsumoHonba, UraDora,
};

/// Built-in rule presets for 4-player Riichi Mahjong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FourPlayerPreset {
    Majsoul,
    Tenhou,
    RiichiCity,
    MLeague,
    JpmlOfficial,
    Npm,
    Saikouisen,
    SaikouisenClassic,
    MuLeague,
    MuCup,
    RmuA,
    RmuB,
    RmuM,
    Wrc,
    Ema,
}

impl FourPlayerPreset {
    /// All four-player presets in declaration order.
    pub fn all() -> impl ExactSizeIterator<Item = Self> + DoubleEndedIterator {
        Self::ALL.into_iter()
    }

    pub const ALL: [Self; 15] = [
        Self::Majsoul,
        Self::Tenhou,
        Self::RiichiCity,
        Self::MLeague,
        Self::JpmlOfficial,
        Self::Npm,
        Self::Saikouisen,
        Self::SaikouisenClassic,
        Self::MuLeague,
        Self::MuCup,
        Self::RmuA,
        Self::RmuB,
        Self::RmuM,
        Self::Wrc,
        Self::Ema,
    ];
}

/// Built-in rule presets for 3-player (sanma) Riichi Mahjong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ThreePlayerPreset {
    Majsoul,
    Tenhou,
    RiichiCity,
}

impl ThreePlayerPreset {
    /// All three-player presets in declaration order.
    pub fn all() -> impl ExactSizeIterator<Item = Self> + DoubleEndedIterator {
        Self::ALL.into_iter()
    }

    pub const ALL: [Self; 3] = [Self::Majsoul, Self::Tenhou, Self::RiichiCity];
}

/// Mode-typed rule preset preventing invalid combinations (such as 3-player + 4-player-only league rules)
/// at both compile time and deserialization time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RulePreset {
    FourPlayer(FourPlayerPreset),
    ThreePlayer(ThreePlayerPreset),
}

impl RulePreset {
    /// All built-in presets, four-player first, followed by three-player.
    pub fn all() -> impl DoubleEndedIterator<Item = Self> {
        FourPlayerPreset::all()
            .map(Self::FourPlayer)
            .chain(ThreePlayerPreset::all().map(Self::ThreePlayer))
    }

    pub const fn mode(self) -> GameMode {
        match self {
            Self::FourPlayer(_) => GameMode::FourPlayer,
            Self::ThreePlayer(_) => GameMode::ThreePlayer,
        }
    }
}

impl From<FourPlayerPreset> for RulePreset {
    fn from(preset: FourPlayerPreset) -> Self {
        Self::FourPlayer(preset)
    }
}

impl From<ThreePlayerPreset> for RulePreset {
    fn from(preset: ThreePlayerPreset) -> Self {
        Self::ThreePlayer(preset)
    }
}

const NO_DOUBLE_YAKUMAN: DoubleYakumanRules = DoubleYakumanRules {
    kokushi_juusanmen_machi: false,
    suuankou_tanki: false,
    chuuren_kyuumen_machi: false,
    daisuushii: false,
};

const ALL_DOUBLE_YAKUMAN: DoubleYakumanRules = DoubleYakumanRules {
    kokushi_juusanmen_machi: true,
    suuankou_tanki: true,
    chuuren_kyuumen_machi: true,
    daisuushii: true,
};

const NPM_AGARI: AgariRules = AgariRules {
    open_tanyao: true,
    ippatsu: true,
    aka_dora: AkaDora::Disabled,
    ura_dora: UraDora::AllRevealed,
    kiriage_mangan: true,
    kazoe_limit: KazoeLimit::Sanbaiman,
    double_yakuman: NO_DOUBLE_YAKUMAN,
    stack_yakuman: true,
    dealer_opening: DealerOpening::ActualDraw,
    double_wind_pair_fu: PairFu::Two,
    ryuuiisou_requires_hatsu: false,
    kokushi_rob_ankan: false,
    renhou_mangan: false,
    kita: false,
};

const MAJSOUL_AGARI: AgariRules = AgariRules {
    aka_dora: AkaDora::STANDARD_FOUR_PLAYER,
    kiriage_mangan: false,
    kazoe_limit: KazoeLimit::Yakuman,
    double_yakuman: ALL_DOUBLE_YAKUMAN,
    double_wind_pair_fu: PairFu::Four,
    kokushi_rob_ankan: true,
    ..NPM_AGARI
};

const CLASSIC_AGARI: AgariRules = AgariRules {
    ippatsu: false,
    ura_dora: UraDora::Disabled,
    kiriage_mangan: false,
    ..NPM_AGARI
};

const RMU_A_AGARI: AgariRules = AgariRules {
    kazoe_limit: KazoeLimit::Yakuman,
    ..NPM_AGARI
};

const NO_ABORTIVE_DRAWS: AbortiveDrawRules = AbortiveDrawRules {
    kyuushu_kyuuhai: false,
    four_wind_discards: false,
    four_riichi: false,
    four_kans: false,
    triple_ron: false,
};

const MAJSOUL_ABORTIVE_DRAWS: AbortiveDrawRules = AbortiveDrawRules {
    kyuushu_kyuuhai: true,
    four_wind_discards: true,
    four_riichi: true,
    four_kans: true,
    triple_ron: false,
};

const ALL_ABORTIVE_DRAWS: AbortiveDrawRules = AbortiveDrawRules {
    triple_ron: true,
    ..MAJSOUL_ABORTIVE_DRAWS
};

const SANMA_ABORTIVE_DRAWS: AbortiveDrawRules = AbortiveDrawRules {
    kyuushu_kyuuhai: true,
    four_wind_discards: false,
    four_riichi: false,
    four_kans: true,
    triple_ron: false,
};

const NPM_PLAY: PlayRules = PlayRules {
    ron: RonClaims::HeadBump,
    kan_dora: KanDora::BeforeRinshan,
    kuikae: KuikaeBan::SameTileAndSuji,
    riichi: RiichiRules {
        min_points: None,
        wall: RiichiWall::Any,
        ankan: RiichiAnkan::KeepShape,
    },
    tenpai_tiles: TenpaiTiles::IncludeOwnMelds,
    temporary_furiten_end: FuritenEnd::OwnDiscard,
    abortive_draw: NO_ABORTIVE_DRAWS,
};

const M_LEAGUE_PLAY: PlayRules = PlayRules {
    riichi: RiichiRules {
        wall: RiichiWall::LiveTileRemaining,
        ..NPM_PLAY.riichi
    },
    ..NPM_PLAY
};

const MAJSOUL_PLAY: PlayRules = PlayRules {
    ron: RonClaims::Multiple,
    kan_dora: KanDora::DelayedOpen {
        reveal_on_tsumo: false,
        reveal_previous: KanRevealPoint::BeforeNextDeclaration,
    },
    kuikae: KuikaeBan::SameTileAndSuji,
    riichi: RiichiRules {
        min_points: Some(1_000),
        wall: RiichiWall::OwnDrawRemaining,
        ankan: RiichiAnkan::KeepWaits,
    },
    tenpai_tiles: TenpaiTiles::ConcealedOnly,
    temporary_furiten_end: FuritenEnd::OwnDrawOrCall,
    abortive_draw: MAJSOUL_ABORTIVE_DRAWS,
};

const CLASSIC_PLAY: PlayRules = PlayRules {
    kan_dora: KanDora::Disabled,
    kuikae: KuikaeBan::Disabled,
    riichi: RiichiRules {
        ankan: RiichiAnkan::Disabled,
        ..M_LEAGUE_PLAY.riichi
    },
    ..M_LEAGUE_PLAY
};

const LIABLE_TSUMO_SOURCE_RON: HonbaPayers = HonbaPayers {
    tsumo: TsumoHonba::Liable,
    ron: RonHonba::SourceSeat,
};

const LIABILITY_HONBA: HonbaPayers = HonbaPayers {
    tsumo: TsumoHonba::Liable,
    ron: RonHonba::Liable,
};

const NO_PAO: PaoRules = PaoRules {
    daisangen: false,
    daisuushii: false,
    suukantsu_minkan: false,
    minkan_rinshan: false,
    prior_sets: PaoPriorSets::IncludeAnkan,
    scope: PaoScope::TriggeringYakuman,
    ron_payment: PaoRonPayment::SplitWithSourceSeat,
    honba: PaoHonba {
        single: LIABLE_TSUMO_SOURCE_RON,
        composite: LIABLE_TSUMO_SOURCE_RON,
    },
};

const MU_PAO: PaoRules = PaoRules {
    daisangen: true,
    daisuushii: true,
    ..NO_PAO
};

const MAJSOUL_PAO: PaoRules = PaoRules {
    honba: PaoHonba {
        single: LIABILITY_HONBA,
        composite: LIABILITY_HONBA,
    },
    ..MU_PAO
};

const M_LEAGUE_PAO: PaoRules = PaoRules {
    suukantsu_minkan: true,
    ..MAJSOUL_PAO
};

const NPM_SETTLEMENT: SettlementRules = SettlementRules {
    nagashi_mangan: false,
    noten_pool: 3_000,
    honba: Some(HonbaRules::STANDARD_FOUR_PLAYER),
    multi_ron_honba: MultiRonHonba::NearestWinner,
    multi_ron_riichi_sticks: MultiRonRiichiSticks::NearestWinner,
    pao: NO_PAO,
};

const MAJSOUL_SETTLEMENT: SettlementRules = SettlementRules {
    nagashi_mangan: true,
    pao: MAJSOUL_PAO,
    ..NPM_SETTLEMENT
};

const SANMA_SETTLEMENT: SettlementRules = SettlementRules {
    noten_pool: 2_000,
    honba: Some(HonbaRules::STANDARD_THREE_PLAYER),
    ..MAJSOUL_SETTLEMENT
};

const FIXED_END: EndRules = EndRules {
    repeat_on_dealer_agari: true,
    exhaustive_repeat: DealerRepeat::IfTenpai,
    repeat_on_abortive_draw: false,
    tobi: Tobi::Disabled,
    target_points: None,
    extend_one_wind: false,
    last_dealer: LastDealerRules {
        on_agari: DealerStop::Disabled,
        on_tenpai: DealerStop::Disabled,
    },
    final_riichi_sticks: FinalRiichiSticks::LeaveOnTable,
};

const RANKED_END: EndRules = EndRules {
    repeat_on_abortive_draw: true,
    tobi: Tobi::BelowZero,
    target_points: Some(30_000),
    extend_one_wind: true,
    last_dealer: LastDealerRules {
        on_agari: DealerStop::FirstAtTarget,
        on_tenpai: DealerStop::FirstAtTarget,
    },
    final_riichi_sticks: FinalRiichiSticks::FirstBySeat,
    ..FIXED_END
};

const SANMA_RANKED_END: EndRules = EndRules {
    target_points: Some(40_000),
    ..RANKED_END
};

const EXACT_TIES: RankTies = RankTies::Share(TieRemainder::Exact);

fn fixed_ranking_4p(return_points: i32, placement: [i32; 4], ties: RankTies) -> RankingRules {
    RankingRules {
        return_points,
        placement: PlacementBonus::Fixed(PlacementRow::Four(placement)),
        ties,
    }
}

fn fixed_ranking_3p(return_points: i32, placement: [i32; 3], ties: RankTies) -> RankingRules {
    RankingRules {
        return_points,
        placement: PlacementBonus::Fixed(PlacementRow::Three(placement)),
        ties,
    }
}

fn four_player(
    length: GameLength,
    starting_points: i32,
    agari: AgariRules,
    play: PlayRules,
    settlement: SettlementRules,
    end: EndRules,
    ranking: RankingRules,
) -> GameConfig {
    GameConfig {
        mode: GameMode::FourPlayer,
        length,
        starting_points,
        agari,
        play,
        settlement,
        end,
        ranking,
    }
}

fn three_player(
    length: GameLength,
    starting_points: i32,
    agari: AgariRules,
    play: PlayRules,
    settlement: SettlementRules,
    end: EndRules,
    ranking: RankingRules,
) -> GameConfig {
    GameConfig {
        mode: GameMode::ThreePlayer,
        length,
        starting_points,
        agari,
        play,
        settlement,
        end,
        ranking,
    }
}

fn hanchan_4p(
    starting_points: i32,
    agari: AgariRules,
    play: PlayRules,
    settlement: SettlementRules,
    end: EndRules,
    ranking: RankingRules,
) -> GameConfig {
    four_player(
        GameLength::Hanchan,
        starting_points,
        agari,
        play,
        settlement,
        end,
        ranking,
    )
}

impl GameConfig {
    /// Builds a complete [`GameConfig`] from a typed [`RulePreset`] and [`GameLength`].
    pub fn from_preset(preset: RulePreset, length: GameLength) -> Self {
        match preset {
            RulePreset::FourPlayer(FourPlayerPreset::Majsoul) => {
                Self::majsoul(GameMode::FourPlayer, length)
            }
            RulePreset::FourPlayer(FourPlayerPreset::Tenhou) => {
                Self::tenhou(GameMode::FourPlayer, length)
            }
            RulePreset::FourPlayer(FourPlayerPreset::RiichiCity) => {
                Self::riichi_city(GameMode::FourPlayer, length)
            }
            RulePreset::ThreePlayer(ThreePlayerPreset::Majsoul) => {
                Self::majsoul(GameMode::ThreePlayer, length)
            }
            RulePreset::ThreePlayer(ThreePlayerPreset::Tenhou) => {
                Self::tenhou(GameMode::ThreePlayer, length)
            }
            RulePreset::ThreePlayer(ThreePlayerPreset::RiichiCity) => {
                Self::riichi_city(GameMode::ThreePlayer, length)
            }
            RulePreset::FourPlayer(league) => {
                let mut config = match league {
                    FourPlayerPreset::MLeague => Self::m_league(),
                    FourPlayerPreset::JpmlOfficial => Self::jpml_official(),
                    FourPlayerPreset::Npm => Self::npm(),
                    FourPlayerPreset::Saikouisen => Self::saikouisen(),
                    FourPlayerPreset::SaikouisenClassic => Self::saikouisen_classic(),
                    FourPlayerPreset::MuLeague => Self::mu_league(),
                    FourPlayerPreset::MuCup => Self::mu_cup(),
                    FourPlayerPreset::RmuA => Self::rmu_a(),
                    FourPlayerPreset::RmuB => Self::rmu_b(),
                    FourPlayerPreset::RmuM => Self::rmu_m(),
                    FourPlayerPreset::Wrc => Self::wrc(),
                    FourPlayerPreset::Ema => Self::ema(),
                    FourPlayerPreset::Majsoul
                    | FourPlayerPreset::Tenhou
                    | FourPlayerPreset::RiichiCity => unreachable!(),
                };
                config.length = length;
                config
            }
        }
    }

    /// Mahjong Soul ranked rules (4-player or 3-player, Tonpuu or Hanchan).
    pub fn majsoul(mode: GameMode, length: GameLength) -> Self {
        match mode {
            GameMode::FourPlayer => four_player(
                length,
                25_000,
                AgariRules {
                    dealer_opening: DealerOpening::FourteenTiles,
                    ..MAJSOUL_AGARI
                },
                MAJSOUL_PLAY,
                MAJSOUL_SETTLEMENT,
                RANKED_END,
                fixed_ranking_4p(
                    25_000,
                    [15_000, 5_000, -5_000, -15_000],
                    RankTies::SeatOrder,
                ),
            ),
            GameMode::ThreePlayer => three_player(
                length,
                35_000,
                AgariRules {
                    aka_dora: AkaDora::STANDARD_THREE_PLAYER,
                    dealer_opening: DealerOpening::FourteenTiles,
                    kita: true,
                    ..MAJSOUL_AGARI
                },
                PlayRules {
                    abortive_draw: SANMA_ABORTIVE_DRAWS,
                    ..MAJSOUL_PLAY
                },
                SANMA_SETTLEMENT,
                SANMA_RANKED_END,
                fixed_ranking_3p(35_000, [15_000, 0, -15_000], RankTies::SeatOrder),
            ),
        }
    }

    /// Tenhou ari-ari (kuitan + akadora) ranked rules (4-player or 3-player, Tonpuu or Hanchan).
    pub fn tenhou(mode: GameMode, length: GameLength) -> Self {
        let agari = AgariRules {
            aka_dora: match mode {
                GameMode::FourPlayer => AkaDora::STANDARD_FOUR_PLAYER,
                GameMode::ThreePlayer => AkaDora::STANDARD_THREE_PLAYER,
            },
            double_yakuman: NO_DOUBLE_YAKUMAN,
            kokushi_rob_ankan: false,
            kita: mode == GameMode::ThreePlayer,
            ..MAJSOUL_AGARI
        };
        let play_base = PlayRules {
            kan_dora: KanDora::DelayedOpen {
                reveal_on_tsumo: false,
                reveal_previous: KanRevealPoint::BeforeNextRinshan,
            },
            temporary_furiten_end: FuritenEnd::OwnDiscard,
            ..MAJSOUL_PLAY
        };
        let pao = PaoRules {
            scope: PaoScope::EntireHand,
            ..MAJSOUL_PAO
        };
        match mode {
            GameMode::FourPlayer => four_player(
                length,
                25_000,
                agari,
                PlayRules {
                    abortive_draw: ALL_ABORTIVE_DRAWS,
                    ..play_base
                },
                SettlementRules {
                    pao,
                    ..MAJSOUL_SETTLEMENT
                },
                RANKED_END,
                fixed_ranking_4p(
                    30_000,
                    [40_000, 10_000, -10_000, -20_000],
                    RankTies::SeatOrder,
                ),
            ),
            GameMode::ThreePlayer => three_player(
                length,
                35_000,
                agari,
                PlayRules {
                    abortive_draw: SANMA_ABORTIVE_DRAWS,
                    ..play_base
                },
                SettlementRules {
                    pao,
                    ..SANMA_SETTLEMENT
                },
                SANMA_RANKED_END,
                fixed_ranking_3p(40_000, [35_000, 0, -20_000], RankTies::SeatOrder),
            ),
        }
    }

    /// Riichi City ranked rules (4-player or 3-player, Tonpuu or Hanchan).
    /// Minkan pao applies only to a direct rinshan tsumo.
    pub fn riichi_city(mode: GameMode, length: GameLength) -> Self {
        let pao = PaoRules {
            suukantsu_minkan: true,
            minkan_rinshan: true,
            ..MAJSOUL_PAO
        };
        match mode {
            GameMode::FourPlayer => four_player(
                length,
                25_000,
                MAJSOUL_AGARI,
                PlayRules {
                    kan_dora: KanDora::BeforeRinshan,
                    abortive_draw: ALL_ABORTIVE_DRAWS,
                    ..MAJSOUL_PLAY
                },
                SettlementRules {
                    pao,
                    ..MAJSOUL_SETTLEMENT
                },
                RANKED_END,
                fixed_ranking_4p(
                    30_000,
                    [50_000, 10_000, -10_000, -30_000],
                    RankTies::SeatOrder,
                ),
            ),
            GameMode::ThreePlayer => three_player(
                length,
                35_000,
                AgariRules {
                    aka_dora: AkaDora::STANDARD_THREE_PLAYER,
                    kita: true,
                    ..MAJSOUL_AGARI
                },
                PlayRules {
                    kan_dora: KanDora::BeforeRinshan,
                    abortive_draw: SANMA_ABORTIVE_DRAWS,
                    ..MAJSOUL_PLAY
                },
                SettlementRules {
                    pao,
                    ..SANMA_SETTLEMENT
                },
                SANMA_RANKED_END,
                fixed_ranking_3p(40_000, [35_000, 0, -20_000], RankTies::SeatOrder),
            ),
        }
    }

    /// M-League standard Hanchan rules (4-player only).
    pub fn m_league() -> Self {
        hanchan_4p(
            25_000,
            AgariRules {
                aka_dora: AkaDora::STANDARD_FOUR_PLAYER,
                ..NPM_AGARI
            },
            M_LEAGUE_PLAY,
            SettlementRules {
                pao: M_LEAGUE_PAO,
                ..NPM_SETTLEMENT
            },
            EndRules {
                final_riichi_sticks: FinalRiichiSticks::ShareFirst(RiichiStickSplit::ByStick),
                ..FIXED_END
            },
            fixed_ranking_4p(
                30_000,
                [50_000, 10_000, -10_000, -30_000],
                RankTies::Share(TieRemainder::SeatOrder),
            ),
        )
    }

    /// JPML (Japan Professional Mahjong League) official rules (4-player only).
    pub fn jpml_official() -> Self {
        hanchan_4p(
            30_000,
            AgariRules {
                kazoe_limit: KazoeLimit::Yakuman,
                ..CLASSIC_AGARI
            },
            PlayRules {
                kan_dora: KanDora::Disabled,
                riichi: RiichiRules {
                    ankan: RiichiAnkan::KeepYaku,
                    ..M_LEAGUE_PLAY.riichi
                },
                ..M_LEAGUE_PLAY
            },
            SettlementRules {
                pao: PaoRules {
                    suukantsu_minkan: true,
                    honba: PaoHonba {
                        single: LIABLE_TSUMO_SOURCE_RON,
                        composite: HonbaPayers {
                            tsumo: TsumoHonba::AllOpponents,
                            ron: RonHonba::Liable,
                        },
                    },
                    ..MU_PAO
                },
                ..NPM_SETTLEMENT
            },
            FIXED_END,
            RankingRules {
                return_points: 30_000,
                placement: PlacementBonus::ByFloatingCount {
                    threshold: 30_000,
                    by_count: FloatingBonus::Four([
                        [0, 0, 0, 0],
                        [12_000, -1_000, -3_000, -8_000],
                        [8_000, 4_000, -4_000, -8_000],
                        [8_000, 3_000, 1_000, -12_000],
                        [0, 0, 0, 0],
                    ]),
                },
                ties: EXACT_TIES,
            },
        )
    }

    /// NPM (Nihon Pro Mahjong Association) Jano-sen standard rules (4-player only).
    pub fn npm() -> Self {
        hanchan_4p(
            25_000,
            NPM_AGARI,
            NPM_PLAY,
            NPM_SETTLEMENT,
            FIXED_END,
            fixed_ranking_4p(30_000, [50_000, 10_000, -10_000, -30_000], EXACT_TIES),
        )
    }

    /// Saikouisen standard rules (4-player only).
    pub fn saikouisen() -> Self {
        hanchan_4p(
            30_000,
            NPM_AGARI,
            M_LEAGUE_PLAY,
            NPM_SETTLEMENT,
            FIXED_END,
            fixed_ranking_4p(30_000, [30_000, 10_000, -10_000, -30_000], EXACT_TIES),
        )
    }

    /// Saikouisen Classic rules (4-player only). Note: the engine still requires tenpai to offer riichi.
    pub fn saikouisen_classic() -> Self {
        hanchan_4p(
            30_000,
            CLASSIC_AGARI,
            CLASSIC_PLAY,
            SettlementRules {
                noten_pool: 0,
                ..NPM_SETTLEMENT
            },
            EndRules {
                exhaustive_repeat: DealerRepeat::Disabled,
                ..FIXED_END
            },
            fixed_ranking_4p(30_000, [12_000, 4_000, -4_000, -12_000], EXACT_TIES),
        )
    }

    /// Mahjong Rengo Mu-League rules (4-player only; 30,000 starting and return points).
    pub fn mu_league() -> Self {
        hanchan_4p(
            30_000,
            AgariRules {
                stack_yakuman: false,
                ..CLASSIC_AGARI
            },
            PlayRules {
                riichi: RiichiRules {
                    wall: RiichiWall::Any,
                    ..CLASSIC_PLAY.riichi
                },
                ..CLASSIC_PLAY
            },
            SettlementRules {
                noten_pool: 0,
                honba: None,
                pao: MU_PAO,
                ..NPM_SETTLEMENT
            },
            FIXED_END,
            fixed_ranking_4p(30_000, [12_000, 4_000, -4_000, -12_000], EXACT_TIES),
        )
    }

    /// Mahjong Rengo Mu-Cup rules (4-player only; no honba, 3,000-point noten pool).
    pub fn mu_cup() -> Self {
        let mut config = Self::mu_league();
        config.settlement.noten_pool = 3_000;
        config
    }

    /// RMU Rule A (4-player only).
    pub fn rmu_a() -> Self {
        hanchan_4p(
            30_000,
            RMU_A_AGARI,
            NPM_PLAY,
            NPM_SETTLEMENT,
            FIXED_END,
            fixed_ranking_4p(30_000, [15_000, 5_000, -5_000, -15_000], EXACT_TIES),
        )
    }

    /// RMU Rule B (4-player only; retains kiriage mangan and kazoe yakuman from Rule A).
    pub fn rmu_b() -> Self {
        let mut config = Self::rmu_a();
        config.agari.ippatsu = false;
        config.agari.ura_dora = UraDora::Disabled;
        config.play.kan_dora = KanDora::Disabled;
        config
    }

    /// RMU Rule M (4-player only; M-League pao rules with RMU final riichi-stick handling).
    pub fn rmu_m() -> Self {
        hanchan_4p(
            25_000,
            AgariRules {
                aka_dora: AkaDora::STANDARD_FOUR_PLAYER,
                ..RMU_A_AGARI
            },
            NPM_PLAY,
            SettlementRules {
                pao: M_LEAGUE_PAO,
                ..NPM_SETTLEMENT
            },
            FIXED_END,
            fixed_ranking_4p(30_000, [50_000, 10_000, -10_000, -30_000], EXACT_TIES),
        )
    }

    /// World Riichi Championship (WRC) rules (4-player only).
    pub fn wrc() -> Self {
        hanchan_4p(
            30_000,
            AgariRules {
                renhou_mangan: true,
                ..RMU_A_AGARI
            },
            PlayRules {
                kan_dora: KanDora::AfterRinshan,
                temporary_furiten_end: FuritenEnd::OwnDrawOrCall,
                ..NPM_PLAY
            },
            SettlementRules {
                pao: PaoRules {
                    suukantsu_minkan: true,
                    honba: PaoHonba {
                        single: LIABLE_TSUMO_SOURCE_RON,
                        composite: HonbaPayers {
                            tsumo: TsumoHonba::AllOpponents,
                            ron: RonHonba::SourceSeat,
                        },
                    },
                    ..MU_PAO
                },
                ..NPM_SETTLEMENT
            },
            FIXED_END,
            fixed_ranking_4p(30_000, [15_000, 5_000, -5_000, -15_000], EXACT_TIES),
        )
    }

    /// European Mahjong Association (EMA) Riichi rules (4-player only).
    pub fn ema() -> Self {
        hanchan_4p(
            30_000,
            AgariRules {
                stack_yakuman: false,
                kokushi_rob_ankan: true,
                renhou_mangan: true,
                ..NPM_AGARI
            },
            PlayRules {
                ron: RonClaims::Multiple,
                temporary_furiten_end: FuritenEnd::OwnDrawOrCall,
                ..M_LEAGUE_PLAY
            },
            SettlementRules {
                multi_ron_honba: MultiRonHonba::EachWinner,
                multi_ron_riichi_sticks: MultiRonRiichiSticks::RefundThenNearest,
                pao: PaoRules {
                    prior_sets: PaoPriorSets::CalledOnly,
                    ..MU_PAO
                },
                ..NPM_SETTLEMENT
            },
            EndRules {
                final_riichi_sticks: FinalRiichiSticks::ShareFirst(RiichiStickSplit::RoundDown),
                ..FIXED_END
            },
            fixed_ranking_4p(30_000, [15_000, 5_000, -5_000, -15_000], EXACT_TIES),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{ALL_DOUBLE_YAKUMAN, NO_DOUBLE_YAKUMAN};
    use crate::rules::*;

    fn four_player_name(preset: FourPlayerPreset) -> &'static str {
        match preset {
            FourPlayerPreset::Majsoul => "majsoul",
            FourPlayerPreset::Tenhou => "tenhou",
            FourPlayerPreset::RiichiCity => "riichi_city",
            FourPlayerPreset::MLeague => "m_league",
            FourPlayerPreset::JpmlOfficial => "jpml_official",
            FourPlayerPreset::Npm => "npm",
            FourPlayerPreset::Saikouisen => "saikouisen",
            FourPlayerPreset::SaikouisenClassic => "saikouisen_classic",
            FourPlayerPreset::MuLeague => "mu_league",
            FourPlayerPreset::MuCup => "mu_cup",
            FourPlayerPreset::RmuA => "rmu_a",
            FourPlayerPreset::RmuB => "rmu_b",
            FourPlayerPreset::RmuM => "rmu_m",
            FourPlayerPreset::Wrc => "wrc",
            FourPlayerPreset::Ema => "ema",
        }
    }

    fn online(name: &str) -> bool {
        matches!(name, "majsoul" | "tenhou" | "riichi_city")
    }

    fn mu(name: &str) -> bool {
        matches!(name, "mu_league" | "mu_cup")
    }

    fn no_kan_dora(name: &str) -> bool {
        matches!(name, "jpml_official" | "saikouisen_classic" | "rmu_b") || mu(name)
    }

    #[test]
    fn every_preset_validates_and_round_trips_as_complete_config() {
        for preset in FourPlayerPreset::all() {
            let rule_preset = RulePreset::from(preset);
            assert_eq!(rule_preset.mode(), GameMode::FourPlayer);
            let encoded_preset = serde_json::to_string(&rule_preset).expect("serialize preset");
            let decoded_preset: RulePreset =
                serde_json::from_str(&encoded_preset).expect("deserialize preset");
            assert_eq!(decoded_preset, rule_preset);

            for length in [GameLength::Tonpuu, GameLength::Hanchan] {
                let config = GameConfig::from_preset(rule_preset, length);
                assert_eq!(config.mode, GameMode::FourPlayer);
                assert_eq!(config.length, length);
                assert_eq!(config.validate(), Ok(()), "{preset:?} {length:?}");
                let json = serde_json::to_string(&config).expect("serialize config");
                let restored: GameConfig = serde_json::from_str(&json).expect("deserialize config");
                assert_eq!(restored, config, "{preset:?} {length:?}");
                assert_eq!(restored.validate(), Ok(()), "{preset:?} {length:?}");
            }
        }

        for preset in ThreePlayerPreset::all() {
            let rule_preset = RulePreset::from(preset);
            assert_eq!(rule_preset.mode(), GameMode::ThreePlayer);
            let encoded_preset = serde_json::to_string(&rule_preset).expect("serialize 3p preset");
            let decoded_preset: RulePreset =
                serde_json::from_str(&encoded_preset).expect("deserialize 3p preset");
            assert_eq!(decoded_preset, rule_preset);

            for length in [GameLength::Tonpuu, GameLength::Hanchan] {
                let config = GameConfig::from_preset(rule_preset, length);
                assert_eq!(config.mode, GameMode::ThreePlayer);
                assert_eq!(config.length, length);
                assert_eq!(config.validate(), Ok(()), "{preset:?} {length:?}");
                let json = serde_json::to_string(&config).expect("serialize 3p config");
                let restored: GameConfig =
                    serde_json::from_str(&json).expect("deserialize 3p config");
                assert_eq!(restored, config, "{preset:?} {length:?}");
                assert_eq!(restored.validate(), Ok(()), "{preset:?} {length:?}");
            }
        }
    }

    #[test]
    fn four_player_agari_fields_match_the_preset_table() {
        for preset in FourPlayerPreset::ALL {
            let name = four_player_name(preset);
            let config = GameConfig::from_preset(preset.into(), GameLength::Hanchan);
            let double = matches!(name, "majsoul" | "riichi_city");
            let kazoe_yakuman = online(name)
                || matches!(name, "jpml_official" | "rmu_a" | "rmu_b" | "rmu_m" | "wrc");
            let expected = AgariRules {
                open_tanyao: true,
                ippatsu: !no_kan_dora(name),
                aka_dora: if online(name) || matches!(name, "m_league" | "rmu_m") {
                    AkaDora::STANDARD_FOUR_PLAYER
                } else {
                    AkaDora::Disabled
                },
                ura_dora: if no_kan_dora(name) {
                    UraDora::Disabled
                } else {
                    UraDora::AllRevealed
                },
                kiriage_mangan: !(online(name)
                    || mu(name)
                    || matches!(name, "jpml_official" | "saikouisen_classic")),
                kazoe_limit: if kazoe_yakuman {
                    KazoeLimit::Yakuman
                } else {
                    KazoeLimit::Sanbaiman
                },
                double_yakuman: DoubleYakumanRules {
                    kokushi_juusanmen_machi: double,
                    suuankou_tanki: double,
                    chuuren_kyuumen_machi: double,
                    daisuushii: double,
                },
                stack_yakuman: !(mu(name) || name == "ema"),
                dealer_opening: if name == "majsoul" {
                    DealerOpening::FourteenTiles
                } else {
                    DealerOpening::ActualDraw
                },
                double_wind_pair_fu: if online(name) {
                    PairFu::Four
                } else {
                    PairFu::Two
                },
                ryuuiisou_requires_hatsu: false,
                kokushi_rob_ankan: double || name == "ema",
                renhou_mangan: matches!(name, "wrc" | "ema"),
                kita: false,
            };
            assert_eq!(config.agari, expected, "{name}");
        }
    }

    #[test]
    fn four_player_play_fields_match_the_preset_table() {
        for preset in FourPlayerPreset::ALL {
            let name = four_player_name(preset);
            let config = GameConfig::from_preset(preset.into(), GameLength::Hanchan);
            let ranked = online(name);
            let kan_dora = match name {
                "majsoul" => KanDora::DelayedOpen {
                    reveal_on_tsumo: false,
                    reveal_previous: KanRevealPoint::BeforeNextDeclaration,
                },
                "tenhou" => KanDora::DelayedOpen {
                    reveal_on_tsumo: false,
                    reveal_previous: KanRevealPoint::BeforeNextRinshan,
                },
                "wrc" => KanDora::AfterRinshan,
                _ if no_kan_dora(name) => KanDora::Disabled,
                _ => KanDora::BeforeRinshan,
            };
            let wall = match name {
                _ if ranked => RiichiWall::OwnDrawRemaining,
                "m_league" | "jpml_official" | "saikouisen" | "saikouisen_classic" | "ema" => {
                    RiichiWall::LiveTileRemaining
                }
                _ => RiichiWall::Any,
            };
            let ankan = match name {
                _ if ranked => RiichiAnkan::KeepWaits,
                "jpml_official" => RiichiAnkan::KeepYaku,
                "saikouisen_classic" | "mu_league" | "mu_cup" => RiichiAnkan::Disabled,
                _ => RiichiAnkan::KeepShape,
            };
            let expected = PlayRules {
                ron: if ranked || name == "ema" {
                    RonClaims::Multiple
                } else {
                    RonClaims::HeadBump
                },
                kan_dora,
                kuikae: if name == "saikouisen_classic" || mu(name) {
                    KuikaeBan::Disabled
                } else {
                    KuikaeBan::SameTileAndSuji
                },
                riichi: RiichiRules {
                    min_points: ranked.then_some(1_000),
                    wall,
                    ankan,
                },
                tenpai_tiles: if ranked {
                    TenpaiTiles::ConcealedOnly
                } else {
                    TenpaiTiles::IncludeOwnMelds
                },
                temporary_furiten_end: if matches!(name, "majsoul" | "riichi_city" | "wrc" | "ema")
                {
                    FuritenEnd::OwnDrawOrCall
                } else {
                    FuritenEnd::OwnDiscard
                },
                abortive_draw: AbortiveDrawRules {
                    kyuushu_kyuuhai: ranked,
                    four_wind_discards: ranked,
                    four_riichi: ranked,
                    four_kans: ranked,
                    triple_ron: matches!(name, "tenhou" | "riichi_city"),
                },
            };
            assert_eq!(config.play, expected, "{name}");
        }
    }

    #[test]
    fn four_player_settlement_end_and_ranking_match_the_preset_table() {
        for preset in FourPlayerPreset::ALL {
            let name = four_player_name(preset);
            let config = GameConfig::from_preset(preset.into(), GameLength::Hanchan);
            let ranked = online(name);

            assert_eq!(config.settlement.nagashi_mangan, ranked, "{name}");
            let noten_pool = if matches!(name, "saikouisen_classic" | "mu_league") {
                0
            } else {
                3_000
            };
            assert_eq!(config.settlement.noten_pool, noten_pool, "{name}");
            assert_eq!(
                config.settlement.honba,
                (!mu(name)).then_some(HonbaRules::STANDARD_FOUR_PLAYER),
                "{name}"
            );

            let stop = if ranked {
                DealerStop::FirstAtTarget
            } else {
                DealerStop::Disabled
            };
            let expected_end = EndRules {
                repeat_on_dealer_agari: true,
                exhaustive_repeat: if name == "saikouisen_classic" {
                    DealerRepeat::Disabled
                } else {
                    DealerRepeat::IfTenpai
                },
                repeat_on_abortive_draw: ranked,
                tobi: if ranked {
                    Tobi::BelowZero
                } else {
                    Tobi::Disabled
                },
                target_points: ranked.then_some(30_000),
                extend_one_wind: ranked,
                last_dealer: LastDealerRules {
                    on_agari: stop,
                    on_tenpai: stop,
                },
                final_riichi_sticks: match name {
                    _ if ranked => FinalRiichiSticks::FirstBySeat,
                    "m_league" => FinalRiichiSticks::ShareFirst(RiichiStickSplit::ByStick),
                    "ema" => FinalRiichiSticks::ShareFirst(RiichiStickSplit::RoundDown),
                    _ => FinalRiichiSticks::LeaveOnTable,
                },
            };
            assert_eq!(config.end, expected_end, "{name}");

            let starting_points = if ranked || matches!(name, "m_league" | "npm" | "rmu_m") {
                25_000
            } else {
                30_000
            };
            assert_eq!(config.starting_points, starting_points, "{name}");
            let return_points = if name == "majsoul" { 25_000 } else { 30_000 };
            assert_eq!(config.ranking.return_points, return_points, "{name}");

            let expected_placement = match name {
                "majsoul" | "rmu_a" | "rmu_b" | "wrc" | "ema" => {
                    PlacementBonus::Fixed(PlacementRow::Four([15_000, 5_000, -5_000, -15_000]))
                }
                "tenhou" => {
                    PlacementBonus::Fixed(PlacementRow::Four([40_000, 10_000, -10_000, -20_000]))
                }
                "riichi_city" | "m_league" | "npm" | "rmu_m" => {
                    PlacementBonus::Fixed(PlacementRow::Four([50_000, 10_000, -10_000, -30_000]))
                }
                "jpml_official" => PlacementBonus::ByFloatingCount {
                    threshold: 30_000,
                    by_count: FloatingBonus::Four([
                        [0, 0, 0, 0],
                        [12_000, -1_000, -3_000, -8_000],
                        [8_000, 4_000, -4_000, -8_000],
                        [8_000, 3_000, 1_000, -12_000],
                        [0, 0, 0, 0],
                    ]),
                },
                "saikouisen" => {
                    PlacementBonus::Fixed(PlacementRow::Four([30_000, 10_000, -10_000, -30_000]))
                }
                "saikouisen_classic" | "mu_league" | "mu_cup" => {
                    PlacementBonus::Fixed(PlacementRow::Four([12_000, 4_000, -4_000, -12_000]))
                }
                _ => panic!("missing ranking expectation for {name}"),
            };
            assert_eq!(config.ranking.placement, expected_placement, "{name}");
        }
    }

    #[test]
    fn three_player_online_presets_match_official_platform_rules() {
        let ms = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
        let th = GameConfig::tenhou(GameMode::ThreePlayer, GameLength::Hanchan);
        let rc = GameConfig::riichi_city(GameMode::ThreePlayer, GameLength::Hanchan);

        for cfg in [&ms, &th, &rc] {
            assert_eq!(cfg.mode, GameMode::ThreePlayer);
            assert_eq!(cfg.starting_points, 35_000);
            assert!(cfg.agari.kita);
            assert_eq!(cfg.agari.aka_dora, AkaDora::STANDARD_THREE_PLAYER);
            assert_eq!(cfg.settlement.noten_pool, 2_000);
            assert_eq!(
                cfg.settlement.honba,
                Some(HonbaRules::STANDARD_THREE_PLAYER)
            );
            assert!(cfg.settlement.nagashi_mangan);
            assert_eq!(cfg.end.target_points, Some(40_000));
            assert!(cfg.end.extend_one_wind);
            assert_eq!(cfg.play.ron, RonClaims::Multiple);
            assert_eq!(
                cfg.play.abortive_draw,
                AbortiveDrawRules {
                    kyuushu_kyuuhai: true,
                    four_wind_discards: false,
                    four_riichi: false,
                    four_kans: true,
                    triple_ron: false,
                }
            );
            assert_eq!(cfg.ranking.ties, RankTies::SeatOrder);
        }

        // Majsoul 3P specifics
        assert_eq!(ms.agari.dealer_opening, DealerOpening::FourteenTiles);
        assert_eq!(ms.agari.double_yakuman, ALL_DOUBLE_YAKUMAN);
        assert!(ms.agari.kokushi_rob_ankan);
        assert_eq!(ms.play.temporary_furiten_end, FuritenEnd::OwnDrawOrCall);
        assert_eq!(
            ms.play.kan_dora,
            KanDora::DelayedOpen {
                reveal_on_tsumo: false,
                reveal_previous: KanRevealPoint::BeforeNextDeclaration,
            }
        );
        assert_eq!(ms.settlement.pao.scope, PaoScope::TriggeringYakuman);
        assert!(!ms.settlement.pao.minkan_rinshan);
        assert_eq!(ms.ranking.return_points, 35_000);
        assert_eq!(
            ms.ranking.placement,
            PlacementBonus::Fixed(PlacementRow::Three([15_000, 0, -15_000]))
        );

        // Tenhou 3P specifics
        assert_eq!(th.agari.dealer_opening, DealerOpening::ActualDraw);
        assert_eq!(th.agari.double_yakuman, NO_DOUBLE_YAKUMAN);
        assert!(!th.agari.kokushi_rob_ankan);
        assert_eq!(th.play.temporary_furiten_end, FuritenEnd::OwnDiscard);
        assert_eq!(
            th.play.kan_dora,
            KanDora::DelayedOpen {
                reveal_on_tsumo: false,
                reveal_previous: KanRevealPoint::BeforeNextRinshan,
            }
        );
        assert_eq!(th.settlement.pao.scope, PaoScope::EntireHand);
        assert_eq!(th.ranking.return_points, 40_000);
        assert_eq!(
            th.ranking.placement,
            PlacementBonus::Fixed(PlacementRow::Three([35_000, 0, -20_000]))
        );

        // Riichi City 3P specifics
        assert_eq!(rc.agari.dealer_opening, DealerOpening::ActualDraw);
        assert_eq!(rc.agari.double_yakuman, ALL_DOUBLE_YAKUMAN);
        assert!(rc.agari.kokushi_rob_ankan);
        assert_eq!(rc.play.temporary_furiten_end, FuritenEnd::OwnDrawOrCall);
        assert_eq!(rc.play.kan_dora, KanDora::BeforeRinshan);
        assert!(rc.settlement.pao.suukantsu_minkan);
        assert!(rc.settlement.pao.minkan_rinshan);
        assert_eq!(rc.ranking.return_points, 40_000);
        assert_eq!(
            rc.ranking.placement,
            PlacementBonus::Fixed(PlacementRow::Three([35_000, 0, -20_000]))
        );
    }
}

# `riichi_mahjong::rules` Design

## 1. Module Role

`riichi_mahjong::rules` describes the complete rule configuration of a Riichi Mahjong match (4-player or 3-player, Tonpuu or Hanchan). A single `GameConfig` determines the player-count mode, scheduled match length, starting points per seat, winning-hand evaluation, in-round play, point settlement, match-end conditions, and final ranking. Once a match begins, the entire configuration is read-only.

- `rules` provides the configuration types, 15 real-world 4-player presets, 3 real-world online 3-player presets, and static configuration validation. `algorithm` evaluates hand value according to the configuration; `engine` adjudicates actions, advances phases, and settles points according to the configuration.
- `rules` depends only on `core` (`GameMode` and other foundational types), and does not depend on `algorithm`, `engine`, `record`, or `runner`. Configurations do not store wall state, player state, current round wind, honba count, or pao liability holders.
- A `GameConfig` is passed directly at match start. Player-count mode, scheduled match length, and starting points are stored solely in `GameConfig.mode`, `GameConfig.length`, and `GameConfig.starting_points`, respectively.
- The three major online platform entry points accept both mode and length: `GameConfig::majsoul(mode, length)`, `GameConfig::tenhou(mode, length)`, and `GameConfig::riichi_city(mode, length)`. The 12 four-player-only league presets remain zero-argument Hanchan factories (such as `GameConfig::m_league()`). Strongly typed enums `FourPlayerPreset`, `ThreePlayerPreset`, and `RulePreset` together with `GameConfig::from_preset(preset, length)` prevent pairing a 4-player-only league preset with 3-player mode at compile time (and during deserialization). Custom rules can be constructed directly or derived by modifying fields on a real-world preset. There is no `standard()` preset, and `GameConfig` intentionally does not implement `Default`.
- Both the `header.config` field on the first JSONL line and the flattened `EngineLog.config` store the exact expanded configuration in use. Preset names and rule attributions may be used for display, while recovery always reads the full field values from the engine log.

```rust
let config = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Tonpuu);
config.validate()?;

let league = GameConfig::from_preset(
    RulePreset::FourPlayer(FourPlayerPreset::MLeague),
    GameLength::Hanchan,
);
league.validate()?;
```

## 2. Naming & Serialization

| Pattern | Convention | Examples |
|---|---|---|
| Group of configurable rules | Struct named `*Rules` | `AgariRules`, `PaoRules` |
| Choice for a single concept | Enum named after the concept; variants describe concrete behavior | `KanDora::BeforeRinshan` |
| Toggle with fixed semantics | Positively named `bool` | `ippatsu`, `nagashi_mangan` |
| Value that may be absent | `Option<T>` | `min_points`, `honba`, `target_points` |
| Mechanism that can be turned off and has multiple modes when enabled | Enum with a `Disabled` variant | `RiichiAnkan::Disabled` |
| Zero carries numeric meaning itself | Store `0` directly | `noten_pool: 0` |
| Composite domain value (such as payers or tables) | Descriptive noun | `HonbaPayers`, `PaoHonba`, `PlacementBonus` |

Rust types and enum variants use `UpperCamelCase`; fields, modules, and preset factories use `snake_case`. Game-record JSON field names and enum tags consistently use `snake_case`. Unit variants encode as strings, such as `"tonpuu"`, `"hanchan"`, or `"before_rinshan"`. Variants with payloads encode as externally tagged objects, such as `{"delayed_open":{"reveal_on_tsumo":false,"reveal_previous":"before_next_rinshan"}}`. `Option::None` is explicitly encoded as `null` (omitting an optional field is rejected).

`record` decodes strictly against the current fields and tags (`#[serde(deny_unknown_fields)]`). Configuration types derive `Debug`, `Clone`, `PartialEq`, `Eq`, `Serialize`, and `Deserialize`. Type definitions below omit `derive` attributes, Serde attributes, and method bodies.

## 3. Top-Level Configuration

```rust
pub struct GameConfig {
    pub mode: GameMode,       // FourPlayer | ThreePlayer
    pub length: GameLength,   // Tonpuu | Hanchan
    pub starting_points: i32,
    pub agari: AgariRules,
    pub play: PlayRules,
    pub settlement: SettlementRules,
    pub end: EndRules,
    pub ranking: RankingRules,
}

pub enum GameLength {
    Tonpuu,
    Hanchan,
}
```

`GameMode::FourPlayer` selects 4-player Mahjong (`mode.player_count() == 4`, 136 tiles, four seats `EAST / SOUTH / WEST / NORTH`). `GameMode::ThreePlayer` selects 3-player (sanma) Mahjong (`mode.player_count() == 3`, 108 tiles, three seats `EAST / SOUTH / WEST`, excluding `2m..=8m`, no chi, and reduced tsumo payments where the missing seat's share is not covered). `GameLength::Tonpuu` (wire tag `"tonpuu"`) is an East-only match scheduled to play only the East wind round. `GameLength::Hanchan` (wire tag `"hanchan"`) is an East-South match scheduled to play the East and South wind rounds. Neither dealer repeats nor sudden-death extensions mutate `length`; the actual wind round in play is tracked in `RoundState.round_wind`.

The three match-level point thresholds are stored separately:

| Field | When Read | Purpose |
|---|---|---|
| `starting_points` | Match start | Initializes `GameState.points = SeatMap::filled(config.mode, config.starting_points)`. |
| `end.target_points` | After the scheduled final round or any extension round | Determines whether the target threshold for ending the match has been reached, and whether the last dealer satisfies `DealerStop::FirstAtTarget`. |
| `ranking.return_points` | Match end | Subtracted from each seat's final points to compute match score before placement bonuses. |

For example, Mahjong Soul 4-player ranked uses `25_000`, `Some(30_000)`, and `25_000`; Mahjong Soul 3-player ranked uses `35_000`, `Some(40_000)`, and `35_000`; and Tenhou / Riichi City 3-player ranked use `35_000`, `Some(40_000)`, and `40_000`. Conflating return points with target points would prematurely end a match when nobody has reached the target score. ([Mahjong Soul Ranked Rules](https://mahjongsoul.com/news/46/))

## 4. Winning-Hand Evaluation (`AgariRules`)

```rust
pub struct AgariRules {
    pub open_tanyao: bool,
    pub ippatsu: bool,
    pub aka_dora: AkaDora,
    pub ura_dora: UraDora,
    pub kiriage_mangan: bool,
    pub kazoe_limit: KazoeLimit,
    pub double_yakuman: DoubleYakumanRules,
    pub stack_yakuman: bool,
    pub dealer_opening: DealerOpening,
    pub double_wind_pair_fu: PairFu,
    pub ryuuiisou_requires_hatsu: bool,
    pub kokushi_rob_ankan: bool,
    pub renhou_mangan: bool,
    pub kita: bool,
}

pub enum AkaDora {
    Disabled,
    RedFives { man: u8, pin: u8, sou: u8 },
    Custom(AkaTileSet),
}

// Compact 136-bit physical tile set (Copy + const); encodes on the wire as a
// strictly ascending, deduplicated Vec<Tile>.
pub struct AkaTileSet([u64; 3]);

pub enum UraDora { Disabled, FirstIndicator, AllRevealed }
pub enum KazoeLimit { Sanbaiman, Yakuman }
pub enum PairFu { Two, Four }
pub enum DealerOpening { ActualDraw, FourteenTiles }

pub struct DoubleYakumanRules {
    pub kokushi_juusanmen_machi: bool,
    pub suuankou_tanki: bool,
    pub chuuren_kyuumen_machi: bool,
    pub daisuushii: bool,
}
```

| Field | Semantics |
|---|---|
| `open_tanyao` | Permits open Tanyao (kuitan). When `false`, closed Tanyao remains valid. |
| `ippatsu` | Enables the Ippatsu yaku. When riichi is established, `RiichiState::Active { ippatsu, .. }` is initialized to `config.agari.ippatsu`. When `false`, ippatsu is inactive from the moment riichi is established, is never awarded, and never emits `GameChange::IppatsuEnded`. When `true`, the engine tracks expiration and interruption. |
| `aka_dora` | `Disabled` awards no red dora. `RedFives { man, pin, sou }` treats physical 5 tiles of each suit with `tile.copy_index() < count` as red fives (with constants `STANDARD_FOUR_PLAYER`, `STANDARD_THREE_PLAYER`, and `THREE_PLAYER_FOUR_RED`). `Custom(AkaTileSet)` supports arbitrary sets of physical tiles (such as red 3s or red North). Queried via `AgariRules::is_aka(tile)`. |
| `ura_dora` | Applies only to winners with established riichi. `Disabled` awards no ura dora; `FirstIndicator` uses only the ura indicator beneath the initial omote indicator; `AllRevealed` uses the ura indicators corresponding to all omote indicators active at scoring time. |
| `kiriage_mangan` | Rounds 4 han 30 fu and 3 han 60 fu (1,920 base points) up to Mangan (2,000 base points). |
| `kazoe_limit` | When regular han reaches 13+, `Sanbaiman` caps at Sanbaiman and `Yakuman` caps at single-yakuman value (covering both Kazoe Yakuman and quadruple mangan). Reaching 26 han does not double the limit. |
| `double_yakuman` | Four independent flags controlling whether Kokushi Juusanmen Machi (13-wait Thirteen Orphans), Suuankou Tanki (single-wait Four Concealed Triplets), Chuuren Kyuumen Machi (9-wait Nine Gates), and Daisuushii (Big Four Winds) each score as a double yakuman. |
| `stack_yakuman` | Whether multiple distinct natural yakuman combine additively. When `false`, only the highest single yakuman multiplier applies. Kazoe yakuman and dora never stack onto natural yakuman. |
| `dealer_opening` | Dealer opening-hand semantics. `ActualDraw` deals 13 tiles and draws the 14th separately, scoring Tenhou on that drawn tile. `FourteenTiles` treats all 14 tiles as the opening hand: the first discard is always tedashi, and Tenhou picks whichever tile type yields the highest base points (tie-broken by tile-type index). Chiihou is always scored on the actual drawn tile. |
| `double_wind_pair_fu` | Whether a pair matching both round wind and seat wind scores 2 fu or 4 fu total. |
| `ryuuiisou_requires_hatsu` | When `true`, Ryuuiisou (All Green) requires at least one Hatsu (Green Dragon). |
| `kokushi_rob_ankan` | Allows robbing a closed kan (ankan) for Kokushi Musou. Both the engine's robbing-kan response window and the algorithm's winning-method validation read this same field. |
| `renhou_mangan` | When `true`, Renhou is evaluated as a standalone Mangan candidate (not combined with regular yaku or dora). If regular scoring yields a higher value, highest-point selection chooses the regular score instead. |
| `kita` | Allowed only in 3-player mode. Permits declaring a North tile as kita after drawing (after riichi, only a just-drawn North may be declared). Declared kitas count in `DoraHan.kita` and also score as omote/ura dora whenever West is an indicator. Opponents may rob a kita declaration (`AgariMethod::RobKita`, which does not award Chankan and preserves ippatsu). |

`algorithm::agari_info` takes `&AgariContext` and `&AgariRules`. The former supplies the round wind, seat wind, winning method, riichi state, kita tiles, and active indicators; the latter supplies the scoring rules. The result preserves structured han, fu, and the chosen hand decomposition. `AgariInfo::base_points()` is the sole valuation basis for highest-point selection; pao, honba, and riichi sticks do not influence decomposition choice.

## 5. In-Round Play (`PlayRules`)

```rust
pub struct PlayRules {
    pub ron: RonClaims,
    pub kan_dora: KanDora,
    pub kuikae: KuikaeBan,
    pub riichi: RiichiRules,
    pub tenpai_tiles: TenpaiTiles,
    pub temporary_furiten_end: FuritenEnd,
    pub abortive_draw: AbortiveDrawRules,
}

pub enum RonClaims { Multiple, HeadBump }

pub enum KanDora {
    Disabled,
    BeforeRinshan,
    AfterRinshan,
    DelayedOpen {
        reveal_on_tsumo: bool,
        reveal_previous: KanRevealPoint,
    },
}

pub enum KanRevealPoint { BeforeNextDeclaration, BeforeNextRinshan }
pub enum KuikaeBan { Disabled, SameTile, SameTileAndSuji }

pub struct RiichiRules {
    pub min_points: Option<i32>,
    pub wall: RiichiWall,
    pub ankan: RiichiAnkan,
}

pub enum RiichiWall { OwnDrawRemaining, LiveTileRemaining, Any }
pub enum RiichiAnkan { Disabled, KeepWaits, KeepShape, KeepYaku }
pub enum TenpaiTiles { ConcealedOnly, IncludeOwnMelds }
pub enum FuritenEnd { OwnDiscard, OwnDrawOrCall }

pub struct AbortiveDrawRules {
    pub kyuushu_kyuuhai: bool,
    pub four_wind_discards: bool,
    pub four_riichi: bool,
    pub four_kans: bool,
    pub triple_ron: bool,
}
```

### 5.1 Ron, Calls & Abortive Draws

`ron: RonClaims::Multiple` accepts multiple legal ron claims on the same tile. `RonClaims::HeadBump` selects the single nearest claimant in turn order starting after the source seat (the discarder for normal ron, or the kan/kita declarer when robbing a kan or kita). The adjudicated outcome is recorded in `EndReason::Ron { winners, source_seat }`.

`kuikae` restricts only the discard immediately following a chi or pon. `Disabled` permits swap-calling; `SameTile` forbids discarding the same tile type as the called tile; `SameTileAndSuji` additionally forbids discarding the suji counterpart that could replace the called tile to form another sequence with the two revealed tiles from hand (for instance, calling `1m` with `23m` forbids discarding both `1m` and `4m`). The engine records the forbidden tile types in `ActionTurn::AfterCall { forbidden }`.

| Flag | Trigger Condition & Ordering |
|---|---|
| `kyuushu_kyuuhai` | On an uninterrupted first turn, if the player holds at least nine distinct terminal/honor tile types after their first draw, `Action::KyuushuKyuuhai` is offered as an optional action. |
| `four_wind_discards` | On an uninterrupted first turn, when all four seats discard the same wind tile as their first discard and the fourth discard is not claimed by ron, produces `AbortReason::FourWindDiscards`. Takes precedence over accepting riichi declared on that fourth discard. |
| `four_riichi` | All four seats have established riichi. Triggers `AbortReason::FourRiichi` only after the fourth player's riichi stick has actually been deducted. |
| `four_kans` | Four kans have been established across multiple seats, the fourth kan does not win by rinshan tsumo, and the subsequent discard is not claimed by ron: triggers `AbortReason::FourKans` (bypassing chi, pon, and minkan claims). If one player alone has all four kans, play continues. All configurations forbid declaring a fifth kan. |
| `triple_ron` | When three seats submit legal ron claims on the same tile, triggers `AbortReason::TripleRon`. Checked before applying `ron` (`Multiple` vs. `HeadBump`) to all other cases. |

Early closing of a response window must guarantee that no remaining pending responses could alter the ruling or subsequent state. For example, if two seats have locked ron and a third seat is still eligible to ron while `triple_ron` is enabled, the window must wait for the third seat. All presets arbitrate strictly by legal choices and deterministic priority rather than modeling real-world vocalization timing or network arrival order.

### 5.2 Kan Dora

At the start of each round, the initial omote dora indicator is revealed (`revealed_indicator_count = 1`). The table below governs only additional indicators caused by kans.

| `KanDora` | Reveal Timing for Established Kans | Direct Rinshan Tsumo |
|---|---|---|
| `Disabled` | Only the initial omote indicator is ever revealed. | No additional kan dora. |
| `BeforeRinshan` | Ankan, minkan, and kakan all reveal before drawing the rinshan tile. | Includes the new kan dora. |
| `AfterRinshan` | All three kan types draw the rinshan tile first, then reveal the indicator, then open the actor's action window. | Includes the new kan dora. |
| `DelayedOpen` | Ankan reveals before drawing the rinshan tile; minkan and kakan defer reveal until the post-rinshan discard or the configured consecutive-kan trigger point. | `reveal_on_tsumo` determines whether the pending indicator is revealed first. |

`DelayedOpen` has two independent parameters:

- When `reveal_on_tsumo = true`, the pending kan dora indicator is revealed immediately before scoring a direct rinshan tsumo, so both omote and ura dora include it. When `false`, only previously revealed indicators apply. The fourth kan follows the same rule.
- `reveal_previous` governs only **the prior established kan**. `BeforeNextDeclaration` reveals it before the next legal kan declaration opens its robbing-kan response window. `BeforeNextRinshan` reveals it only after the next kan passes its robbing-kan window and is about to draw its rinshan tile. If the second kan is robbed, these two modes can produce different active indicators from the first kan. An unestablished second kan itself never adds an indicator.

On a post-rinshan discard, any due indicators are revealed before opening the discard's response window so that ron evaluations on that discard see the updated indicators. Each additional revealed physical indicator emits `GameChange::DoraIndicatorRevealed { dora_indicator }`. The initial indicator is carried in `GameChange::RoundStarted { initial_dora_indicator, .. }`.

Let `K` be the total number of established kans across all seats' `Melds`. When kan dora is enabled, the total pending indicator count is `1 + K - revealed_indicator_count`. The engine determines which kan's indicator is due at the current phase before incrementing the count; during consecutive kans, a newly delayed kan's indicator must not be revealed prematurely. `Disabled` always keeps the count at `1`.

### 5.3 Riichi, Empty Waits & Furiten

`riichi.min_points` is checked against the player's points **before** deducting the 1,000-point riichi stick. `Some(1_000)` allows declaring riichi at exactly 1,000 points; `None` imposes no point floor. Establishing riichi still deducts 1,000 points. If the declaration discard is claimed by ron, causes a triple-ron abortive draw, or triggers four-wind-discards first, the riichi is not established and no stick is deducted.

`riichi.wall` inspects the live wall at the time of the proposed riichi declaration discard. `OwnDrawRemaining` requires that the player would still receive at least one normal draw in turn order; `LiveTileRemaining` requires only at least one tile remaining in the live wall; `Any` allows declaring riichi even after the final normal draw. All presets require a closed hand and genuine tenpai after the declaration discard.

| `RiichiAnkan` | Conditions for Declaring Ankan After Riichi |
|---|---|
| `Disabled` | Ankan is never offered after riichi. |
| `KeepWaits` | Must use the just-drawn tile on an existing concealed triplet, and the set of waiting tile types must be identical before and after the ankan. Delayed/held ankans are forbidden. |
| `KeepShape` | Satisfies `KeepWaits`, and every waiting tile type must preserve its original legal meld decompositions and wait types across all decompositions (treating the original concealed triplet and the resulting ankan as corresponding sets). |
| `KeepYaku` | Satisfies `KeepShape`, and the ankan must not lose any hand yaku (excluding dora and incidental yaku from the comparison). |

`tenpai_tiles` defines how the engine adjudicates tenpai. It first collects all theoretical winning tile types from the concealed hand via `algorithm::waits`, then filters according to the configured rule to check whether at least one wait remains:

- `ConcealedOnly` forbids waiting only on a fifth copy of a tile type of which the concealed hand already holds four copies. Even if a player's own melds or ankan account for all four copies, the empty wait (karaten) still counts as tenpai.
- `IncludeOwnMelds` also excludes any tile type for which the player's concealed hand plus own melds already hold all four copies. Only that tile type is excluded; any other waits remain valid.
- Neither mode subtracts tiles visible in discards, opponents' melds, or the known dead wall (e.g., if all four copies lie in opponents' rivers, a valid shape is still tenpai). Theoretical `shanten`, `waits`, `ukeire`, `improvements`, and `decompose_hand` keep pure concealed-hand semantics.

`temporary_furiten_end` controls only when temporary (same-turn) furiten clears. `OwnDiscard` clears it on the player's next discard; `OwnDrawOrCall` clears it as soon as the player's next draw or call completes. Passing a rule-permitted robbing-kan (or robbing-kita) ron also enters temporary furiten; unrobbable ankans do not. Riichi furiten, discard furiten, and temporary furiten are stored as separate flags in `PlayerState.furiten`.

## 6. Round Settlement & Pao (`SettlementRules`)

```rust
pub struct HonbaRules {
    pub ron: u32,
    pub tsumo_per_payer: u32,
}

pub struct SettlementRules {
    pub nagashi_mangan: bool,
    pub noten_pool: u32,
    pub honba: Option<HonbaRules>,
    pub multi_ron_honba: MultiRonHonba,
    pub multi_ron_riichi_sticks: MultiRonRiichiSticks,
    pub pao: PaoRules,
}

pub enum MultiRonHonba { NearestWinner, EachWinner }
pub enum MultiRonRiichiSticks { NearestWinner, SplitWholeSticks, RefundThenNearest }

pub struct PaoRules {
    pub daisangen: bool,
    pub daisuushii: bool,
    pub suukantsu_minkan: bool,
    pub minkan_rinshan: bool,
    pub prior_sets: PaoPriorSets,
    pub scope: PaoScope,
    pub ron_payment: PaoRonPayment,
    pub honba: PaoHonba,
}

pub enum PaoPriorSets { CalledOnly, IncludeAnkan }
pub enum PaoScope { TriggeringYakuman, EntireHand }
pub enum PaoRonPayment { SplitWithSourceSeat, LiablePaysAll }

pub struct PaoHonba {
    pub single: HonbaPayers,
    pub composite: HonbaPayers,
}

pub struct HonbaPayers {
    pub tsumo: TsumoHonba,
    pub ron: RonHonba,
}

pub enum TsumoHonba { Liable, AllOpponents }
pub enum RonHonba { Liable, SourceSeat }
```

### 6.1 Draws, Honba & Riichi Sticks

- When `nagashi_mangan` is enabled, exhaustive-draw settlement checks that **all of a player's discards are terminals or honors and none were called by another seat**. The player's own chi, pon, and kan calls are permitted. The full `Discards` river and each discard's `called_by` field are inspected. Tenpai status and Nagashi Mangan qualification are recorded separately in `EndReason::ExhaustiveDraw { tenpai, nagashi_mangan }`. When any player achieves Nagashi Mangan, Nagashi Mangan payments replace the round's noten payment, while dealer repeat still follows the exhaustive-draw rule.
- `noten_pool` is the total table-wide noten payment pool. Tenpai and noten sides divide the pool evenly. If all seats are tenpai, none are tenpai, or `noten_pool == 0`, no noten transfer occurs. All presets use automatic engine tenpai adjudication and do not offer voluntary noten declaration.
- `honba = None` disables **honba accumulation for the entire match**: `RoundState.honba` stays `0` on the opening round and every subsequent round, including dealer repeats and draws. `Some(HonbaRules { ron, tsumo_per_payer })` decouples ron and tsumo shares: on normal ron, the source seat pays `ron` per honba; on normal tsumo, each losing seat pays `tsumo_per_payer` per honba (with constants `STANDARD_FOUR_PLAYER` `300/100`, `STANDARD_THREE_PLAYER` `200/100`, `THREE_PLAYER_RON_300_TSUMO_100` `300/100`, and `THREE_PLAYER_1000` `1000/500`). When enabled, honba increments on dealer agari repeat or draw, and resets to `0` when a non-dealer wins and the deal rotates. Pao and multi-ron distribute honba according to their dedicated fields.
- `multi_ron_honba` governs honba payments on multiple ron. `NearestWinner` pays honba only to the winner nearest the source seat in turn order; `EachWinner` pays a full honba share to every winner.
- `multi_ron_riichi_sticks` governs the riichi stick pool on multiple ron. `NearestWinner` awards the entire pool to the nearest winner. `SplitWholeSticks` divides the pool evenly in **whole 1,000-point sticks**, distributing remainder sticks one by one starting from the winner nearest `source_seat`. `RefundThenNearest` first refunds each winner's **own riichi stick deposited during the current round**, then awards the remaining pool to the nearest winner. `GameState.riichi_sticks` stores the table's unclaimed deposit sticks as a strongly typed `RiichiSticks` (wrapping `u16` stick count), and the pool is awarded once.

### 6.2 Pao Creation, Persistence & Payment

| Field | Semantics |
|---|---|
| `daisangen`, `daisuushii` | When another seat feeds the final required pon or minkan and the winner completes the corresponding yakuman, pao liability applies. |
| `prior_sets` | For the first two dragon sets or first three wind sets, `CalledOnly` requires sets called from other seats (a pon later upgraded to kakan still counts); `IncludeAnkan` also counts previously established ankans. Upgrading one's own pon via kakan never creates a new feeder. |
| `suukantsu_minkan` | When a player already has three established kans and another seat feeds the fourth as an open kan (minkan), that feeder is recorded as liable and pays if the hand wins with Suukantsu. |
| `minkan_rinshan` | When a player wins by direct rinshan tsumo on the tile immediately drawn after a regular minkan, the feeder bears the tsumo payment (fu is still calculated as a tsumo). Declaring a consecutive kan does not carry over the previous minkan's liability. |
| `scope` | `TriggeringYakuman` limits liability to the point value of the yakuman that triggered pao, settling other yakuman normally. `EntireHand` extends liability to the entire hand's point value. Applies to yakuman pao. |
| `ron_payment` | `SplitWithSourceSeat` splits the liable principal 50/50 between the liable seat and `EndReason::Ron`'s `source_seat`. `LiablePaysAll` makes the liable seat pay the entire liable principal. When the liable seat and `source_seat` are the same player, the payments merge. |
| `honba.single`, `honba.composite` | Selects the honba payer table based on whether the hand scores a single natural yakuman or multiple distinct natural yakuman combined. A single yaku scored as a double yakuman still uses `single`. |
| `HonbaPayers.tsumo` | `Liable` makes the liable seat pay the full tsumo honba; `AllOpponents` makes every non-winning opponent pay their normal per-payer share. |
| `HonbaPayers.ron` | `Liable` makes the liable seat pay the full ron honba; `SourceSeat` makes the winning tile's source seat pay it. While multiple yakuman calculate principal separately, honba for a given winner is charged only once. |

**Suukantsu pao persists across phases.** `PlayerState.suukantsu_pao: Option<Seat>` starts each round as `None` and is written **only when** a qualifying fourth kan is established as a minkan. If the minkan was the third kan and a subsequent self-declared kakan becomes the fourth, this field stays `None`; kakan upgrade order cannot be reconstructed merely from final `Melds` slot positions.

**Regular minkan rinshan pao lives for a single draw.** The feeding seat is carried as `rinshan_pao` across that single `Draw -> AfterDraw` transition. Discarding or declaring another kan ends that liability window. Regular rinshan pao is tracked separately from `suukantsu_pao`, and overlapping liabilities on the same payment must never double-charge.

Each winner's hand evaluation is stored in `AgariInfo`, and the resolved liability facts are recorded in `AgariDetails`. All resulting `PointTransfer` entries are collected into a single `EndResult`.

## 7. Dealer Repeat, Match End & Ranking (`EndRules` & `RankingRules`)

```rust
pub struct EndRules {
    pub repeat_on_dealer_agari: bool,
    pub exhaustive_repeat: DealerRepeat,
    pub repeat_on_abortive_draw: bool,
    pub tobi: Tobi,
    pub target_points: Option<i32>,
    pub extend_one_wind: bool,
    pub last_dealer: LastDealerRules,
    pub final_riichi_sticks: FinalRiichiSticks,
}

pub enum DealerRepeat { Disabled, IfTenpai, Always }
pub enum Tobi { Disabled, BelowZero, ZeroOrBelow }

pub struct LastDealerRules {
    pub on_agari: DealerStop,
    pub on_tenpai: DealerStop,
}

pub enum DealerStop { Disabled, First, FirstAtTarget }
pub enum FinalRiichiSticks { LeaveOnTable, FirstBySeat, ShareFirst(RiichiStickSplit) }
pub enum RiichiStickSplit { ByStick, RoundDown }

pub struct RankingRules {
    pub return_points: i32,
    pub placement: PlacementBonus,
    pub ties: RankTies,
}

pub enum PlacementRow {
    Three([i32; 3]),
    Four([i32; 4]),
}

pub enum FloatingBonus {
    Three([[i32; 3]; 4]),
    Four([[i32; 4]; 5]),
}

pub enum PlacementBonus {
    Fixed(PlacementRow),
    ByFloatingCount {
        threshold: i32,
        by_count: FloatingBonus,
    },
}

pub enum RankTies { SeatOrder, Share(TieRemainder) }
pub enum TieRemainder { Exact, SeatOrder }
```

| Field or Variant | Semantics |
|---|---|
| `repeat_on_dealer_agari` | Whether the dealer repeats after winning a hand. On multiple ron, checks whether the dealer is among the actual winners. |
| `exhaustive_repeat` | On an exhaustive draw: `Disabled` rotates the deal, `IfTenpai` repeats only if the dealer is tenpai, `Always` always repeats. |
| `repeat_on_abortive_draw` | Whether the dealer repeats after an abortive draw (independent of whether honba accumulates). |
| `tobi` | `BelowZero` ends the match when any seat drops strictly below `0` (`0` continues); `ZeroOrBelow` also triggers at `0`; `Disabled` allows negative scores to continue. |
| `target_points` | Target score threshold shared by sudden-death extension and `DealerStop::FirstAtTarget`. Must be `None` when neither feature uses it. |
| `extend_one_wind` | When the scheduled final wind round finishes with no player at or above `target_points`, extends the match by at most one additional wind (**South extension for Tonpuu; West extension for Hanchan**). During extension, match completion is evaluated after each round's settlement and repeat rules; a second extra wind round is never entered. |
| `last_dealer.on_agari`, `last_dealer.on_tenpai` | Configures agari-yame and tenpai-yame for the final scheduled dealer. `Disabled` continues normal repeat rules; `First` ends the match if the dealer is in 1st place; `FirstAtTarget` additionally requires the dealer to have reached `target_points`. Adjudicated automatically online. |
| `final_riichi_sticks` | Disposition of unclaimed riichi sticks at match end. `LeaveOnTable` leaves them unallocated in the final ledger; `FirstBySeat` awards them to 1st place (ties broken by starting seat order); `ShareFirst` divides them among all seats tied for 1st. |
| `RiichiStickSplit::ByStick` | Splits each 1,000-point stick individually in 100-point increments, awarding indivisible remainders by starting seat order. For example, three players tied for 1st splitting two sticks receive `800 / 600 / 600`. |
| `RiichiStickSplit::RoundDown` | Divides the entire pool once by the number of tied winners, truncating sub-point remainders; any unallocated remainder is recorded separately in the final ledger. |
| `ranking.return_points` | Subtracted from each seat's final points to produce the raw score prior to placement bonuses. |
| `ranking.placement` | `Fixed` lists placement bonuses from 1st to last place (3 entries for 3-player, 4 for 4-player). `ByFloatingCount` chooses a row by the number of seats at or above `threshold`, where `by_count[0]` through `by_count[player_count]` are each ordered from 1st to last place. |
| `ranking.ties` | `SeatOrder` breaks ties strictly in fixed starting-seat order (`EAST`, `SOUTH`, `WEST`, `NORTH`). `Share` pools the placement bonuses of the tied ranks and divides them: `Exact` keeps exact rational shares, while `SeatOrder` distributes in 100-point (`0.1` match-point) increments and awards indivisible remainders in starting-seat order. |

Sudden-death extension and last-dealer stop conditions are evaluated using actual point totals immediately after round settlement, without pre-crediting unclaimed table riichi sticks to 1st place. Eligible dealer repeats and last-dealer stop checks run before deciding whether to rotate the deal, enter the extension wind, or finish the match. During extension, `RoundState.round_wind` reflects the active wind round while `GameConfig.length` retains its initial value.

All placement bonuses are stored as **raw point-stick equivalents** (for instance, `+15.0` match points is stored as `15_000`). When a fixed placement table includes oka, the 1st-place entry already includes the full oka; the engine never adds an extra oka from `return_points - starting_points`. Placement bonuses apply only when computing `GameResult` match scores, whereas `GameState.points` always tracks actual point sticks.

At match end, rankings and tie groups are determined from point totals **before** distributing `final_riichi_sticks`; then `final_riichi_sticks` is applied and `ranking` computes the final scores. A seat that receives an extra 100-point stick remainder due to seat order does not thereby break the tie or take sole possession of a shared placement bonus. ([M-League Official Rules Ch. 6](https://m-league.jp/about/) · [EMA Rules §3.7](https://mahjong-europe.org/portal/images/docs/Riichi-rules-2025-EN.pdf))

## 8. Configuration Validation

```rust
pub enum AbortiveDrawKind {
    FourWindDiscards,
    FourRiichi,
    TripleRon,
}

pub enum RulesError {
    ZeroHonbaPoints,
    EmptyAkaDora,
    InvalidAkaCount { man: u8, pin: u8, sou: u8 },
    AkaTileOutsideMode { mode: GameMode, tile: Tile },
    IndivisibleNotenPool { mode: GameMode, points: u32 },
    MissingTargetPoints,
    UnusedTargetPoints,
    KitaRequiresThreePlayer,
    UnsupportedAbortiveDraw { kind: AbortiveDrawKind },
    PlacementModeMismatch { expected: GameMode, found: GameMode },
    InvalidTieUnit {
        points: i32,
        place: usize,
        floating_count: Option<usize>,
    },
}

// Public method signature:
// GameConfig::validate(&self) -> Result<(), RulesError>
```

`validate()` is a pure function called before starting a new match and after decoding a game record. Error messages pinpoint the offending field; for floating-count placement tables, errors report both the row index (`floating_count`) and 1-based rank (`place`, in `1..=mode.player_count()`).

| Check | Constraint |
|---|---|
| Honba | If `settlement.honba` is `Some(HonbaRules { ron, tsumo_per_payer })` and either value is `0`, returns `ZeroHonbaPoints`. No honba must be expressed explicitly as `None`. |
| Red Dora | `RedFives { man: 0, pin: 0, sou: 0 }` or an empty `Custom` set returns `EmptyAkaDora` (use `Disabled` instead); any suit count `> 4` returns `InvalidAkaCount`; in 3-player mode, `man > 0` or any tile in `Custom` outside `mode.tile_set()` returns `AkaTileOutsideMode`. |
| Noten Pool | Must be divisible by `6` in 4-player mode (divisible evenly for 1, 2, or 3 tenpai seats) and by `2` in 3-player mode (divisible evenly for 1 or 2 tenpai seats). `0` is valid. |
| Kita | `agari.kita == true` is valid only in `GameMode::ThreePlayer`; enabling it in 4-player mode returns `KitaRequiresThreePlayer`. |
| 3-Player Abortive Draws | In 3-player mode, `four_wind_discards`, `four_riichi`, and `triple_ron` must all be `false`, or `UnsupportedAbortiveDraw` is returned (`kyuushu_kyuuhai` and `four_kans` remain allowed). |
| Placement Table Mode | `ranking.placement.mode()` must match `config.mode`, or `PlacementModeMismatch` is returned. |
| Target Points | Required (`Some(target)`) whenever `extend_one_wind` is `true` or either `last_dealer.on_agari` or `last_dealer.on_tenpai` is `FirstAtTarget`; otherwise returns `MissingTargetPoints`. Must be `None` when none of those three consume it; otherwise returns `UnusedTargetPoints`. |
| Tie-Share Units | `RankTies::Share(TieRemainder::SeatOrder)` distributes in 100-point units, so every entry in the configured placement table must be a multiple of `100`. `Exact` accepts arbitrary integers. |

Independent rules may be freely combined: `noten_pool = 0` can be paired with `honba = Some(HonbaRules::STANDARD_FOUR_PLAYER)`, `honba = None` can be paired with `noten_pool = 3_000`, and `stack_yakuman = false` still allows enabling individual double yakuman. Validity never requires matching a built-in preset.

Point multiplication, multi-seat transfers, and ranking summation use sufficiently wide intermediate types and check bounds before writing back to state. Configuration validation does not replace runtime overflow checking.

## 9. Built-In Presets

Use `FourPlayerPreset::all()` or `ThreePlayerPreset::all()` to iterate over
one mode in declaration order. Both iterators support `len()` and `rev()`.
The existing `ALL` arrays remain available. To enumerate both modes
without depending on array lengths, use `RulePreset::all()`.

```rust
use riichi_mahjong::rules::{GameConfig, GameLength, RulePreset};

for preset in RulePreset::all() {
    let config = GameConfig::from_preset(preset, GameLength::Hanchan);
    assert_eq!(config.mode, preset.mode());
}
```

The tables below list the complete field assignments for all 15 four-player presets and 3 online three-player presets. The three online platforms use `GameConfig::majsoul(mode, length)`, `GameConfig::tenhou(mode, length)`, and `GameConfig::riichi_city(mode, length)`; the 12 four-player league presets are zero-argument associated functions (fixed `FourPlayer` + `Hanchan`); and the unified entry point is `GameConfig::from_preset(RulePreset, GameLength)`. Even when a distribution branch is unreachable under a preset (such as multi-ron fields under head bump), deterministic field values are still specified for construction, serialization, and replay comparison.

All 4-player league factories default to `GameLength::Hanchan`, `open_tanyao = true`, `ryuuiisou_requires_hatsu = false`, and `repeat_on_dealer_agari = true` (red-dora presets use `AkaDora::STANDARD_FOUR_PLAYER`; non-red presets use `AkaDora::Disabled`). All three online 3-player presets enable `kita = true`, `aka_dora = AkaDora::STANDARD_THREE_PLAYER`, `noten_pool = 2_000`, `honba = Some(HonbaRules::STANDARD_THREE_PLAYER)` (200 on ron, 100 per payer on tsumo), `starting_points = 35_000`, `target_points = Some(40_000)`, keep `kyuushu_kyuuhai` and `four_kans`, and disable the 4-player-only abortive draws (`four_wind_discards`, `four_riichi`, `triple_ron`). Their remaining differences are summarized below:

| 3-Player Factory | Start / Return | Placement Bonus (1st–3rd, incl. oka) | Kan Dora | Double Yakuman / Kokushi Rob Ankan | Pao |
|---|---:|---|---|---|---|
| `majsoul(ThreePlayer, _)` | 35,000 / 35,000 | `+15, 0, -15` | `DelayedOpen`, `BeforeNextDeclaration` | All On / Yes | Daisangen, Daisuushii (`TriggeringYakuman`) |
| `tenhou(ThreePlayer, _)` | 35,000 / 40,000 | `+35, 0, -20` (+20 uma +15 oka) | `DelayedOpen`, `BeforeNextRinshan` | All Off / No | Daisangen, Daisuushii (`EntireHand`) |
| `riichi_city(ThreePlayer, _)` | 35,000 / 40,000 | `+35, 0, -20` (+20 uma +15 oka) | `BeforeRinshan` | All On / Yes | Daisangen, Daisuushii, Suukantsu Minkan, Minkan Rinshan |

### 9.1 Winning-Hand Fields (`AgariRules`)

In the "Ura" column, `All` stands for `AllRevealed` and `Off` stands for `Disabled`. In "Double Yakuman", `All On` / `All Off` applies to all four fields of `DoubleYakumanRules`. "13+ Han" shows `KazoeLimit`.

`majsoul(mode, length)` uses `DealerOpening::FourteenTiles` in both 3-player and 4-player modes; all other presets use `DealerOpening::ActualDraw`. ([Mahjong Soul Official Ranked Rules](https://mahjongsoul.com/news/46/))

| Factory | Ippatsu | Red | Ura | Kiriage | 13+ Han | Double Yakuman | Stack Yakuman | Double-Wind Pair Fu | Kokushi Rob Ankan | Renhou Mangan |
|---|---:|---:|---|---:|---|---|---:|---:|---:|---:|
| `majsoul(FourPlayer, _)` | Yes | Yes | All | No | `Yakuman` | All On | Yes | 4 | Yes | No |
| `tenhou(FourPlayer, _)` | Yes | Yes | All | No | `Yakuman` | All Off | Yes | 4 | No | No |
| `riichi_city(FourPlayer, _)` | Yes | Yes | All | No | `Yakuman` | All On | Yes | 4 | Yes | No |
| `m_league()` | Yes | Yes | All | Yes | `Sanbaiman` | All Off | Yes | 2 | No | No |
| `jpml_official()` | No | No | Off | No | `Yakuman` | All Off | Yes | 2 | No | No |
| `npm()` | Yes | No | All | Yes | `Sanbaiman` | All Off | Yes | 2 | No | No |
| `saikouisen()` | Yes | No | All | Yes | `Sanbaiman` | All Off | Yes | 2 | No | No |
| `saikouisen_classic()` | No | No | Off | No | `Sanbaiman` | All Off | Yes | 2 | No | No |
| `mu_league()` | No | No | Off | No | `Sanbaiman` | All Off | No | 2 | No | No |
| `mu_cup()` | No | No | Off | No | `Sanbaiman` | All Off | No | 2 | No | No |
| `rmu_a()` | Yes | No | All | Yes | `Yakuman` | All Off | Yes | 2 | No | No |
| `rmu_b()` | No | No | Off | Yes | `Yakuman` | All Off | Yes | 2 | No | No |
| `rmu_m()` | Yes | Yes | All | Yes | `Yakuman` | All Off | Yes | 2 | No | No |
| `wrc()` | Yes | No | All | Yes | `Yakuman` | All Off | Yes | 2 | No | Yes |
| `ema()` | Yes | No | All | Yes | `Sanbaiman` | All Off | No | 2 | Yes | Yes |

### 9.2 In-Round Play Fields (`PlayRules`)

In "Tenpai", `Concealed` is `ConcealedOnly` and `OwnMelds` is `IncludeOwnMelds`. In "Temp Furiten End", `Discard` is `OwnDiscard` and `Draw/Call` is `OwnDrawOrCall`. In "Riichi Wall", `OwnDraw`, `LiveTile`, and `Any` correspond to `OwnDrawRemaining`, `LiveTileRemaining`, and `Any`.

| Factory | Ron | Kan Dora | Kuikae Ban | Riichi Min Points | Riichi Wall | Riichi Ankan | Tenpai | Temp Furiten End |
|---|---|---|---|---:|---|---|---|---|
| `majsoul(FourPlayer, _)` | `Multiple` | `DelayedOpen`, `BeforeNextDeclaration` | `SameTileAndSuji` | 1,000 | `OwnDraw` | `KeepWaits` | `Concealed` | `Draw/Call` |
| `tenhou(FourPlayer, _)` | `Multiple` | `DelayedOpen`, `BeforeNextRinshan` | `SameTileAndSuji` | 1,000 | `OwnDraw` | `KeepWaits` | `Concealed` | `Discard` |
| `riichi_city(FourPlayer, _)` | `Multiple` | `BeforeRinshan` | `SameTileAndSuji` | 1,000 | `OwnDraw` | `KeepWaits` | `Concealed` | `Draw/Call` |
| `m_league()` | `HeadBump` | `BeforeRinshan` | `SameTileAndSuji` | `None` | `LiveTile` | `KeepShape` | `OwnMelds` | `Discard` |
| `jpml_official()` | `HeadBump` | `Disabled` | `SameTileAndSuji` | `None` | `LiveTile` | `KeepYaku` | `OwnMelds` | `Discard` |
| `npm()` | `HeadBump` | `BeforeRinshan` | `SameTileAndSuji` | `None` | `Any` | `KeepShape` | `OwnMelds` | `Discard` |
| `saikouisen()` | `HeadBump` | `BeforeRinshan` | `SameTileAndSuji` | `None` | `LiveTile` | `KeepShape` | `OwnMelds` | `Discard` |
| `saikouisen_classic()` | `HeadBump` | `Disabled` | `Disabled` | `None` | `LiveTile` | `Disabled` | `OwnMelds` | `Discard` |
| `mu_league()` | `HeadBump` | `Disabled` | `Disabled` | `None` | `Any` | `Disabled` | `OwnMelds` | `Discard` |
| `mu_cup()` | `HeadBump` | `Disabled` | `Disabled` | `None` | `Any` | `Disabled` | `OwnMelds` | `Discard` |
| `rmu_a()` | `HeadBump` | `BeforeRinshan` | `SameTileAndSuji` | `None` | `Any` | `KeepShape` | `OwnMelds` | `Discard` |
| `rmu_b()` | `HeadBump` | `Disabled` | `SameTileAndSuji` | `None` | `Any` | `KeepShape` | `OwnMelds` | `Discard` |
| `rmu_m()` | `HeadBump` | `BeforeRinshan` | `SameTileAndSuji` | `None` | `Any` | `KeepShape` | `OwnMelds` | `Discard` |
| `wrc()` | `HeadBump` | `AfterRinshan` | `SameTileAndSuji` | `None` | `Any` | `KeepShape` | `OwnMelds` | `Draw/Call` |
| `ema()` | `Multiple` | `BeforeRinshan` | `SameTileAndSuji` | `None` | `LiveTile` | `KeepShape` | `OwnMelds` | `Draw/Call` |

Both `DelayedOpen` presets set `reveal_on_tsumo = false`; Mahjong Soul uses `BeforeNextDeclaration`, while Tenhou uses `BeforeNextRinshan`. Under both, a direct rinshan tsumo after a minkan or kakan does not count the not-yet-revealed kan dora indicator. Under WRC's `AfterRinshan`, the indicator is revealed before the actor's action window opens, so a direct rinshan tsumo does count it. ([Mahjong Soul Ranked Rules](https://mahjongsoul.com/news/46/) · [Tenhou 4-Player Manual](https://cdn.tenhou.net/man/) · [WRC Rules §8.7](https://www.worldriichi.org/s/WRC-Rules-2025-42fx.pdf))

### 9.3 Abortive Draws, Settlement & Dealer Repeat

The five abortive-draw switches are `kyuushu_kyuuhai / four_wind_discards / four_riichi / four_kans / triple_ron`. "First 4" means all except `triple_ron`. In "Honba (Ron/Tsumo)", `300/100` denotes `Some(HonbaRules::STANDARD_FOUR_PLAYER)`.

| Factory | Enabled Abortive Draws | Nagashi Mangan | `noten_pool` | Honba (Ron/Tsumo) | `exhaustive_repeat` | Repeat on Abortive | `multi_ron_honba` | `multi_ron_riichi_sticks` |
|---|---|---:|---:|---|---|---:|---|---|
| `majsoul(FourPlayer, _)` | First 4 | Yes | 3,000 | 300/100 | `IfTenpai` | Yes | `NearestWinner` | `NearestWinner` |
| `tenhou(FourPlayer, _)` | All 5 | Yes | 3,000 | 300/100 | `IfTenpai` | Yes | `NearestWinner` | `NearestWinner` |
| `riichi_city(FourPlayer, _)` | All 5 | Yes | 3,000 | 300/100 | `IfTenpai` | Yes | `NearestWinner` | `NearestWinner` |
| `m_league()` | None | No | 3,000 | 300/100 | `IfTenpai` | No | `NearestWinner` | `NearestWinner` |
| `jpml_official()` | None | No | 3,000 | 300/100 | `IfTenpai` | No | `NearestWinner` | `NearestWinner` |
| `npm()` | None | No | 3,000 | 300/100 | `IfTenpai` | No | `NearestWinner` | `NearestWinner` |
| `saikouisen()` | None | No | 3,000 | 300/100 | `IfTenpai` | No | `NearestWinner` | `NearestWinner` |
| `saikouisen_classic()` | None | No | 0 | 300/100 | `Disabled` | No | `NearestWinner` | `NearestWinner` |
| `mu_league()` | None | No | 0 | `None` | `IfTenpai` | No | `NearestWinner` | `NearestWinner` |
| `mu_cup()` | None | No | 3,000 | `None` | `IfTenpai` | No | `NearestWinner` | `NearestWinner` |
| `rmu_a()` | None | No | 3,000 | 300/100 | `IfTenpai` | No | `NearestWinner` | `NearestWinner` |
| `rmu_b()` | None | No | 3,000 | 300/100 | `IfTenpai` | No | `NearestWinner` | `NearestWinner` |
| `rmu_m()` | None | No | 3,000 | 300/100 | `IfTenpai` | No | `NearestWinner` | `NearestWinner` |
| `wrc()` | None | No | 3,000 | 300/100 | `IfTenpai` | No | `NearestWinner` | `NearestWinner` |
| `ema()` | None | No | 3,000 | 300/100 | `IfTenpai` | No | `EachWinner` | `RefundThenNearest` |

For head-bump presets, the two multi-ron distribution fields are never executed. Under Mahjong Soul, three legal ron claims resolve as a triple ron win; under Tenhou and Riichi City, the same claims trigger a triple-ron abortive draw. Saikouisen Classic charges no noten pool yet still accumulates honba; Mu-Cup accumulates no honba yet still charges a 3,000-point noten pool. ([Mahjong Soul Ranked Rules](https://mahjongsoul.com/news/46/) · [Tenhou Manual](https://tenhou.net/man/index.html) · [Saikouisen Classic Common Regulations](https://saikouisen.com/news/pro_ama_classic_2026/) · [Mahjong Rengo Competition Regulations](https://mu-mahjong.jp/tournament/%E7%AB%B6%E6%8A%80%E8%A6%8F%E5%AE%9A/) · [EMA Rules §4.1](https://mahjong-europe.org/portal/images/docs/Riichi-rules-2025-EN.pdf))

### 9.4 Pao Rules (`PaoRules`)

All presets set `ron_payment = PaoRonPayment::SplitWithSourceSeat`. Honba cells are written as `Tsumo Payer / Ron Payer`, where `Liable` is `Liable`, `All` is `TsumoHonba::AllOpponents`, and `Source` is `RonHonba::SourceSeat`. Presets without pao or without honba still list deterministic stored values for their inactive branches.

| Factory | Daisangen / Daisuushii / Suukantsu Minkan / Minkan Rinshan | `prior_sets` | `scope` | Single Honba | Composite Honba |
|---|---|---|---|---|---|
| `majsoul(FourPlayer, _)` | Yes / Yes / No / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Liable` | `Liable / Liable` |
| `tenhou(FourPlayer, _)` | Yes / Yes / No / No | `IncludeAnkan` | `EntireHand` | `Liable / Liable` | `Liable / Liable` |
| `riichi_city(FourPlayer, _)` | Yes / Yes / Yes / Yes | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Liable` | `Liable / Liable` |
| `m_league()` | Yes / Yes / Yes / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Liable` | `Liable / Liable` |
| `jpml_official()` | Yes / Yes / Yes / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Source` | `All / Liable` |
| `npm()` | No / No / No / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Source` | `Liable / Source` |
| `saikouisen()` | No / No / No / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Source` | `Liable / Source` |
| `saikouisen_classic()` | No / No / No / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Source` | `Liable / Source` |
| `mu_league()` | Yes / Yes / No / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Source` | `Liable / Source` |
| `mu_cup()` | Yes / Yes / No / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Source` | `Liable / Source` |
| `rmu_a()` | No / No / No / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Source` | `Liable / Source` |
| `rmu_b()` | No / No / No / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Source` | `Liable / Source` |
| `rmu_m()` | Yes / Yes / Yes / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Liable` | `Liable / Liable` |
| `wrc()` | Yes / Yes / Yes / No | `IncludeAnkan` | `TriggeringYakuman` | `Liable / Source` | `All / Source` |
| `ema()` | Yes / Yes / No / No | `CalledOnly` | `TriggeringYakuman` | `Liable / Source` | `Liable / Source` |

**JPML composite pao honba.** At 1 honba with Daisangen pao combined with Tsuuiisou, on tsumo the three opponents pay 100 each, whereas on ron dealt by a third seat the liable seat pays 300. For a single Daisangen, tsumo honba (300) is paid by the liable seat and third-party ron honba (300) is paid by the source seat. This follows the published legacy JPML "Yakuman Pao" specification for double yakuman; while the current JPML rules portal is public, this specific table cell could not be independently re-verified in the latest revision. This project extends the same composite rule to three or more combined natural yakuman. ([JPML Legacy Specification](https://www.ma-jan.or.jp/column_other/115081.html) · [JPML Current Rules Portal](https://www.ma-jan.or.jp/activity/game_rule.html))

**Riichi City regular minkan pao.** Follows this project's "direct rinshan only" model: on a direct rinshan tsumo after a minkan, honba is paid by the feeder. If the player declares a consecutive kan instead, the next rinshan tile does not inherit the earlier minkan's liability. ([Riichi City Official Rules Portal](https://www.mahjong-jp.com/news/detail/JtEEDtcbuRCoZsYywQ8vvSG8LmofrOxW))

WRC provides worked per-player payment examples for composite yakuman. M-League assigns honba to the liable seat, and Tenhou additionally places the entire hand's principal under pao liability on composite yakuman. Reading `honba.single`, `honba.composite`, and `scope` expresses all of these differences cleanly. ([WRC Rules §11.2.1](https://www.worldriichi.org/s/WRC-Rules-2025-42fx.pdf) · [M-League Rules Ch. 8](https://m-league.jp/about/) · [Tenhou Manual](https://cdn.tenhou.net/man/))

### 9.5 Match End, Return Points & Ranking

All presets set `repeat_on_dealer_agari = true`. "Last Dealer (Agari / Tenpai)" corresponds to `last_dealer.on_agari` and `last_dealer.on_tenpai`. Placement bonuses are displayed in thousands of points (actual configuration values are multiplied by `1_000`) and already include any applicable oka.

| Factory | Start / Return | `tobi` | `target_points` | `extend_one_wind` | Last Dealer (Agari / Tenpai) | `final_riichi_sticks` | Placement Bonus (1st–4th, in k) | Ties |
|---|---:|---|---|---:|---|---|---|---|
| `majsoul(FourPlayer, _)` | 25,000 / 25,000 | `BelowZero` | `Some(30_000)` | Yes | `FirstAtTarget / FirstAtTarget` | `FirstBySeat` | `+15, +5, -5, -15` | `SeatOrder` |
| `tenhou(FourPlayer, _)` | 25,000 / 30,000 | `BelowZero` | `Some(30_000)` | Yes | `FirstAtTarget / FirstAtTarget` | `FirstBySeat` | `+40, +10, -10, -20` | `SeatOrder` |
| `riichi_city(FourPlayer, _)` | 25,000 / 30,000 | `BelowZero` | `Some(30_000)` | Yes | `FirstAtTarget / FirstAtTarget` | `FirstBySeat` | `+50, +10, -10, -30` | `SeatOrder` |
| `m_league()` | 25,000 / 30,000 | `Disabled` | `None` | No | `Disabled / Disabled` | `ShareFirst(RiichiStickSplit::ByStick)` | `+50, +10, -10, -30` | `Share(TieRemainder::SeatOrder)` |
| `jpml_official()` | 30,000 / 30,000 | `Disabled` | `None` | No | `Disabled / Disabled` | `LeaveOnTable` | Floating table (below) | `Share(TieRemainder::Exact)` |
| `npm()` | 25,000 / 30,000 | `Disabled` | `None` | No | `Disabled / Disabled` | `LeaveOnTable` | `+50, +10, -10, -30` | `Share(TieRemainder::Exact)` |
| `saikouisen()` | 30,000 / 30,000 | `Disabled` | `None` | No | `Disabled / Disabled` | `LeaveOnTable` | `+30, +10, -10, -30` | `Share(TieRemainder::Exact)` |
| `saikouisen_classic()` | 30,000 / 30,000 | `Disabled` | `None` | No | `Disabled / Disabled` | `LeaveOnTable` | `+12, +4, -4, -12` | `Share(TieRemainder::Exact)` |
| `mu_league()` | 30,000 / 30,000¹ | `Disabled` | `None` | No | `Disabled / Disabled` | `LeaveOnTable` | `+12, +4, -4, -12` | `Share(TieRemainder::Exact)` |
| `mu_cup()` | 30,000 / 30,000¹ | `Disabled` | `None` | No | `Disabled / Disabled` | `LeaveOnTable` | `+12, +4, -4, -12` | `Share(TieRemainder::Exact)` |
| `rmu_a()` | 30,000 / 30,000 | `Disabled` | `None` | No | `Disabled / Disabled` | `LeaveOnTable` | `+15, +5, -5, -15` | `Share(TieRemainder::Exact)` |
| `rmu_b()` | 30,000 / 30,000 | `Disabled` | `None` | No | `Disabled / Disabled` | `LeaveOnTable` | `+15, +5, -5, -15` | `Share(TieRemainder::Exact)` |
| `rmu_m()` | 25,000 / 30,000 | `Disabled` | `None` | No | `Disabled / Disabled` | `LeaveOnTable` | `+50, +10, -10, -30` | `Share(TieRemainder::Exact)` |
| `wrc()` | 30,000 / 30,000 | `Disabled` | `None` | No | `Disabled / Disabled` | `LeaveOnTable` | `+15, +5, -5, -15` | `Share(TieRemainder::Exact)` |
| `ema()` | 30,000 / 30,000 | `Disabled` | `None` | No | `Disabled / Disabled` | `ShareFirst(RiichiStickSplit::RoundDown)` | `+15, +5, -5, -15` | `Share(TieRemainder::Exact)` |

¹ Both Mahjong Rengo Mu presets use `starting_points = ranking.return_points = 30_000`. **The current official tournament text for starting and return points remains to be re-verified.** The association's competition regulations verify the noten-pool distinction between the two events, and the Mu-Cup prospectus verifies no honba, tenpai dealer repeat, placement bonuses, and split ties. ([Mahjong Rengo Competition Regulations](https://mu-mahjong.jp/tournament/%E7%AB%B6%E6%8A%80%E8%A6%8F%E5%AE%9A/) · [Mu-League](https://mu-mahjong.jp/?p=97) · [Mu-Cup Prospectus](https://mu-mahjong.jp/tournament/%CE%BC%E3%82%AB%E3%83%83%E3%83%97/))

`jpml_official().ranking.placement` uses `PlacementBonus::ByFloatingCount { threshold: 30_000, by_count: ... }`. Reaching 30,000 points counts as floating. Both endpoint rows (`0` and `4`) are explicitly zeroed:

| Floating Count | 1st | 2nd | 3rd | 4th |
|---:|---:|---:|---:|---:|
| 0 | 0 | 0 | 0 | 0 |
| 1 | +12,000 | -1,000 | -3,000 | -8,000 |
| 2 | +8,000 | +4,000 | -4,000 | -8,000 |
| 3 | +8,000 | +3,000 | +1,000 | -12,000 |
| 4 | 0 | 0 | 0 | 0 |

JPML's published regulations list the 1-, 2-, and 3-floater distributions. The factory stores the `0` and `4` rows explicitly so table lookup never needs to borrow another row's values. ([JPML Official Rules Guide](https://www.ma-jan.or.jp/class_2/51422.html) · [JPML Published Placement Table](https://www.ma-jan.or.jp/column_other/115081.html))

### 9.6 Sources & Implementation Conventions

| Preset | Scope & Mapping Notes |
|---|---|
| `majsoul(FourPlayer, _)` | 4-player standard ranked. Double and triple ron are allowed; double-wind pair is 4 fu; delayed open kan dora; all four single-yaku double yakuman enabled. The manual phrases temporary furiten clearing as "one's next draw turn," mapped here to `OwnDrawOrCall`. Tournament-room override parameters are outside this factory. ([Mahjong Soul Official Ranked Rules](https://mahjongsoul.com/news/46/)) |
| `tenhou(FourPlayer, _)` | 4-player ari-ari (open tanyao + red dora) ranked. Triple-ron abortive draw, concealed-only tenpai qualification, temporary furiten clears on own discard, and entire-hand pao on composite yakuman. The 1st-place `+40` combines `+20` uma and `+20` oka. ([Tenhou Official Manual](https://tenhou.net/man/index.html)) |
| `riichi_city(FourPlayer, _)` | 4-player ranked. Immediate kan dora on all kans, double ron allowed, triple-ron abortive draw, plus Suukantsu minkan pao and regular minkan rinshan pao. Because the official portal is a dynamic page, field-by-field verification against static public text was not possible; `KeepWaits`, concealed-only tenpai, `OwnDrawOrCall` furiten end, `TriggeringYakuman` pao scope, and honba assignment are recorded as this project's explicit mapping. ([Riichi City Official Rules Portal](https://www.mahjong-jp.com/news/detail/JtEEDtcbuRCoZsYywQ8vvSG8LmofrOxW)) |
| `m_league()` | Standard Hanchan rules. Pao principal covers only the fed yakuman, and honba is paid by the liable seat. Match-end ties split riichi sticks stick-by-stick and assign indivisible placement-bonus remainders by starting seat order. ([M-League Official Rules](https://m-league.jp/about/)) |
| `jpml_official()` | Japan Professional Mahjong League Official Rules (historically Rule A). No abortive draws, 13+ han capped at quadruple mangan (`KazoeLimit::Yakuman`), and no Renhou. See §9.4 for composite pao honba basis. `wrc()` separately implements the World Riichi Championship rulebook. ([Current Competition Rules](https://www.ma-jan.or.jp/activity/game_rule.html) · [Quadruple Mangan Revision](https://ron2.jp/custom/21900/) · [Revision Notes](https://note.com/lush_shrew4710/n/n5819fde3bb3c)) |
| `npm()` | Nihon Pro Mahjong Association Jan-oh-sen standard rules. Kiriage mangan, no pao, regular han capped at Sanbaiman. The `+50` 1st-place bonus includes oka. Allows riichi without a remaining own draw (`RiichiWall::Any`), and exhaustive-draw tenpai excludes tiles exhausted by own melds (`IncludeOwnMelds`). ([NPM Official Rules](https://npm2001.com/about/rule/) · [Competition Regulations](https://npm2001.com/about/regulations/)) |
| `saikouisen()` | Saikouisen standard rules. Tenpai dealer repeat, 3,000-point noten pool, 300 points total per honba. No pao, no abortive draws, and `IncludeOwnMelds` tenpai qualification. ([Saikouisen Rules](https://saikouisen.com/about/rules/) · [Standard Regulations](https://saikouisen.com/pdf/saikouisen_regulation.pdf)) |
| `saikouisen_classic()` | Dealer repeats only on dealer agari; kuikae permitted; ankan forbidden after riichi. Zero noten pool, yet honba still accumulates. While tabletop Classic does not penalize noten riichi, this engine offers `Action::Riichi` only to genuinely tenpai hands and adjudicates exhaustive-draw tenpai automatically. ([Saikouisen Rules](https://saikouisen.com/about/rules/) · [Classic Common Regulations](https://saikouisen.com/news/pro_ama_classic_2026/)) |
| `mu_league()` | Kuikae permitted, ankan forbidden after riichi, natural yakuman do not stack. No honba and no noten pool. Official exam questions confirm riichi is allowed without a remaining own draw and list no exception for the final discard, so this project uses `RiichiWall::Any`. See §9.5 for the starting/return points note. ([Mahjong Rengo Detailed Regulations](https://mu-mahjong.jp/wp-content/uploads/2025/01/murule_202501.pdf) · [Official Exam](https://mu-mahjong.jp/wp-content/uploads/2024/04/2024spring_kijutsu.pdf) · [Answer Key Q5(8)](https://mu-mahjong.jp/wp-content/uploads/2024/11/2024spring_a_kijutsu_r2.pdf)) |
| `mu_cup()` | Likewise permits kuikae, forbids ankan after riichi, disables natural yakuman stacking, and uses `RiichiWall::Any`. No honba, 3,000-point noten pool on exhaustive draw, and tenpai dealer repeat. See §9.5 for the starting/return points note. ([Mahjong Rengo Detailed Regulations](https://mu-mahjong.jp/wp-content/uploads/2025/01/murule_202501.pdf) · [Mu-Cup Prospectus](https://mu-mahjong.jp/tournament/%CE%BC%E3%82%AB%E3%83%83%E3%83%97/)) |
| `rmu_a()` | RMU Base Competition Rules (Rule A). Ippatsu, ura dora, and kan dora enabled; no red dora, no pao. Because the official text refers to "exhausting one's own tiles" without enumerating meld shapes, this project maps tenpai to `IncludeOwnMelds`. ([RMU Official Rules](https://rmu.jp/rule)) |
| `rmu_b()` | Removes ippatsu, ura dora, and kan dora from RMU Rule A while retaining starting/return points, placement bonuses, tenpai mapping, and no-pao settings. ([RMU Official Rules](https://rmu.jp/rule)) |
| `rmu_m()` | Adds red dora to RMU Rule A, changes starting points to 25,000 with corresponding placement bonuses, and adopts M-League pao rules while preserving RMU's kazoe yakuman and final riichi-stick handling (`LeaveOnTable`). Tenpai uses `IncludeOwnMelds`. ([RMU Official Rules](https://rmu.jp/rule)) |
| `wrc()` | Follows the WRC 2025 English Rulebook: 13+ han quadruple mangan (`KazoeLimit::Yakuman`), standalone Renhou Mangan, head bump, `KanDora::AfterRinshan`, and final riichi sticks left on the table. Three yakuman pao triggers and composite honba follow §§9.1.1 and 11.2.1. ([WRC Official Rulebook](https://www.worldriichi.org/s/WRC-Rules-2025-42fx.pdf)) |
| `ema()` | Follows the EMA 2025 Rulebook: multiple ron enabled, each winner receives full honba, winners first reclaim their own riichi sticks from the current round (`RefundThenNearest`), Kokushi may rob ankan, natural yakuman do not stack, and final riichi sticks are split among tied 1st-place seats (`RoundDown`). Tabletop tenpai declaration and vocalization priority map to automatic tenpai adjudication and deterministic arbitration. ([EMA Official Rulebook](https://mahjong-europe.org/portal/images/docs/Riichi-rules-2025-EN.pdf)) |

When an official rulebook states only that tied placement bonuses are divided equally without specifying remainder rounding, this project uses `Share(TieRemainder::Exact)`. When a rulebook refers only to "the previous / next turn" without naming a state-machine transition, this project uses the concrete clearing point listed in §9.2. When yakuman pao text mentions only feeding the final set without addressing prior ankans, this project uses the `prior_sets` value listed in §9.4. Recorded matches always retain their complete expanded configuration and execution semantics.

## 10. Internal Layout & Module Contracts

```text
rules/
  mod.rs          GameConfig, GameLength, and public re-exports
  agari.rs        Winning-hand scoring, dora han (including kita), fu, and yakuman
  play.rs         Ron arbitration, kan dora timing, riichi, tenpai qualification, and abortive draws
  settlement.rs   Round-end point distribution, pao, and honba payment tables
  end.rs          Dealer repeat, sudden-death extension, last-dealer stop, and final riichi sticks
  ranking.rs      Return points, fixed placement rows (PlacementRow), floating-count bonuses (FloatingBonus), and tie handling
  presets.rs      15 four-player + 3 three-player real-world rule factories and RulePreset enums
  validate.rs     GameConfig::validate and RulesError
```

| Module | Integration Contract |
|---|---|
| `core` | Provides `GameMode` (including `GameMode::player_count(self)`, `tile_set()`, `seats()`, etc.), `TileSet`, `SeatMap<T>`, `KitaTiles`, physical tiles, tile types, seats, melds, `Action`, and `Response`. `Action::Kita` corresponds to `agari.kita`, and `Action::KyuushuKyuuhai` corresponds to `abortive_draw.kyuushu_kyuuhai`. `core` never reads match-level configuration. |
| `algorithm` | Theoretical shanten, ukeire, and improvement APIs explicitly accept `TileSet` (`TileSet::FourPlayer` / `TileSet::ThreePlayer`). `agari_info` accepts `&AgariContext` (including `mode` and `kita`) and `&AgariRules`, producing `AgariInfo` from winning facts, active indicators, and rules. Base points are read via `AgariInfo::base_points()`. |
| `engine` | Holds a validated, match-immutable `GameConfig`. Reads 4-player vs. 3-player from `config.mode`, Tonpuu vs. Hanchan from `config.length`, and the active wind round from `RoundState.round_wind`. The engine handles legal options, response locking, tenpai qualification, kita and robbing kita, indicator reveals, honba counters, pao facts, and settlement. When riichi is established, active ippatsu is initialized to `config.agari.ippatsu`. Four wind discards produce `AbortReason::FourWindDiscards`. Ron source is stored in `EndReason::Ron { winners, source_seat }`, and exhaustive-draw outcomes in `EndReason::ExhaustiveDraw { tenpai, nagashi_mangan }`. `AgariDetails`, `PointTransfer`, and `RoundContinuation` are assembled into `EndResult`, and final match standings into `GameResult`. |
| `trace` | Both the first JSONL line's `header.config` (`LogLine::Header { config }`) and the flattened `EngineLog.config` store the full configuration. Recovery replays under the recorded configuration and verifies adjudication. Review reads stored `GameChange` and `EndResult` values; single-seat projection exposes only seat-visible `SeatObservation` and `SeatVisibleChange` values. |
| `runner` | `Runner::start(game_config, store)` runs `game_config.validate()` and persists the `header` before opening service. Recovery uses `record.config` directly. `SubmitReceipt` is returned and updates are published only after the submission result is durably persisted. Rooms, identity, timers, shuffling, and concrete storage backends are handled by higher server layers. |

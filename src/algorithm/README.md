# `riichi_mahjong::algorithm` Design

`algorithm` provides synchronous hand-efficiency queries, reusable hand analysis, and winning-hand (agari) evaluation. Hand-efficiency queries derive shape from the concealed hand. Callers can also supply unseen counts to evaluate the effective draws. Winning-hand evaluation combines the concealed hand with declared melds, the physical winning tile, round context, and applicable rules.

Visible remaining tiles, furiten, win-opportunity eligibility, honba, riichi sticks, pao liability, and actual point payments are handled by `engine`.

## 1. Public API

The concealed hand refers to tiles currently held in hand; melds (including closed kans / ankan) are stored separately. `n` is the number of melds the concealed hand needs to form in a standard shape, ranging over `0..=4`.

| Function | Inputs | Returns |
|---|---|---|
| `shanten` | `TileCounts` of a `3n+1` or `3n+2` concealed hand, `TileSet` | `i8`. A complete hand returns `-1`, tenpai returns `0` and invalid input returns `i8::MAX`. |
| `try_shanten` | Same as `shanten` | `Option<i8>`. Empty hands, sizes divisible by three and tiles outside the chosen set return `None`. |
| `shanten_breakdown` | Same as `shanten` | `Option<ShantenBreakdown>` with independent standard, Chiitoitsu and Kokushi values. Invalid hand sizes and excluded tiles return `None`. |
| `waits` | `TileCounts` of a `3n+1` concealed hand | `[Option<WaitInfo>; 34]`, listing all wait kinds for each winning tile type. |
| `ukeire` | `TileCounts` of a `3n+1` concealed hand, `TileSet` | `[bool; 34]`, marking draws that strictly lower shanten (`TileSet::ThreePlayer` never marks `2m..=8m`). |
| `improvements` | `TileCounts` of a `3n+1` concealed hand, `TileSet` | `[bool; 34]`, marking draws that can improve theoretical ukeire (`TileSet::ThreePlayer` never marks `2m..=8m`). |
| `decompose_hand` | `TileCounts` of a `3n+1` concealed hand, winning `TileType` | `Vec<AgariCandidate>`, enumerating all distinct decompositions and winning-tile placements. |
| `agari_info` | Concealed `&Hand`, `&Melds`, physical winning `Tile`, `&AgariContext`, `&AgariRules` | `Result<AgariInfo, AgariError>`. Returns the selected decomposition and han/fu breakdown, distinguishing incomplete hands, no yaku, and rule-forbidden win methods. |

Arrays returned per tile type always use `TileType::index()`. Pure-hand queries merge red fives and regular fives into the same `TileType`, whereas winning-hand scoring evaluates red dora by physical tile identity. `TileCounts` also implements `FromStr` and `Display` for compact MPSZ notation (such as `"123m055p789s1122z"`, folding `0m`/`0p`/`0s` into regular fives).

**One-shot queries.** `wait_mask` returns theoretical winning tile types, `ukeire_mask(&counts, tile_set)` returns effective draws, and `improvements_mask(&counts, tile_set)` returns improving draws. All three return a runtime `TileMask` bitset, require a `3n+1` concealed hand, and return an empty set when the tile count is inapplicable. `iter()` yields tile types in ascending index order, the low 34 bits of `bits()` correspond to tile types, and `to_bool_array()` converts to `[bool; 34]`. Use `waits` when wait shapes (such as ryanmen or tanki) must be distinguished.

`can_agari` and `agari_base_points` take the same arguments as `agari_info`. `can_agari` returns `Result<bool, AgariInputError>`, returning `Ok(false)` for incomplete hands, no yaku, and forbidden win methods. `agari_base_points` returns `Result<u32, AgariError>`, equivalent to extracting base points from the full result. Regular evaluation uses stack-based decomposition, while Tenhou highest-tile scoring reuses full scoring. All entry points preserve full physical-tile validation and identical error precedence.

**Reusable queries.** `DrawAnalysis::new(&counts, tile_set)` accepts `3n+1` tiles and exposes `counts`, `tile_set`, `shanten`, `wait_mask`, `ukeire_mask`, `theoretical_ukeire_count`, and `improvements_mask`; computing the theoretical ukeire count reuses the cached ukeire mask on the same instance. `DiscardAnalysis::new(&counts, tile_set)` accepts `3n+2` tiles and exposes `counts`, `tile_set`, and `shanten`; `after_discard(kind)` returns the post-discard `DrawAnalysis`, and `discards()` yields one analysis per held tile type in ascending index order. Both constructors return `None` when the tile count does not apply or contains tiles outside `tile_set`.

For a valid 3-player hand (containing no `2m..=8m`), tenpai detection is equivalent under `TileSet::FourPlayer` and `TileSet::ThreePlayer`, and `wait_mask` never produces `2m..=8m`. At `shanten >= 1`, `TileSet::ThreePlayer` forbids forming sequences or pairs with `2m..=8m`, so `1m` and `9m` can only form triplets or pairs, and theoretical ukeire and improvements scan only the 27 valid 3-player tile types.

**Unseen copies.** Pass the array from `PlayerView::remaining_invisible()` or `engine::remaining_invisible` to `DrawAnalysis::remaining_ukeire(&unseen)` for effective tile types and their positive unseen counts. Use `remaining_ukeire_count(&unseen)` for the total. Both queries reuse the theoretical mask. An exhausted wait contributes zero copies and remains in `wait_mask()`. For a discard decision, reuse the same array for every child because the discarded copy remains visible.

### 1.1 Karaten (Empty Waits) and Fifth-Copy Waits

- **Theoretical karaten is allowed.** As long as a tile type completes the required concealed shape, theoretical queries retain it as a wait even if all four copies are already visible—including when all four are in the player's own melds or ankan.
- **Waiting on a fifth copy in the concealed hand is forbidden.** When the concealed hand already holds four copies of a tile type, that type cannot be drawn or won on. Target shapes searched by `shanten` likewise obey the four-copy-per-type cap in the concealed hand—for example, `1111m` cannot rely on a fifth `1m` to form a triplet plus a pair, and is therefore `1`-shanten.
- For a `3n+1` concealed hand, `shanten == 0` is equivalent to at least one `Some` entry in `waits`. In this state `ukeire` marks the exact same tile types as `waits`, and each wait has at least one `decompose_hand` candidate.
- Exhaustive-draw tenpai recognition is handled by `engine` according to `rules.play.tenpai_tiles`. `IncludeOwnMelds` may exclude waits exhausted by the player's own melds, while theoretical `algorithm` functions remain purely concealed-hand scoped.

### 1.2 Ukeire and Improvements

`ukeire` determines whether drawing a given tile type strictly lowers shanten. Theoretical ukeire count sums `4 - concealed_count(kind)` over all marked effective tile types.

`improvements` tests each drawable tile type not already marked by `ukeire` by drawing it and then discarding one tile. A draw is marked `true` if there exists a discard satisfying both conditions:

1. The post-discard shanten equals the original hand's shanten.
2. Recomputed on the post-discard concealed hand, the theoretical ukeire count strictly increases.

At tenpai the same comparison uses theoretical winning copies. A tanki wait changing to a wider ryanmen wait is one example.

### 1.3 Per-pattern queries

Both analysis types expose `shanten_breakdown()`. The `standard` field always applies. The `chiitoitsu` and `kokushi` fields are `Some` only with 13 or 14 concealed tiles. Each value uses the usual -1 for completion and 0 for tenpai. The minimum across applicable patterns equals `shanten()`.

Use `breakdown.for_pattern(pattern)` and `draw.ukeire_mask_for(pattern)` for a specific `HandPattern`. An inapplicable pattern gives `None` and an empty mask. `HandPattern::Any` measures progress against the overall minimum. A draw can bring a more distant pattern closer while leaving that minimum unchanged.

### 1.4 Unseen improvements and discard reports

Use the same unseen counts as for `remaining_ukeire`. The algorithm caps each count at the copies outside the original hand and ignores excluded tile types. As with any unseen count, these copies may include opponents' hands and the dead wall.

- `DrawAnalysis::remaining_improvements_mask(&unseen)` considers every available draw outside the effective set. A qualifying discard preserves shanten and strictly increases unseen effective copies. The drawn copy is deducted and the discarded copy stays visible. With `123m5p`, one unseen 5p and four unseen 6p, drawing 6p and cutting 5p improves the wait from one to three unseen copies. The theoretical count stays at three.
- `DrawAnalysis::improvement_paths(&unseen)` lists every qualifying draw and discard pair in ascending draw then discard order. Each `Improvement` reports the resulting non-exhausted effective types, their total copies and the gain over the original hand.
- `DiscardAnalysis::discard_reports(&unseen)` lazily yields a `DiscardReport` per distinct held type in index order. Each row includes the post-discard breakdown, unseen effective and improving types and both copy totals. Each draw type contributes its copies once even when several discards work. Use `discards()` for queries that can skip improvement search.

These queries merge red and ordinary fives and evaluate shape only. Applications use the engine's legal actions to filter discards and must account for yaku and furiten separately.

## 2. Internal Submodules

| Submodule | Responsibility |
|---|---|
| `counts` | Concealed tile-type counts, `TileType`-indexed access, and MPSZ `FromStr` / `Display`. |
| `mask` | Compact 34-bit `TileMask` set and ascending iterator. |
| `shape` | Tenpai wait queries, hand decomposition, and winning-tile placement. |
| `shanten` | Shanten lookup tables, ukeire, and improvement queries. |
| `yaku` | Yaku and natural yakuman evaluation from decompositions, win context, and rules. |
| `dora` | Dora indicator wrapping and omote, aka, ura, and kita dora counting. |
| `fu` | Itemized fu breakdown, fixed-fu shapes, and rounding. |
| `scoring` | Base-point calculation from han, fu, yakuman multiplier, and rules. |
| `evaluation` | Implements `agari_info`, `can_agari`, and `agari_base_points`, evaluating candidates and selecting the final result. |

The module root re-exports the query functions, `TileMask`, hand-analysis types, and agari breakdown types.

### 2.1 Counts and Decomposition

```rust
struct TileCounts([u8; 34]);

enum AgariShape {
    Standard {
        pair: TileType,
        groups: Vec<ClosedGroup>,
    },
    Chiitoitsu {
        pairs: [TileType; 7],
    },
    Kokushi {
        pair: TileType,
    },
}

enum ClosedGroup {
    Sequence(TileType),
    Triplet(TileType),
}

enum AgariTilePlacement {
    Pair,
    Group(usize),
    KokushiMissingTile,
}

struct AgariCandidate {
    shape: AgariShape,
    placement: AgariTilePlacement,
}

struct WaitInfo {
    kinds: Vec<WaitKind>,
}
```

`TileCounts` wraps the count array with `TileType`-based access and MPSZ `FromStr` / `Display` conversions. `Sequence` stores its starting tile type and `Triplet` stores its repeated tile type. `AgariShape::Standard.groups` records only melds decomposed from the concealed hand, and `Group(usize)` indexes into canonically sorted `groups`. Chiitoitsu and Kokushi 13-way wait (`juusanmen_machi`) use `Pair`, while completing a single missing terminal or honor in Kokushi uses `KokushiMissingTile`.

After adding the winning tile for standard shapes, tile counts modulo 3 across Man, Pin, Sou, and honors pinpoint which suit contains the pair. Search proceeds from the lowest remaining tile type, builds canonically sorted melds on the stack, and enumerates every distinct placement the winning tile can occupy. Chiitoitsu and Kokushi are evaluated separately and only for 13 concealed tiles plus one winning tile.

Deduplication eliminates duplicates caused purely by meld permutation while preserving placements that alter wait kind, yaku, or fu. For instance, `123456789m4456p` winning on `4p` can be interpreted either as a `44p` pair with a `56p` ryanmen completing `456p`, or as an existing `456p` sequence with a `4p` tanki wait. `waits` aggregates deduplicated `WaitKind`s per tile type, while `agari_info` scores each placement during the search. When scores tie, it compares candidates directly in the canonical order used by `decompose_hand`. This avoids collecting and sorting a separate list of decompositions.

Yaku evaluation prefers `suit()`, `ordinal()`, `neighbor(offset)`, `TileType::from_suit_ordinal()`, and `Suit::tile_types()`. A meld's representative tile comes from `Meld::started_by()`, and all physical tiles in a meld come from `Meld::all_tiles()`.

### 2.2 Shanten Lookup Table

All standard-shape shanten, ukeire, and discard analyses (covering both 4-player `TileSet::FourPlayer` and 3-player `TileSet::ThreePlayer`) share a single compact lookup table `data/shanten_lookup.bin` (253,631 bytes). Under the constraints of at most four copies per tile type and at most 14 tiles total, single-suit fill-distance profiles are deduplicated and precomputed in stages:

| Section | Structure & Size | Contents |
|---|---|---|
| Suit page directory + page data | `5⁶ × u16` (31,250 B) + `1,024 × 5³` (128,000 B) | Splits a 9-rank number suit into its first 6 and last 3 ranks as a two-level base-5 index, mapping to 126 deduplicated distance profiles. |
| Honor page directory + page data | `5⁵ × u8` (3,125 B) + `105 × 5²` (2,625 B) | Splits the 7 honor types into the first 5 and last 2 as a two-level base-5 index, mapping to 55 deduplicated distance profiles. |
| Two-suit merge table | `126 × 126` (15,876 B) | 180 intermediate states from merging any two number-suit profiles (also directly represents the merged Pin + Sou state in 3-player mode). |
| Three-suit merge table | `180 × 126` (22,680 B) | 180 combined number-suit states from merging a two-suit intermediate state with the third number suit. |
| Final distance table | `180 × 55 × 5` (49,500 B) | Minimum tiles required to complete `0..=4` target melds plus one pair from a number-suit state and an honor state; subtracting `1` yields standard shanten. |
| 3-player Man keys + non-sequence merge table | `5² × u8` (25 B) + `10 × 55` (550 B) | 10 sequence-free profiles for 3-player `(1m, 9m)` and their merge table with the 55 honor profiles (closed back into the existing 55 honor profiles, directly reusing the final distance table). |

The table is generated from first principles via rank-by-rank dynamic programming by [generate_shanten_lookup.py](../../tools/generate_shanten_lookup.py), with no dependency on external prebuilt tables. Run `python tools/generate_shanten_lookup.py` to regenerate it, or pass `--check` to verify the committed artifact.

For 13- or 14-tile concealed hands, shanten takes the minimum across standard, Chiitoitsu, and Kokushi shapes. Because suit merging is commutative and associative, `DrawAnalysis` and `DiscardAnalysis` cache per-suit indices and the three two-suit partial merges in 4-player mode (or Pin, Sou, `(1m, 9m)`, and honor states in 3-player mode) for incremental lookups.

The first six ranks of a number suit are three pairs of base-5 digits. A single multiplication combines the three base-25 values into the page index. Each intermediate coefficient fits in 16 bits. The special hands share a pass over the 34 counts to tally distinct types and pairs, both overall and among terminals and honors.

A draw lowers the distance to any shape by at most one tile. Only shapes tied for the current minimum can contribute to ukeire. The standard search groups draws by suit to reuse the other suits' merged state, then combines their results with effective draws for any tied special hands. In tenpai, this mask is also the set of winning tile types. Only `waits` needs to enumerate the placements for each wait.

Improvements and two-draw bot analysis share the same draw-and-discard search. Discarding the drawn tile restores the original hand, so the search only needs to consider swaps with a different held tile. Removing a tile first can increase the distance by at most one. If it does, only a replacement that lowers this new distance can preserve the original shanten.

## 3. Agari Context

The `Hand` passed to `agari_info` does not yet include the winning tile. The concealed hand has `3n+1` tiles and there are `4-n` melds, with each kan counting as one fixed meld. The chosen `AgariCandidate` together with the input melds constitutes the complete winning hand.

| `AgariContext` field | Meaning |
|---|---|
| `mode` | Match `GameMode` (`FourPlayer` / `ThreePlayer`), determining tile-set validity, valid seat winds (`NORTH` is forbidden in 3-player mode), and dora indicator wrapping (`1m <-> 9m` in 3-player mode). |
| `round_wind` | Prevailing round wind. |
| `seat_wind` | Winner's seat wind for the round (`TileType::EAST` implies dealer). |
| `method` | Winning method and yaku-relevant timing facts (`AgariMethod`). Tsumo distinguishes normal tsumo, rinshan, haitei, and eligible first-turn tsumo (`FirstTsumo`). Ron distinguishes normal ron, eligible first-turn ron (`FirstRon` for Renhou), houtei, robbing kakan (`RobKakan`), robbing ankan (`RobAnkan`), and robbing kita (`RobKita`, which does not score Chankan and preserves ippatsu). |
| `riichi` | Not in riichi, or established regular riichi / double riichi, carrying whether ippatsu is currently active. |
| `kita` | Winner's established kita physical tiles for the round (non-empty only in 3-player mode when `rules.kita == true`; excluded from shape, menzen, Tanyao, Chinitsu, etc., but counted in `DoraHan.kita`, stacked into omote/ura dora when West is an indicator, and blocking Tenhou/Chiihou/Renhou). |
| `dora_indicators` | Active omote dora indicators at scoring time, preserving duplicate tile types. |
| `ura_indicators` | Active ura dora indicators applicable to this winner at scoring time, preserving duplicate tile types. |

Menzen (closed hand) status is derived from the meld kinds; ankan and kita both preserve menzen. Yakuhai, winning-tile placement, open/closed treatment of a triplet completed by ron, and red-dora count are all derived from the inputs. When kita tiles are present, `AgariMethod::Rinshan` is allowed even without any kan meld.

`AgariRules` lives in `riichi_mahjong::rules`. The algorithm reads `open_tanyao`, `ippatsu`, `aka_dora`, `ura_dora`, `kiriage_mangan`, `kazoe_limit`, `double_yakuman` (`kokushi_juusanmen_machi`, `suuankou_tanki`, `chuuren_kyuumen_machi`, `daisuushii`), `stack_yakuman`, `dealer_opening`, `double_wind_pair_fu`, `ryuuiisou_requires_hatsu`, `kokushi_rob_ankan`, `renhou_mangan`, and `kita`. See [rules/README.md](../rules/README.md) Section 4 for the full configuration.

## 4. Han, Fu, and Base Points

```rust
enum HanResult {
    Regular {
        yaku: Vec<YakuItem>,
        dora: DoraHan,
    },
    Yakuman {
        items: Vec<YakumanItem>,
    },
}

struct YakuItem {
    yaku: Yaku,
    han: u8,
}

struct DoraHan {
    omote: u8,
    aka: u8,
    ura: u8,
    kita: u8,
}

struct YakumanItem {
    yakuman: Yakuman,
    multiplier: u8,
}

enum FuResult {
    Calculated {
        items: Vec<FuItem>,
        raw: u16,
        rounded: u16,
    },
    Fixed {
        reason: FixedFuReason,
        fu: u16,
    },
    NotApplicable,
}

struct FuItem {
    reason: FuReason,
    fu: u16,
}

struct AgariInfo {
    candidate: AgariCandidate,
    scoring_tile: Option<TileType>,
    han: HanResult,
    fu: FuResult,
    base_points: u32,
}
```

Regular han results separate yaku from dora. `omote` includes both the initial omote dora and any active kan dora, `aka` counts red dora, `ura` is calculated from the rules and the winner's active ura indicators, and `kita` counts established 3-player kita tiles. A regular hand must have at least one yaku before dora are counted. Regular hands reaching 13 or more han are capped according to `kazoe_limit` while retaining the regular han breakdown. Natural yakuman records each scored `Yakuman` (such as `Yakuman::Kokushi { juusanmen_machi }` and `Yakuman::Chuuren { kyuumen_machi }`) along with its multiplier under the applicable rules.

`FuReason` distinguishes base fu, closed ron fu, tsumo fu, triplet/kan fu, value-pair fu, wait fu, and minimum ron fu adjustment. Meld fu items carry the tile type and open/closed status used during fu scoring. Standard fu calculation stores both the pre-rounding `raw` value and the rounded-up `rounded` value. Fixed-fu shapes such as Chiitoitsu and Pinfu Tsumo store `FixedFuReason` and their fixed fu value; yakuman uses `NotApplicable`.

## 5. Highest-Point Selection

`AgariInfo::base_points()` returns the base points after applying table rules. It is the sole primary value for highest-point selection and the hand value read by `engine` when computing actual payments. Candidates are prioritized in the following order:

1. Higher `base_points` wins.
2. When `base_points` are tied, natural yakuman takes precedence over a regular hand that reaches the same value via accumulated han.
3. When both are regular hands, higher total han (including dora) wins; if total han is also tied, higher final scoring fu wins. Thus 4 han 30 fu beats 3 han 60 fu when both have the same base points.
4. Any remaining tie takes the first candidate under a fixed canonical decomposition order—comparing shape, pair, canonically sorted melds, and winning-tile placement in sequence. This order is independent of search traversal order and variant spelling.

When Tenhou uses `DealerOpening::FourteenTiles`, `agari_info` and `agari_base_points` compare the highest base points obtainable by treating each tile type in the 14-tile opening hand as the winning tile, breaking ties in tile-type index order. Any alternate tile type selected is recorded in `AgariInfo.scoring_tile`, and the decomposition placement corresponds to that tile type.

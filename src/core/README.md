# `riichi_mahjong::core` Design

`core` defines the shared domain primitives for 4-player and 3-player (sanma) Riichi Mahjong: game modes and tile sets, tile types, physical tiles, fixed seats and mode-sized `SeatMap<T>`, hands, melds, kita tiles, discards, walls, and player choices. Yaku evaluation works through suits, in-suit ordinals, and tile predicates, while global tile-type indices back compact storage such as count arrays.

## 1. Modes, Tile Sets, Tile Types, and Physical Tiles

`GameMode` distinguishes `FourPlayer` (4-player) and `ThreePlayer` (3-player / sanma). `TileSet` distinguishes `FourPlayer` (all 34 tile types / 136 physical tiles) and `ThreePlayer` (27 tile types / 108 physical tiles, omitting `2m..=8m`). Methods on `GameMode`—including `tile_set()`, `seats()`, `player_count() -> usize` (`seat_count` is internal `pub(crate)`), `wall_len()`, `rinshan_count()`, `allows_chi()`, and `opponents_in_order(source)`—provide mode-derived geometry and rules metadata.

`Suit` has five groups. `TileType` stores a global tile-type index in a private `u8`. In-suit ordinals start at `1`.

| `Suit` | In-suit order | `TileType` indices |
|---|---|---|
| `Man` | 1m through 9m | `0..=8` |
| `Pin` | 1p through 9p | `9..=17` |
| `Sou` | 1s through 9s | `18..=26` |
| `Wind` | East, South, West, North | `27..=30` |
| `Dragon` | Haku (White), Hatsu (Green), Chun (Red) | `31..=33` |

| API | Behavior |
|---|---|
| `TileType::from_index(index)` | Constructs a tile type from a global index; returns `None` if out of range. |
| `TileType::from_suit_ordinal(suit, ordinal)` | Constructs a tile type from a suit and 1-based in-suit ordinal; returns `None` if out of range. `(Suit::Wind, 1)` is East; `(Suit::Dragon, 1)` is Haku. |
| `TileType::index()`, `suit()`, `ordinal()` | Return the global index, suit, and 1-based in-suit ordinal respectively. |
| `TileType::all()` | Iterates over all 34 tile types in global index order. |
| `TileType::neighbor(offset)` | Returns a relative tile within the same number suit (e.g., `3p` with offset `-2` yields `1p`). Returns `None` if crossing below `1` or above `9`, or if called on an honor tile. |
| `TileType::from_str(s)` / `Display` | Parses and formats a single two-character MPSZ tile token (`1m`–`9m`, `1p`–`9p`, `1s`–`9s`, `1z`–`7z`), returning `CoreError::InvalidNotation` on malformed input. |
| `Suit::tile_type_count()` | Returns the number of tile types in the suit. |
| `Suit::tile_types()` | Iterates over the suit's `TileType`s in ascending `ordinal()` order. |
| `TileType::with_copy(copy_index)` | Constructs a specific physical tile from a tile type and copy index in `0..=3`. |
| `Tile::tile_type()`, `copy_index()` | Extract the tile type and copy index (`0..=3`) from a physical tile. |
| `TileSet::contains_type(tile_type)`, `contains_tile(tile)` | Check whether a tile type or physical tile belongs to the tile set (`TileSet::ThreePlayer` excludes `2m..=8m`). |
| `TileSet::tile_types()`, `tiles()` | Iterate in order over all valid tile types or physical tiles in the tile set. |

Winds and dragons are checked via `suit() == Suit::Wind` and `suit() == Suit::Dragon`. `is_number()` identifies suited number tiles and `is_honor()` is equivalent to `!is_number()`. `is_terminal()` identifies 1s and 9s of number suits, `is_terminal_or_honor()` identifies terminals and honors (yaochuuhai), and `is_simple()` is equivalent to `!is_terminal_or_honor()`.

For Sanshoku patterns, `TileType::from_suit_ordinal(other_suit, tile_type.ordinal())` retrieves the matching rank in another suit. Ittsu can step from rank `1` of a suit using offsets `+3` and `+6`. Chuuren Poutou can iterate over `Suit::tile_types()` and query counts by tile type. Dora indicator wrapping is resolved in `algorithm` using `TileSet`: Pin, Sou, Wind, and Dragon cycles are identical in 4-player and 3-player modes (West indicates North, North indicates East, Chun indicates Haku, and 9p indicates 1p), while in 3-player mode Man wraps directly between `1m` and `9m`.

`Tile` represents a physical tile with an ID in `0..=135` (3-player mode reuses the same physical ID space, simply omitting the IDs for `2m..=8m`). Each tile type has four physical copies. Red-dora (aka dora) identity is not hard-coded into `Tile`; instead, `rules::AkaDora` determines it per rule set (supporting no red fives, standard 3-red, 3-player 2-red / 4-red via `AkaDora::THREE_PLAYER_FOUR_RED`, and arbitrary custom physical tile sets). Shanten and hand-decomposition queries merge red fives and regular tiles into the same `TileType`.

Tile-type notation uses `1m`–`9m`, `1p`–`9p`, `1s`–`9s`, and `1z`–`7z`, supported symmetrically by `Display` and `FromStr`. Haku has `ordinal() == 1` within `Suit::Dragon` and formats/parses as `5z`.

## 2. Seats, `SeatMap`, Hands, and Kita Tiles

For input from a client or a replay, use `try_next_in`, `try_prev_in`,
`try_distance_from_in`, `try_seat_wind_in` and `GameMode::try_opponents_in_order`.
They return `None` if any supplied seat is inactive. Their counterparts
without `try_` panic in both debug and release builds for inactive seats.
North is a valid tile in sanma, but `Seat::NORTH` cannot act in a sanma match.

`Seat` wraps a wind `TileType` and exposes four fixed table seats: `Seat::EAST`, `Seat::SOUTH`, `Seat::WEST`, and `Seat::NORTH`. `Seat::EAST` denotes the starting East seat throughout the entire match; 3-player mode activates only `EAST`, `SOUTH`, and `WEST`. Turn-order helpers are parameterized by mode: `next_in(mode)`, `prev_in(mode)`, `distance_from_in(origin, mode)`, `seat_wind_in(dealer, mode)`, and `Seat::from_index_in(index, mode)`. `engine` computes each player's round seat wind from their fixed seat and the current dealer—for example, when the starting South player is dealer, their fixed seat is `Seat::SOUTH` and their seat wind is `TileType::EAST`.

`SeatMap<T>` is a compact, stack-allocated container holding 3 or 4 per-seat entries according to `GameMode`. On the wire it encodes as a flat JSON array of length 3 or 4, supporting indexing by `Seat`, checked access (`get` / `get_mut`), iteration, and mapping.

`Hand` stores a `Vec<Tile>` sorted by physical tile ID, performing insertions and removals by physical identity. The tile drawn on the current turn is held separately by the active `engine` phase. When hand-efficiency analysis needs tile-type counts, a 34-element count array is derived from the concealed hand. `Hand` also implements `FromStr` for compact MPSZ notation (such as `"123m055p789s1122z"`), allocating red fives (`0m`/`0p`/`0s`) from low copy indices (`0, 1, ...`) and regular fives from high copy indices (`3, 2, ...`) to match all standard `AkaDora` presets.

`KitaTiles` stores a 3-player seat's established kita (North dora) physical tiles in declaration order (at most 4 distinct `TileType::NORTH` tiles). Kita tiles enter neither `Melds` nor `Discards`; storing them separately preserves a closed hand (menzen) and prevents interference with Nagashi Mangan or discard furiten.

## 3. Melds

`Melds` stores a player's declared melds in formation order, up to four groups. New melds are appended, and a kakan upgrades an existing pon in place so that `meld_index` references in round history remain valid.

```rust
enum Meld {
    Chi { tiles: [Tile; 2], called: Tile, from: Seat },
    Pon { tiles: [Tile; 2], called: Tile, from: Seat },
    Ankan { tiles: [Tile; 4] },
    Minkan { tiles: [Tile; 3], called: Tile, from: Seat },
    Kakan { tiles: [Tile; 2], called: Tile, from: Seat, added: Tile },
}
```

`tiles` are the physical tiles contributed from the player's own hand, and `called` is the physical tile claimed from `from`. A `Kakan` inherits the original pon's `tiles`, `called`, and `from`, while `added` records the fourth physical tile added to upgrade it.

`Meld::all_tiles()` iterates over every physical tile in the group, including `called` and `added` where applicable—for example, a `Pon` stores two tiles in `tiles`, while `all_tiles()` yields all three.

`Meld::started_by(&self) -> Tile` applies to all five meld variants. It selects the physical tile with the smallest `ordinal()`, breaking ties by smallest `copy_index()`. A `345p` chi is always represented by `3p` regardless of whether `3p` came from the player's hand or was called, and triplets and kans likewise produce a result independent of insertion order. Yaku evaluation can retrieve the representative tile type via `meld.started_by().tile_type()`.

`Meld` represents only established melds. When a kakan is declared, `engine` retains the original `Pon` while resolving robbing-the-kan (chankan), upgrading it to `Kakan` only after the declaration passes.

## 4. Discards

`Discards` stores a player's discard river in chronological order. Discards claimed by other players remain in place for discard furiten, Nagashi Mangan, source lookup, and replay review.

```rust
enum DiscardKind {
    Tsumogiri,
    Tedashi,
}

struct MeldRef {
    seat: Seat,
    meld_index: usize,
}

struct Discard {
    tile: Tile,
    kind: DiscardKind,
    called_by: Option<MeldRef>,
}
```

`engine` determines tsumogiri vs. tedashi by physical tile identity: discarding the exact physical tile drawn on the current turn produces `Tsumogiri`, whereas discarding from the previously held hand produces `Tedashi`. Discarding immediately after a chi or pon is always `Tedashi`. Discard events carry the same `Discard` struct.

`called_by` stores a `MeldRef` recording the caller's fixed seat and the resulting meld's `meld_index` in their `Melds` (symmetric with `DiscardRef` in `engine::change`). Once a chi, pon, or minkan is established, the corresponding discard's `called_by` field is updated.

## 5. Wall

`Wall` internally distinguishes 136-tile (4-player) and 108-tile (3-player) walls while presenting a single wire encoding `{ tiles, front, back }`, deriving `Wall::mode()` from `tiles.len()`. Each round's `GameMessage::Wall` stores the full wall order so replays can reconstruct it deterministically.

| Mode | Total tiles | Initial `front / back` | Rinshan section (max replacements) | Initial live wall `0..initial_live_end` | 5 omote / ura indicator positions |
|---|---:|---|---:|---:|---|
| `FourPlayer` | 136 | `0 / 135` | `135..=132` (4 tiles) | `0..122` (52 dealt, 70 live draws remaining) | Omote `[131, 129, 127, 125, 123]` / Ura `[130, 128, 126, 124, 122]` |
| `ThreePlayer` | 108 | `0 / 107` | `107..=100` (8 tiles, covering up to 4 kans + 4 kitas) | `0..94` (39 dealt, 55 live draws remaining) | Omote `[99, 97, 95, 93, 91]` / Ura `[98, 96, 94, 92, 90]` |

The live-draw region is `front..live_end`, where `live_end = initial_live_end - (initial_back - back)`. Each legal rinshan replacement draw takes the tile at `back` and decrements `back` by one, shortening the tail of the live wall by one tile at the same time. A replacement draw requires both a live tile available to shift into the dead wall and a remaining rinshan tile. Both 4-player and 3-player walls pair omote and ura indicators per vertical stack (upper omote indicator, lower ura indicator), matching a physical dead wall and external tile-sequence encodings (such as Mahjong Soul / Riichi City) and guaranteeing that drawn live tiles, revealed omote/ura indicators, and rinshan tiles remain strictly disjoint. `Wall::from_tile_sequence` and `Wall::to_tile_sequence` convert directly to and from 2-character-per-tile sequence strings, reporting malformed sequences via `CoreError::InvalidTileSequence`.

## 6. Player Choices

`Action` represents a player's choices on their own turn, including discarding after a chi or pon. `Response` represents a reaction to another player's discard, kan declaration, or kita declaration.

```rust
enum Action {
    Discard(Tile),
    Riichi(Tile),
    Tsumo,
    Ankan(TileType),
    Kakan { tile: Tile, meld_index: usize },
    Kita(Tile),
    KyuushuKyuuhai,
}

enum Response {
    Pass,
    Ron,
    Chi { tiles: [Tile; 2] },
    Pon { tiles: [Tile; 2] },
    Minkan { tiles: [Tile; 3] },
}
```

`Riichi` carries the riichi declaration discard. `Kakan.tile` is the physical tile to add to the existing pon identified by `meld_index`. `Kita(Tile)` carries the physical North tile being declared. For `Chi`, `Pon`, and `Minkan`, `tiles` holds the physical tiles contributed from the responder's own hand; the tile being responded to is determined by the active `engine` window.

## 7. Validation and Module Boundaries

- Constructing `Tile`, `TileType`, and `Seat` validates bounds. Queries returning `Option` return `None` when out of range; constructors and mutators that report failure reasons return `CoreError` (including `CoreError::InvalidTileSequence` for malformed wall sequences and `CoreError::InvalidNotation` for malformed MPSZ strings).
- `Wall` verifies per mode that every physical tile of the 136-tile 4-player tile set or 108-tile 3-player tile set appears exactly once. `Hand`, `Meld`, and `KitaTiles` check physical tile uniqueness and structural legality: a chi must consist of three consecutive tiles of one number suit, and pons and kans must share a single tile type.
- `Melds` preserves indices via append and in-place upgrade, while `Discards` preserves history via append and `called_by` updates. Callers can inspect or iterate over either collection.
- `engine` owns `PlayerState` along with action and response windows, determining legal choices and advancement timing. Within any response window, each seat's first legal response locks upon submission.
- Incoming `GameMessage` values carry a `window_id`. `runner` assigns a `message_id` to every received message, and `record` persists messages, processing results, and table changes. Network retransmission idempotency keys belong in the server layer.

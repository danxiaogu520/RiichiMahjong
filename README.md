# riichi-mahjong

[![Crates.io](https://img.shields.io/crates/v/riichi-mahjong.svg)](https://crates.io/crates/riichi-mahjong)
[![Docs.rs](https://docs.rs/riichi-mahjong/badge.svg)](https://docs.rs/riichi-mahjong)
[![CI](https://github.com/danxiaogu520/RiichiMahjong/actions/workflows/rust-tests.yml/badge.svg)](https://github.com/danxiaogu520/RiichiMahjong/actions/workflows/rust-tests.yml)
[![License](https://img.shields.io/crates/l/riichi-mahjong.svg)](#license)
[![MSRV](https://img.shields.io/badge/MSRV-1.88-blue.svg)](#minimum-supported-rust-version)

A comprehensive, batteries-included **4-player and 3-player (sanma) Riichi Mahjong** library in Rust — covering fast shanten & scoring algorithms, 18 validated rule presets, a deterministic game engine, event-sourced match archives with anti-cheat seat projection, native multi-platform replay parsers & auditing, a Tokio game runner, and synchronous local bots using seat-filtered views.

## Highlights

- **Unified 4-player & 3-player (Sanma) support** across every layer (`core`, `rules`, `algorithm`, `engine`, `record`, `import`), including 108-tile walls, kita (North dora) declarations, and robbing kita.
- **18 built-in rule presets** with full structural validation:
  - *4-player (15)*: Mahjong Soul, Tenhou, Riichi City, M-League, JPML Official, NPM, Saikouisen, Saikouisen Classic, Mu-League, Mu-Cup, RMU A / B / M, WRC, EMA.
  - *3-player (3)*: Mahjong Soul, Tenhou, Riichi City.
- **Fast hand-efficiency & scoring (`algorithm`)**: compile-time precomputed shanten lookup table (~248 KB, no runtime init cost), wait decomposition, ukeire & improvement masks, `DrawAnalysis` / `DiscardAnalysis`, full yaku/yakuman/dora/fu calculation, and MPSZ notation parsing (`"123m055p789s1122z"`).
- **Deterministic state machine (`engine`)**: pure synchronous `Engine` with caller-provided `Wall`s (including 2-char tile-sequence import/export via `Wall::from_tile_sequence`), exact integer settlement & rational final ranking, plus wall-less `EventTracker` for clients, AI agents, and replay auditing.
- **Game timelines, engine logs & seat projections (`record` and `trace`)**: JSON/JSONL codecs with truncated-tail recovery, canonical SHA-256 semantic fingerprints, and single-seat `SeatObservation` / `SeatVisibleChange` projections.
- **Native multi-platform replay parsers & settlement auditing (`import`)**: auto-detects and parses Tenhou (`.mjlog` XML / `tenhou.net/6` JSON / gzip), Mahjong Soul (native Protobuf / decoded JSON / gzip), Riichi City (native JSON / gzip), and MJAI JSONL, with legality and settlement verification.
- **Seat-based play** uses the same `PlayerView` for native games and observed logs. Local bots are synchronous. The optional Tokio runner handles persistence and live seat subscriptions.
- **WASM-friendly core**: with `default-features = false` (or default features), the library uses pure Rust with zero async runtime or OS process dependencies.

## Installation

The development branch uses `riichi_mahjong::trace` for engine logs.
With the published 0.2 series, use `riichi_mahjong::engine_log` instead.
Both paths use the default `record` feature and the same `EngineLog` format.

Add `riichi-mahjong` to your `Cargo.toml`:

```toml
[dependencies]
riichi-mahjong = "0.2"
```

Or pick only the features you need:

```toml
# Minimal core only (`core`, `rules`, `algorithm`, `engine` — depends only on `serde`)
riichi-mahjong = { version = "0.2", default-features = false }

# Enable everything (replay parsers, Tokio runner, local bots)
riichi-mahjong = { version = "0.2", features = ["full"] }
```

**Upgrading from 0.1.0?** See the [migration notes](https://github.com/danxiaogu520/RiichiMahjong/blob/v0.2.0/CHANGELOG.md#migrating-from-010)
for breaking API, feature and log format changes. If you already use 0.1.1,
only the dependency version needs to change.

### Feature Flags

| Feature | Default | Modules & Capabilities | Extra Dependencies |
|---|---|---|---|
| *(core)* | Always | `core`, `rules`, `algorithm`, `engine` | `serde` |
| `record` | Yes | `record` (game timelines and audits), `trace` (engine logs and seat projections) | `serde_json`, `sha2` |
| `import` | No | `import` (Tenhou / Mahjong Soul / Riichi City / MJAI parsers) | `record`, `flate2`, `prost`, `quick-xml` |
| `runner` | No | `runner` (Tokio actor driver, `LogStore` / `LogWriter`, seat streams) | `record`, `tokio` (`rt`, `sync`) |
| `full` | No | All optional features (`record`, `import`, `runner`) | All |

## Runnable examples

Run these from the repository root. The replay examples embed the
[anonymized fixtures](tests/fixtures/replay/README.md). No extra data
or server is required. See [architecture](ARCHITECTURE.md) for how
the engine, records, seat views and runner fit together.

```sh
cargo run --locked --no-default-features --example calculate_score
cargo run --locked --no-default-features --example analyze_discard
cargo run --locked --no-default-features --example play_game
cargo run --locked --no-default-features --example bot_match
cargo run --locked --features import --example replay_tenhou
cargo run --locked --features import --example player_view
cargo run --locked --features import --example audit_replay
cargo run --locked --features record --example recover_game
cargo run --locked --features runner --example run_runner
```

## Quick Start

### Shanten, Ukeire & Discard Analysis

On the development branch, use `algorithm::try_shanten(&counts, tile_set)`
to get `None` for invalid input. The original `shanten` function uses `i8::MAX`.

```rust
use riichi_mahjong::algorithm::{shanten, DiscardAnalysis, TileCounts};
use riichi_mahjong::core::{TileSet, TileType};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let counts: TileCounts = "123m456p789s11223z".parse()?;
    assert_eq!(shanten(&counts, TileSet::FourPlayer), 0);

    let analysis = DiscardAnalysis::new(&counts, TileSet::FourPlayer).unwrap();
    for (discard, after) in analysis.discards() {
        if after.shanten() == 0 {
            println!(
                "discard {discard} -> tenpai, {} waits ({} tiles)",
                after.wait_mask().len(),
                after.theoretical_ukeire_count(),
            );
        }
    }

    assert_eq!(
        analysis.after_discard(TileType::WEST).unwrap().theoretical_ukeire_count(),
        4
    );
    Ok(())
}
```

### Comparing hand patterns and discard paths

`shanten_breakdown` and both analysis types expose standard, seven-pairs
and thirteen-orphans shanten. Use `DrawAnalysis::ukeire_mask_for` to
follow a specific pattern even when a different pattern is closer.

```rust
use riichi_mahjong::algorithm::{DiscardAnalysis, DrawAnalysis, HandPattern};
use riichi_mahjong::core::{TileSet, TileType};

let set = TileSet::FourPlayer;
let mixed = DrawAnalysis::new(&"1122334455667m".parse().unwrap(), set).unwrap();
assert_eq!(mixed.shanten_breakdown().standard, 0);
assert_eq!(mixed.shanten_breakdown().chiitoitsu, Some(0));
assert_eq!(mixed.ukeire_mask_for(HandPattern::Chiitoitsu).len(), 1);

// Two discarded 5p are visible. One 5p and all four 6p are unseen.
let hand = DiscardAnalysis::new(&"123m5p123789s1222z".parse().unwrap(), set).unwrap();
let mut unseen = hand.counts().as_array().map(|held| 4 - held);
unseen[TileType::PIN_5.index()] = 1;
let east = hand.discard_reports(&unseen).find(|r| r.discard == TileType::EAST).unwrap();
assert_eq!(east.ukeire_count, 1);
assert!(east.improvements.contains(TileType::PIN_6));
let child = hand.after_discard(east.discard).unwrap();
let paths = child.improvement_paths(&unseen);
let swap = paths.iter().find(|p| p.draw == TileType::PIN_6 && p.discard == TileType::PIN_5).unwrap();
assert_eq!((swap.remaining_count, swap.gain), (3, 2));
```

`discard_reports` evaluates one row at a time. The masks and counts cover
types and copies still unseen. Multiple improving discards for the same
draw count once. See [analyze_discard](examples/analyze_discard.rs) for a
full hand and [the algorithm guide](src/algorithm/README.md) for semantics.

### Ukeire from a player's seat

Use the same unseen counts for every candidate. Moving a tile from the hand to the river keeps it visible. Unseen tiles can also be in opponents' hands or the dead wall, so the count is an upper bound on copies in the live wall.

```rust
use riichi_mahjong::{core::Action, engine::{LegalOptions, PlayerView}};

fn show_discards(view: &PlayerView) {
    let (Some(analysis), Some(unseen), LegalOptions::Actions(actions)) =
        (view.discard_analysis(), view.remaining_invisible(), &view.options)
    else { return };

    for (discard, after) in analysis.discards() {
        if !actions.iter().any(|a| matches!(a, Action::Discard(t) if t.tile_type() == discard)) {
            continue;
        }
        println!("discard {discard} -> {} shanten, {} unseen effective tiles",
            after.shanten(), after.remaining_ukeire_count(&unseen));
        for (kind, copies) in after.remaining_ukeire(&unseen) {
            println!("  {kind} × {copies}");
        }
    }
}
```

### Winning-Hand Scoring (`agari_info`)

```rust
use riichi_mahjong::algorithm::{agari_info, AgariContext, AgariMethod, AgariRiichi};
use riichi_mahjong::core::{GameMode, Hand, Melds, TileType};
use riichi_mahjong::rules::{GameConfig, GameLength};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
    let hand: Hand = "234m406p345s678s6m".parse()?;
    let win_tile = TileType::MAN_6.with_copy(1).unwrap();
    let dora_indicator = TileType::MAN_1.with_copy(0).unwrap();

    let ctx = AgariContext {
        mode: GameMode::FourPlayer,
        round_wind: TileType::EAST,
        seat_wind: TileType::SOUTH,
        method: AgariMethod::Tsumo,
        riichi: AgariRiichi::Normal { ippatsu: false },
        kita: Vec::new(),
        dora_indicators: vec![dora_indicator],
        ura_indicators: Vec::new(),
    };

    let info = agari_info(&hand, &Melds::default(), win_tile, &ctx, &config.agari)?;
    println!("han={:?}, fu={:?}, base_points={}", info.han, info.fu, info.base_points());
    Ok(())
}
```

### Deterministic Game Engine

```rust
use riichi_mahjong::core::{Action, GameMode, Seat, Tile, Wall};
use riichi_mahjong::engine::{Choice, ChoiceOptions, Engine, GameMessage, NextStep, SubmitStatus};
use riichi_mahjong::rules::{GameConfig, GameLength};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Tonpuu);
    let mut engine = Engine::new(config)?;

    // Supply a shuffled wall (136 tiles for 4-player, 108 tiles for 3-player).
    let NextStep::AwaitWall { window_id } = engine.next() else { unreachable!() };
    let wall = Wall::new(GameMode::FourPlayer.tile_set().tiles().collect::<Vec<Tile>>())?;
    let opening = engine.submit(GameMessage::Wall { window_id, wall });
    assert_eq!(opening.status, SubmitStatus::Accepted);

    // Query legal options and submit a choice.
    if let NextStep::Choose { window_id, .. } = engine.next() {
        let ChoiceOptions::Actions(actions) = engine.options(window_id, Seat::EAST).unwrap() else {
            unreachable!();
        };
        let discard = actions.iter().find(|a| matches!(a, Action::Discard(_))).unwrap().clone();
        let step = engine.submit(GameMessage::Choose {
            window_id,
            seat: Seat::EAST,
            choice: Choice::Action(discard),
        });
        println!("status={:?}, changes={}", step.status, step.changes.len());
    }
    Ok(())
}
```

### Review and local decisions

Applications own model inference, remote services and decision submission. Pass only a `PlayerView` to the decision maker. The full record can contain private hands and future events.

```rust,no_run
use riichi_mahjong::{bot::EfficiencyBot, core::Seat, import};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let record = import::parse(&std::fs::read("game.mjlog")?)?;
    let view = record.view_at(2, Seat::EAST)?;
    println!("{:?}", EfficiencyBot.choose(&view));
    Ok(())
}
```

Use `engine.view_for(seat)` for a live game or `tracker.view_for(seat)` after a batch of visible updates. For continuous playback, feed observations to one tracker instead of seeking from the beginning each time. See [record](src/record/README.md) and [import](src/import/README.md).

### Local strategy and paired matches

`EfficiencyBot` remains the shanten and visible-ukeire baseline. `StrategyBot::default()` adds legal riichi, kita, common safe tiles against riichi, tenpai scoring, calls and endgame decisions. Set `StrategyConfig::objective` to `FirstPlace` (default), `AveragePlace`, `AvoidLast` or `WinHand`. All policies receive only a `PlayerView`.

Two optional settings increase decision time. `lookahead` compares shanten progress over two uninterrupted draws without replacement. A positive `samples` runs that many paired engine simulations for each of up to three legal candidates. Each trial shuffles only unseen copies with a local seed, fills opponents' hands and the remaining wall, then plays to round end with `EfficiencyBot`. Scores use the chosen objective and round payments. A finished match gives final placement greater weight.

Sampling assumes uniformly distributed unknown tiles. It cannot recover opponents' temporary furiten or hidden hand preferences. The policy keeps its heuristic decision during riichi, on incomplete snapshots, or when a trial fails. Neither expensive option is enabled by default.

```sh
# 100 cycles with seed 42. One StrategyBot rotates against EfficiencyBot in every other seat.
cargo run --release --no-default-features --example bot_match -- 100
# One cycle with two trials per candidate and two-draw analysis
cargo run --release --no-default-features --example bot_match -- 1 2 lookahead
```

The example prints raw `BotStats` by policy slot for three- and four-player Mahjong Soul East games. Slot zero is StrategyBot. Divide firsts and placement totals by matches, and wins and deal-ins by rounds. The same wall sequence is replayed across seats within each cycle. Calls and continuations may change how many tiles or walls are consumed.

### Multi-Platform Replay Parsing & Auditing (`import` feature)

The development branch also provides [`parse_with_limits`](src/import/README.md#limiting-replay-sizes)
for applications that need separate input and decoded byte limits.
The original `parse` entry point remains unlimited.

```rust,no_run
use riichi_mahjong::import;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read("match.mjlog")?; // Tenhou XML/JSON, Majsoul Protobuf/JSON, Riichi City JSON, or MJAI
    let parsed = import::parse(&bytes)?;
    let audit = parsed.audit(None)?;
    println!(
        "platform={:?}, rounds={}, verification={:?}, unchecked decisions={}",
        parsed.source,
        audit.rounds.len(),
        audit.verification_status(),
        audit.legality_gaps().count(),
    );
    Ok(())
}
```

Use `audit_strict` to reject confirmed discrepancies while accepting missing evidence.
Use `audit_verified` to require [full replay verification](src/record/README.md#full-verification-requirements)
of match boundaries, event order, decisions, round settlements and final results.
Full verification requires visible opening hands and draws, including hands of players who never act.
For a partial replay, inspect `audit.timeline.unavailable` and `audit.legality_gaps()`.
On the development branch, `VerificationError::report()` also exposes
the complete audit when verification finds discrepancies or missing evidence.
See [handling errors](src/record/README.md#handling-errors) for migration details.
An engine record can supply both final points and placement scores through its exact `GameResult`.

## Module Overview

- [`core`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/core/): Tiles, suits, tile sets, modes, seats, hands, melds, kita, discards, walls, actions, and responses.
- [`rules`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/rules/): Full `GameConfig`, 18 rule presets, and rule-consistency validation.
- [`algorithm`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/algorithm/): Shanten, waits, ukeire, improvements, hand decomposition, yaku, dora, fu, and base-point evaluation.
- [`engine`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/engine/): Deterministic `Engine`, legality/window resolution, integer settlement & ranking, and wall-less `EventTracker`.
- [`record`](src/record/README.md) holds one `Record` timeline for all sources, seat filtering, playback and audits.
- [`trace`](src/trace/README.md) stores engine commands and results in `EngineLog`. Use `log.to_record()?` for playback and `log.verify_replay()?` for deterministic recovery. Both modules use the default `record` feature.
- [`import`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/import/) *(feature `import`)*: Native Tenhou, Mahjong Soul, Riichi City, and MJAI parsers that write typed observations directly into records.
- [`runner`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/runner/) *(feature `runner`)*: Tokio actor driver with fenced persistence traits (`LogStore` / `LogWriter`) and live seat update streams.
- [`bot`](src/bot/mod.rs) offers synchronous policies, configurable strategy, and seeded seat-rotating match evaluation.

## Minimum Supported Rust Version

The current MSRV is **Rust 1.88** (Edition 2021).

## Contributing

See the [contribution guide](CONTRIBUTING.md) for branch names, commit messages, and local checks.
The [changelog](CHANGELOG.md) lists release highlights and migration notes.

## License

Dual-licensed under either of:

- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)
- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)

at your option.

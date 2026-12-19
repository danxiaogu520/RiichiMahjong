# riichi-mahjong

[![Crates.io](https://img.shields.io/crates/v/riichi-mahjong.svg)](https://crates.io/crates/riichi-mahjong)
[![Docs.rs](https://docs.rs/riichi-mahjong/badge.svg)](https://docs.rs/riichi-mahjong)
[![CI](https://github.com/danxiaogu520/RiichiMahjong/actions/workflows/rust-tests.yml/badge.svg)](https://github.com/danxiaogu520/RiichiMahjong/actions/workflows/rust-tests.yml)
[![License](https://img.shields.io/crates/l/riichi-mahjong.svg)](#license)
[![MSRV](https://img.shields.io/badge/MSRV-1.88-blue.svg)](#minimum-supported-rust-version)

A comprehensive, batteries-included **4-player and 3-player (sanma) Riichi Mahjong** library in Rust — covering fast shanten & scoring algorithms, 18 validated rule presets, a deterministic game engine, event-sourced match archives with anti-cheat seat projection, native multi-platform replay parsers & auditing, a Tokio game runner, and a Mortal AI adapter.

## Highlights

- **Unified 4-player & 3-player (Sanma) support** across every layer (`core`, `rules`, `algorithm`, `engine`, `record`, `replay`), including 108-tile walls, kita (North dora) declarations, and robbing kita.
- **18 built-in rule presets** with full structural validation:
  - *4-player (15)*: Mahjong Soul, Tenhou, Riichi City, M-League, JPML Official, NPM, Saikouisen, Saikouisen Classic, Mu-League, Mu-Cup, RMU A / B / M, WRC, EMA.
  - *3-player (3)*: Mahjong Soul, Tenhou, Riichi City.
- **Fast hand-efficiency & scoring (`algorithm`)**: compile-time precomputed shanten lookup table (~248 KB, no runtime init cost), wait decomposition, ukeire & improvement masks, `DrawAnalysis` / `DiscardAnalysis`, full yaku/yakuman/dora/fu calculation, and MPSZ notation parsing (`"123m055p789s1122z"`).
- **Deterministic state machine (`engine`)**: pure synchronous `Engine` with caller-provided `Wall`s (including 2-char tile-sequence import/export via `Wall::from_tile_sequence`), exact integer settlement & rational final ranking, plus wall-less `EventTracker` for clients, AI agents, and replay auditing.
- **Event-sourced archives & privacy-safe projections (`record`)**: JSON/JSONL codecs with truncated-tail recovery, canonical SHA-256 semantic fingerprints, and single-seat `SeatObservation` / `SeatVisibleChange` projections.
- **Native multi-platform replay parsers & settlement auditing (`replay`)**: auto-detects and parses Tenhou (`.mjlog` XML / `tenhou.net/6` JSON / gzip), Mahjong Soul (native Protobuf / decoded JSON / gzip), Riichi City (native JSON / gzip), and MJAI JSONL, with legality and settlement verification.
- **Async Tokio runner & Mortal AI adapter (`runner`, `mortal`)**: durable actor-based match runner with fenced storage traits, seat update streams, and direct MJAI JSONL bridging to official Mortal processes or custom async backends.
- **WASM-friendly core**: with `default-features = false` (or default features), the library uses pure Rust with zero async runtime or OS process dependencies.

## Installation

Add `riichi-mahjong` to your `Cargo.toml`:

```toml
[dependencies]
riichi-mahjong = "0.1"
```

Or pick only the features you need:

```toml
# Minimal core only (`core`, `rules`, `algorithm`, `engine` — depends only on `serde`)
riichi-mahjong = { version = "0.1", default-features = false }

# Enable everything (replay parsers, Tokio runner, Mortal AI adapter)
riichi-mahjong = { version = "0.1", features = ["full"] }
```

### Feature Flags

| Feature | Default | Modules & Capabilities | Extra Dependencies |
|---|---|---|---|
| *(core)* | Always | `core`, `rules`, `algorithm`, `engine` | `serde` |
| `record` | Yes | `record` (JSON/JSONL archives, SHA-256 fingerprints, seat projection) | `serde_json`, `sha2` |
| `mjai` | Yes | `mjai` (MJAI JSONL events, gzip decoding, `EventTracker::apply_mjai_event`) | `serde_json`, `flate2` |
| `replay` | No | `replay` (Tenhou / Mahjong Soul / Riichi City / MJAI parsers & auditing) | `record`, `mjai`, `prost`, `quick-xml` |
| `runner` | No | `runner` (Tokio actor driver, `RecordStore` / `RecordWriter`, seat streams) | `record`, `tokio` (`rt`, `sync`) |
| `mortal` | No | `mortal` (Mortal AI subprocess client, `MortalBackend`, `MortalSeat`, review helper) | `runner`, `mjai`, `tokio` (`process`, `io-util`, `time`) |
| `full` | No | All optional features (`record`, `mjai`, `replay`, `runner`, `mortal`) | All |

## Quick Start

### Shanten, Ukeire & Discard Analysis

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
use riichi_mahjong::engine::{Choice, ChoiceOptions, Engine, GameMessage, NextStep};
use riichi_mahjong::rules::{GameConfig, GameLength};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Tonpuu);
    let mut engine = Engine::new(config)?;

    // Supply a shuffled wall (136 tiles for 4-player, 108 tiles for 3-player).
    let NextStep::AwaitWall { window_id } = engine.next() else { unreachable!() };
    let wall = Wall::new(GameMode::FourPlayer.tile_set().tiles().collect::<Vec<Tile>>())?;
    engine.submit(GameMessage::Wall { window_id, wall });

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

### Multi-Platform Replay Parsing & Auditing (`replay` feature)

```rust,no_run
use riichi_mahjong::replay;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read("match.mjlog")?; // Tenhou XML/JSON, Majsoul Protobuf/JSON, Riichi City JSON, or MJAI
    let parsed = replay::parse_auto(&bytes)?;
    let audit = parsed.audit(None)?;
    println!(
        "platform={:?}, rounds={}, warnings={}",
        parsed.platform,
        parsed.rounds.len(),
        audit.warnings().count(),
    );
    Ok(())
}
```

## Module Overview

- [`core`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/core/): Tiles, suits, tile sets, modes, seats, hands, melds, kita, discards, walls, actions, and responses.
- [`rules`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/rules/): Full `GameConfig`, 18 rule presets, and rule-consistency validation.
- [`algorithm`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/algorithm/): Shanten, waits, ukeire, improvements, hand decomposition, yaku, dora, fu, and base-point evaluation.
- [`engine`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/engine/): Deterministic `Engine`, legality/window resolution, integer settlement & ranking, and wall-less `EventTracker`.
- [`record`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/record/) *(feature `record`)*: `GameRecord`, `ArchivedRecord`, JSON/JSONL codecs with tail recovery, SHA-256 semantic fingerprints, and seat projections.
- [`mjai`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/mjai/) *(feature `mjai`)*: MJAI JSONL events, Mortal metadata extensions, tile name conversion, and seat masking.
- [`replay`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/replay/) *(feature `replay`)*: Native Tenhou, Mahjong Soul, Riichi City, and MJAI parsers, unified `Replay` model, and legality/settlement auditing.
- [`runner`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/runner/) *(feature `runner`)*: Tokio actor driver with fenced persistence traits (`RecordStore` / `RecordWriter`) and live seat update streams.
- [`mortal`](https://docs.rs/riichi-mahjong/latest/riichi_mahjong/mortal/) *(feature `mortal`)*: Mortal subprocess client, `MortalBackend` trait, `MortalSeat` live adapter, and replay review helpers.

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

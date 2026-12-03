//! Comprehensive 4-player and 3-player (sanma) Riichi Mahjong library in Rust.
//!
//! `riichi-mahjong` provides a layered architecture covering hand-efficiency analysis,
//! winning-hand scoring, 18 validated rule presets, a deterministic synchronous game engine,
//! event-sourced match records with single-seat information hiding, multi-platform replay
//! parsing and auditing, an asynchronous Tokio game runner, and a Mortal AI adapter.
//!
//! # Architecture & Feature Flags
//!
//! The four core modules ([`core`], [`rules`], [`algorithm`], [`engine`]) are always available
//! and depend only on `serde` (pure synchronous Rust, compatible with `wasm32`).
//!
//! | Feature | Default | Enables | Extra dependencies |
//! |---|---|---|---|
//! | `record` | Yes | `record` — JSON/JSONL match archives, SHA-256 semantic fingerprints, and seat projections | `serde_json`, `sha2` |
//! | `mjai` | Yes | `mjai` — MJAI JSONL types/codecs and `engine::EventTracker::apply_mjai_event` | `serde_json`, `flate2` |
//! | `replay` | No | `replay` — Tenhou XML/JSON, Mahjong Soul Protobuf/JSON, Riichi City JSON, MJAI parsers & auditing | `record`, `mjai`, `prost`, `quick-xml` |
//! | `runner` | No | `runner` — Tokio actor driver with durable record store hooks and seat streams | `record`, `tokio` (`rt`, `sync`) |
//! | `mortal` | No | `mortal` — Mortal / external MJAI stdio bot adapter | `runner`, `mjai`, `tokio` (`process`, `io-util`, `time`) |
//! | `full` | No | Enables all optional features above | All |
//!
//! # Quick Start
//!
//! ## 1. Shanten, Ukeire & Discard Analysis
//!
//! ```rust
//! use riichi_mahjong::algorithm::{shanten, DiscardAnalysis, TileCounts};
//! use riichi_mahjong::core::{TileSet, TileType};
//!
//! let counts: TileCounts = "123m456p789s11223z".parse()?;
//! assert_eq!(shanten(&counts, TileSet::FourPlayer), 0);
//!
//! let analysis = DiscardAnalysis::new(&counts, TileSet::FourPlayer).unwrap();
//! let after_west = analysis.after_discard(TileType::WEST).unwrap();
//! assert_eq!(after_west.shanten(), 0);
//! assert_eq!(after_west.theoretical_ukeire_count(), 4);
//! # Ok::<(), riichi_mahjong::core::CoreError>(())
//! ```
//!
//! ## 2. Hand Scoring (`agari_info`)
//!
//! ```rust
//! use riichi_mahjong::algorithm::{
//!     agari_info, AgariContext, AgariMethod, AgariRiichi,
//! };
//! use riichi_mahjong::core::{GameMode, Hand, Melds, TileType};
//! use riichi_mahjong::rules::{GameConfig, GameLength};
//!
//! let config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
//! let hand: Hand = "234m406p345s678s6m".parse()?;
//! let win_tile = TileType::MAN_6.with_copy(1).unwrap();
//! let dora_ind = TileType::MAN_1.with_copy(0).unwrap();
//!
//! let ctx = AgariContext {
//!     mode: GameMode::FourPlayer,
//!     round_wind: TileType::EAST,
//!     seat_wind: TileType::SOUTH,
//!     method: AgariMethod::Tsumo,
//!     riichi: AgariRiichi::Normal { ippatsu: false },
//!     kita: Vec::new(),
//!     dora_indicators: vec![dora_ind],
//!     ura_indicators: Vec::new(),
//! };
//!
//! let info = agari_info(&hand, &Melds::default(), win_tile, &ctx, &config.agari)?;
//! // Riichi (1) + Menzen Tsumo (1) + Tanyao (1) + Aka Dora (1) + Omote Dora (1) = 5 han (Mangan)
//! assert_eq!(info.han.total_han(), Some(5));
//! assert_eq!(info.base_points(), 2000);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! ## 3. Deterministic Game Engine
//!
//! ```rust
//! use riichi_mahjong::core::{Action, GameMode, Seat, Tile, Wall};
//! use riichi_mahjong::engine::{Choice, ChoiceOptions, Engine, GameMessage, NextStep};
//! use riichi_mahjong::rules::{GameConfig, GameLength};
//!
//! let config = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Tonpuu);
//! let mut engine = Engine::new(config)?;
//!
//! // Supply a caller-shuffled 136-tile wall (or 108 tiles for 3-player mode).
//! let NextStep::AwaitWall { window_id } = engine.next() else { unreachable!() };
//! let wall = Wall::new(GameMode::FourPlayer.tile_set().tiles().collect::<Vec<Tile>>())?;
//! let _step = engine.submit(GameMessage::Wall { window_id, wall });
//!
//! // Inspect East's legal actions and submit the first legal discard.
//! if let NextStep::Choose { window_id, pending } = engine.next() {
//!     assert!(pending[Seat::EAST]);
//!     let ChoiceOptions::Actions(actions) = engine.options(window_id, Seat::EAST).unwrap() else {
//!         unreachable!();
//!     };
//!     let discard = actions
//!         .iter()
//!         .find(|a| matches!(a, Action::Discard(_)))
//!         .unwrap()
//!         .clone();
//!     let step = engine.submit(GameMessage::Choose {
//!         window_id,
//!         seat: Seat::EAST,
//!         choice: Choice::Action(discard),
//!     });
//!     assert!(matches!(step.status, riichi_mahjong::engine::SubmitStatus::Accepted));
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![cfg_attr(docsrs, feature(doc_cfg))]

pub mod algorithm;
pub mod core;
pub mod engine;
#[cfg(feature = "mjai")]
#[cfg_attr(docsrs, doc(cfg(feature = "mjai")))]
pub mod mjai;
#[cfg(feature = "mortal")]
#[cfg_attr(docsrs, doc(cfg(feature = "mortal")))]
pub mod mortal;
#[cfg(feature = "record")]
#[cfg_attr(docsrs, doc(cfg(feature = "record")))]
pub mod record;
#[cfg(feature = "replay")]
#[cfg_attr(docsrs, doc(cfg(feature = "replay")))]
pub mod replay;
pub mod rules;
#[cfg(feature = "runner")]
#[cfg_attr(docsrs, doc(cfg(feature = "runner")))]
pub mod runner;

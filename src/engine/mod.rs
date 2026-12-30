//! Deterministic synchronous game engine and wall-less event tracker for 4-player and 3-player
//! Riichi Mahjong.
//!
//! [`Engine`] advances a full match from an initial [`crate::rules::GameConfig`] and caller-supplied
//! [`crate::core::Wall`]s, emitting ordered [`GameChange`] diffs and pausing only at decision windows
//! ([`NextStep::AwaitWall`], [`NextStep::Choose`], or [`NextStep::Finished`]).
//!
//! [`EventTracker`] reconstructs table state, shanten, waits, furiten, and legal choices purely from
//! event streams without needing a wall (ideal for network clients, AI agents, and replay auditing).

mod change;
mod flow;
mod legality;
mod query;
mod settlement;
mod state;
mod tracker;
mod view;
pub use view::{LegalOptions, PlayerView, PublicPlayer, VisibleRound, VisibleTurn};
mod window;

pub use change::{DiscardRef, GameChange};
pub use flow::Engine;
pub(crate) use legality::retained_waits;
pub use legality::{
    action_window, agari_context, deduplicate_actions, deduplicate_responses, forbidden_after_call,
    is_tenpai, response_window,
};
pub(crate) use query::VisibleTiles;
pub use query::{next_step, options, remaining_invisible, try_next_step, visible_tiles};
pub(crate) use state::{read_kyoku, read_round_wind};
pub use state::{
    AbortReason, ActionPhase, ActionTurn, ActionWindow, AgariDetails, AgariSource, Choice,
    ChoiceOptions, DiscardOrigin, EndReason, EndResult, ExactPoints, FuritenState, GameMessage,
    GameResult, GameStage, GameState, KanProposal, NextStep, PaoLiability, PaoReason, Phase,
    PlayerState, PointAccount, PointTransfer, RejectReason, ResponseFacts, ResponsePhase,
    ResponseSlot, ResponseSource, ResponseWindow, RiichiKind, RiichiState, RiichiSticks,
    RoundContinuation, RoundPlay, RoundState, RoundView, SeatRanking, SnapshotError, StepResult,
    SubmitStatus, TransferReason, WindowId, WinnerDetails,
};
#[cfg(feature = "record")]
pub(crate) use tracker::TrackedAgariError;
pub use tracker::{
    EventTracker, TrackedKan, TrackedPlayer, TrackedResponse, TrackedRound, TrackedTurn,
    TrackerError,
};
pub use window::{can_close_early, lock_response, resolve_window, WindowResolution};

#[cfg(test)]
mod test_support {
    use super::*;
    use crate::core::{
        Discard, GameMode, Hand, KitaTiles, Meld, Seat, SeatMap, Tile, TileType, Wall,
    };
    use crate::rules::{GameConfig, GameLength};

    pub(super) fn tile(kind: TileType, copy: u8) -> Tile {
        kind.with_copy(copy).expect("valid physical tile")
    }

    pub(super) fn tiles(notation: &str) -> Vec<Tile> {
        let mut copies = [0u8; 34];
        let mut digits = Vec::new();
        let mut result = Vec::new();
        for ch in notation.chars() {
            if let Some(digit) = ch.to_digit(10) {
                assert!((1..=9).contains(&digit));
                digits.push(digit as u8);
                continue;
            }
            let (base, limit) = match ch {
                'm' => (0, 9),
                'p' => (9, 9),
                's' => (18, 9),
                'z' => (27, 7),
                _ => panic!("bad suit in {notation}"),
            };
            for digit in digits.drain(..) {
                assert!(digit <= limit);
                let kind = TileType::from_index(base + digit - 1).unwrap();
                let copy = &mut copies[kind.index()];
                result.push(tile(kind, *copy));
                *copy += 1;
            }
        }
        assert!(digits.is_empty());
        result
    }

    pub(super) fn player(notation: &str, melds: Vec<Meld>, discards: Vec<Discard>) -> PlayerState {
        PlayerState {
            hand: Hand::new(tiles(notation)).unwrap(),
            melds: serde_json::from_value(serde_json::json!(melds)).unwrap(),
            discards: serde_json::from_value(serde_json::json!(discards)).unwrap(),
            kita: KitaTiles::default(),
            riichi: RiichiState::None,
            furiten: FuritenState::default(),
            suukantsu_pao: None,
        }
    }

    pub(super) fn ankan(kind: TileType) -> Meld {
        Meld::Ankan {
            tiles: std::array::from_fn(|i| tile(kind, i as u8)),
        }
    }

    pub(super) fn wall(front: usize, back: usize) -> Wall {
        serde_json::from_value(serde_json::json!({
            "tiles": (0u8..136).collect::<Vec<_>>(),
            "front": front,
            "back": back,
        }))
        .unwrap()
    }

    pub(super) fn sanma_wall(front: usize, back: usize) -> Wall {
        let ids: Vec<u8> = GameMode::ThreePlayer
            .tile_set()
            .tiles()
            .map(|t| t.id())
            .collect();
        serde_json::from_value(serde_json::json!({
            "tiles": ids,
            "front": front,
            "back": back,
        }))
        .unwrap()
    }

    pub(super) fn playing() -> GameState {
        let mut state = GameState::new(GameConfig::majsoul(
            GameMode::FourPlayer,
            GameLength::Hanchan,
        ))
        .unwrap();
        let GameStage::InRound(round) = &mut state.stage else {
            unreachable!()
        };
        round.play = RoundPlay::Playing {
            wall: wall(52, 135),
            players: SeatMap::from_fn(GameMode::FourPlayer, |_| player("", Vec::new(), Vec::new())),
            revealed_indicator_count: 1,
            phase: Phase::Start,
        };
        state
    }

    pub(super) fn playing_sanma() -> GameState {
        let mut state = GameState::new(GameConfig::majsoul(
            GameMode::ThreePlayer,
            GameLength::Hanchan,
        ))
        .unwrap();
        let GameStage::InRound(round) = &mut state.stage else {
            unreachable!()
        };
        round.play = RoundPlay::Playing {
            wall: sanma_wall(39, 107),
            players: SeatMap::from_fn(GameMode::ThreePlayer, |_| {
                player("", Vec::new(), Vec::new())
            }),
            revealed_indicator_count: 1,
            phase: Phase::Start,
        };
        state
    }

    pub(super) fn set_player(state: &mut GameState, seat: Seat, player: PlayerState) {
        let GameStage::InRound(round) = &mut state.stage else {
            unreachable!()
        };
        let RoundPlay::Playing { players, .. } = &mut round.play else {
            unreachable!()
        };
        players[seat] = player;
    }

    pub(super) fn set_phase(state: &mut GameState, next: Phase) {
        let GameStage::InRound(round) = &mut state.stage else {
            unreachable!()
        };
        let RoundPlay::Playing { phase, .. } = &mut round.play else {
            unreachable!()
        };
        *phase = next;
    }

    pub(super) fn set_wall(state: &mut GameState, front: usize, back: usize) {
        let mode = state.config.mode;
        let GameStage::InRound(round) = &mut state.stage else {
            unreachable!()
        };
        let RoundPlay::Playing { wall: current, .. } = &mut round.play else {
            unreachable!()
        };
        *current = match mode {
            GameMode::FourPlayer => wall(front, back),
            GameMode::ThreePlayer => sanma_wall(front, back),
        };
    }
}

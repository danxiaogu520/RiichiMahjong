//! Event-sourced match records, JSON/JSONL codecs, validation, recovery, semantic fingerprinting,
//! and single-seat information-hiding projections.

mod codec;
mod fingerprint;
mod index;
mod projection;
mod types;
mod validate;

pub use codec::{
    decode_archived_json, decode_json, decode_jsonl, decode_jsonl_recovering_tail, decode_line,
    encode_archived_json, encode_json, encode_jsonl, encode_line, RecoveredJsonl,
};
pub use fingerprint::RecordFingerprint;
pub use index::{ChangeLocation, RoundIndex, RoundIndexEntry};
pub use projection::{
    project_changes, project_state, PublicPlayer, SeatCursor, SeatDecision, SeatHistoryUpdate,
    SeatKan, SeatObservation, SeatPhase, SeatRound, SeatRoundEnd, SeatStage, SeatVisibleChange,
};
pub use types::{
    ArchivedRecord, GameEvent, GameRecord, MessageId, RecordError, RecordLine, RecordMetadata,
};
pub use validate::ReplayOutcome;

#[cfg(test)]
mod test_support {
    use super::*;
    use crate::core::{Action, GameMode, Response, Seat, Tile, TileType, Wall};
    use crate::engine::{Choice, ChoiceOptions, Engine, GameMessage, NextStep, StepResult, WindowId};
    use crate::rules::{GameConfig, GameLength, RonClaims, Tobi};

    pub(super) fn rules() -> GameConfig {
        let mut config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
        config.starting_points = 1000;
        config.end.tobi = Tobi::BelowZero;
        config.play.ron = RonClaims::Multiple;
        config.play.abortive_draw.triple_ron = false;
        config
    }

    pub(super) fn sanma_rules() -> GameConfig {
        let mut config = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
        config.starting_points = 1000;
        config.end.tobi = Tobi::BelowZero;
        config.play.ron = RonClaims::Multiple;
        config
    }

    pub(super) fn id(engine: &Engine) -> WindowId {
        match engine.next() {
            NextStep::AwaitWall { window_id } | NextStep::Choose { window_id, .. } => window_id,
            NextStep::Finished => panic!("finished game"),
        }
    }

    pub(super) fn send(record: &mut GameRecord, engine: &mut Engine, message: GameMessage) -> StepResult {
        let message_id = MessageId::new((record.events.len() / 2) as u64 + 1);
        record.events.push(GameEvent::MessageReceived { message_id, message: message.clone() });
        let result = engine.submit(message);
        record.events.push(GameEvent::MessageProcessed {
            message_id,
            status: result.status.clone(),
            changes: result.changes.clone(),
            next: result.next.clone(),
        });
        result
    }

    pub(super) fn answer(
        record: &mut GameRecord, engine: &mut Engine, seat: Seat, response: Response,
    ) -> StepResult {
        let window_id = id(engine);
        send(record, engine, GameMessage::Choose {
            window_id, seat, choice: Choice::Response(response),
        })
    }

    fn hand_ids(notation: &str, used: &mut [bool; 136]) -> Vec<u8> {
        let mut digits = Vec::new();
        let mut ids = Vec::new();
        for ch in notation.chars() {
            if let Some(n) = ch.to_digit(10) {
                digits.push(n as usize);
            } else {
                let base = match ch {
                    'm' => 0, 'p' => 9, 's' => 18, 'z' => 27, _ => unreachable!(),
                };
                for n in digits.drain(..) {
                    let start = (base + n - 1) * 4;
                    let id = (start..start + 4).find(|&i| !used[i]).expect("unused physical copy");
                    used[id] = true;
                    ids.push(id as u8);
                }
            }
        }
        assert!(digits.is_empty());
        ids
    }

    pub(super) fn wall() -> Wall {
        arranged_wall(
            &[(Seat::SOUTH, "555666777s55p11z"), (Seat::WEST, "123456789m46p22z")],
            TileType::PIN_5.with_copy(3).unwrap(),
        )
    }

    pub(super) fn arranged_wall(hands: &[(Seat, &str)], dealer_draw: Tile) -> Wall {
        let mut positions = [None; 136];
        let mut used = [false; 136];
        let drawn = dealer_draw.id();
        positions[52] = Some(drawn);
        used[usize::from(drawn)] = true;
        for &(seat, notation) in hands {
            let slots = (0..3).flat_map(|batch| {
                let first = 16 * batch + 4 * seat.index();
                first..first + 4
            }).chain(std::iter::once(48 + seat.index()));
            for (slot, tile) in slots.zip(hand_ids(notation, &mut used)) {
                positions[slot] = Some(tile);
            }
        }
        let mut remaining = (0u8..136).filter(|&n| !used[usize::from(n)]);
        let ids: Vec<_> = positions.into_iter().map(|p| p.unwrap_or_else(|| remaining.next().unwrap())).collect();
        serde_json::from_value(serde_json::json!({"tiles": ids, "front": 0, "back": 135})).unwrap()
    }

    pub(super) fn arranged_sanma_wall(hands: &[(Seat, &str)], dealer_draw: Tile) -> Wall {
        let mut positions = [None; 108];
        let mut used = [false; 136];
        let drawn = dealer_draw.id();
        positions[39] = Some(drawn);
        used[usize::from(drawn)] = true;
        for &(seat, notation) in hands {
            let slots = (0..3).flat_map(|batch| {
                let first = 12 * batch + 4 * seat.index();
                first..first + 4
            }).chain(std::iter::once(36 + seat.index()));
            for (slot, tile) in slots.zip(hand_ids(notation, &mut used)) {
                positions[slot] = Some(tile);
            }
        }
        let mut remaining = GameMode::ThreePlayer
            .tile_set()
            .tiles()
            .map(|t| t.id())
            .filter(|&n| !used[usize::from(n)]);
        let ids: Vec<_> = positions.into_iter().map(|p| p.unwrap_or_else(|| remaining.next().unwrap())).collect();
        serde_json::from_value(serde_json::json!({"tiles": ids, "front": 0, "back": 107})).unwrap()
    }

    pub(super) fn opened(config: GameConfig) -> (GameRecord, Engine) {
        let mut record = GameRecord::new(config.clone());
        let mut engine = Engine::new(config).unwrap();
        let window_id = id(&engine);
        send(&mut record, &mut engine, GameMessage::Wall { window_id, wall: wall() });
        let window_id = id(&engine);
        send(&mut record, &mut engine, GameMessage::Choose {
            window_id, seat: Seat::EAST,
            choice: Choice::Action(Action::Discard(TileType::PIN_5.with_copy(3).unwrap())),
        });
        (record, engine)
    }

    pub(super) fn pon(engine: &Engine) -> Response {
        let Some(ChoiceOptions::Responses(choices)) = engine.options(id(engine), Seat::SOUTH)
        else { panic!("south response window") };
        choices.iter().find(|r| matches!(r, Response::Pon { .. })).unwrap().to_owned()
    }

    pub(super) fn resolve_first(
        record: &mut GameRecord, engine: &mut Engine, west_first: bool, call_pon: bool, noise: bool,
    ) {
        let original = id(engine);
        let south = if call_pon { pon(engine) } else { Response::Pass };
        let order = if west_first { [Seat::WEST, Seat::SOUTH] } else { [Seat::SOUTH, Seat::WEST] };
        for seat in order {
            let response = if seat == Seat::WEST { Response::Ron } else { south.to_owned() };
            answer(record, engine, seat, response.to_owned());
            if noise {
                let step = send(record, engine, GameMessage::Choose {
                    window_id: original, seat, choice: Choice::Response(response),
                });
                assert!(matches!(step.status, crate::engine::SubmitStatus::Rejected(_)));
            }
        }
        if matches!(engine.next(), NextStep::Choose { window_id, .. } if window_id == original) {
            answer(record, engine, Seat::NORTH, Response::Pass);
        }
    }

    pub(super) fn complete(west_first: bool, call_pon: bool, noise: bool) -> GameRecord {
        let (mut record, mut engine) = opened(rules());
        resolve_first(&mut record, &mut engine, west_first, call_pon, noise);
        assert_eq!(engine.next(), NextStep::Finished);
        record
    }

    pub(super) fn first_draw(record: &GameRecord) -> Tile {
        record.events.iter().find_map(|event| {
            let GameEvent::MessageProcessed { changes, .. } = event else { return None };
            changes.iter().find_map(|c| match c {
                crate::engine::GameChange::TileDrawn { tile, .. } => Some(*tile),
                _ => None,
            })
        }).unwrap()
    }
}

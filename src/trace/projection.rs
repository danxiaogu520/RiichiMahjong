use serde::{Deserialize, Serialize};

use crate::core::{Action, Discard, GameMode, Hand, Meld, Response, Seat, SeatMap, Tile, TileType};
use crate::engine::{
    ActionTurn, DiscardRef, EndReason, EndResult, FuritenState, GameChange, GameResult, GameStage,
    GameState, KanProposal, Phase, ResponseSlot, ResponseSource, RiichiKind, RiichiSticks,
    RoundPlay, WindowId,
};
use crate::rules::GameConfig;

use super::{EngineLog, LogEntry, LogError};

#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct SeatCursor(u64);

impl SeatCursor {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn raw(self) -> u64 {
        self.0
    }
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

pub use crate::engine::PublicPlayer;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SeatDecision {
    Actions {
        window_id: WindowId,
        options: Vec<Action>,
    },
    Responses {
        window_id: WindowId,
        options: Vec<Response>,
    },
    Locked {
        window_id: WindowId,
        response: Response,
    },
}

impl SeatDecision {
    pub fn deduplicated(&self, drawn: Option<Tile>, aka: crate::rules::AkaDora) -> Self {
        match self {
            Self::Actions { window_id, options } => Self::Actions {
                window_id: *window_id,
                options: crate::engine::deduplicate_actions(options, drawn, aka),
            },
            Self::Responses { window_id, options } => Self::Responses {
                window_id: *window_id,
                options: crate::engine::deduplicate_responses(options, aka),
            },
            Self::Locked {
                window_id,
                response,
            } => Self::Locked {
                window_id: *window_id,
                response: response.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SeatKan {
    Ankan {
        tiles: [Tile; 4],
    },
    Kakan {
        tile: Tile,
        meld_index: usize,
        pon_tiles: [Tile; 2],
        pon_called: Tile,
    },
}

impl From<KanProposal> for SeatKan {
    fn from(value: KanProposal) -> Self {
        match value {
            KanProposal::Ankan { tiles, .. } => Self::Ankan { tiles },
            KanProposal::Kakan {
                tile,
                meld_index,
                pon_tiles,
                pon_called,
            } => Self::Kakan {
                tile,
                meld_index,
                pon_tiles,
                pon_called,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SeatPhase {
    Start,
    Draw {
        seat: Seat,
        rinshan: bool,
    },
    Action {
        seat: Seat,
    },
    DiscardResponse {
        discard: DiscardRef,
        #[serde(deserialize_with = "Option::<RiichiKind>::deserialize")]
        pending_riichi: Option<RiichiKind>,
    },
    KanResponse {
        seat: Seat,
        proposal: SeatKan,
    },
    KitaResponse {
        seat: Seat,
        tile: Tile,
    },
    End,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatRound {
    #[serde(deserialize_with = "crate::engine::read_round_wind")]
    pub round_wind: TileType,
    #[serde(deserialize_with = "crate::engine::read_kyoku")]
    pub kyoku: u8,
    pub honba: u16,
    pub players: SeatMap<PublicPlayer>,
    pub hand: Hand,
    #[serde(deserialize_with = "Option::<Tile>::deserialize")]
    pub drawn_tile: Option<Tile>,
    pub furiten: FuritenState,
    pub dora_indicators: Vec<Tile>,
    pub live_remaining: usize,
    pub rinshan_remaining: usize,
    pub phase: SeatPhase,
    #[serde(deserialize_with = "Option::<SeatDecision>::deserialize")]
    pub decision: Option<SeatDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SeatStage {
    AwaitWall {
        #[serde(deserialize_with = "crate::engine::read_round_wind")]
        round_wind: TileType,
        #[serde(deserialize_with = "crate::engine::read_kyoku")]
        kyoku: u8,
        honba: u16,
    },
    Playing(Box<SeatRound>),
    Finished(GameResult),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatRoundEnd {
    pub reason: EndReason,
    pub result: EndResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatObservation {
    pub observer: Seat,
    pub config: GameConfig,
    pub points: SeatMap<i32>,
    pub riichi_sticks: RiichiSticks,
    pub stage: SeatStage,
    #[serde(deserialize_with = "Option::<SeatRoundEnd>::deserialize")]
    pub last_settlement: Option<SeatRoundEnd>,
}

fn visible_phase(phase: &Phase, observer: Seat) -> (SeatPhase, Option<SeatDecision>) {
    match phase {
        Phase::Start => (SeatPhase::Start, None),
        Phase::Draw { seat, rinshan, .. } => (
            SeatPhase::Draw {
                seat: *seat,
                rinshan: *rinshan,
            },
            None,
        ),
        Phase::End { .. } => (SeatPhase::End, None),
        Phase::Action(action) => {
            let w = &action.window;
            let decision = (observer == w.seat).then(|| SeatDecision::Actions {
                window_id: w.window_id,
                options: w.options.clone(),
            });
            (SeatPhase::Action { seat: w.seat }, decision)
        }
        Phase::Response(response) => {
            let w = &response.window;
            let decision = match &w.slots[observer] {
                ResponseSlot::Ineligible => None,
                ResponseSlot::Pending { options } => Some(SeatDecision::Responses {
                    window_id: w.window_id,
                    options: options.clone(),
                }),
                ResponseSlot::Locked(answer) => Some(SeatDecision::Locked {
                    window_id: w.window_id,
                    response: answer.to_owned(),
                }),
            };
            let phase = match response.source {
                ResponseSource::Discard {
                    seat,
                    discard_index,
                    pending_riichi,
                    ..
                } => SeatPhase::DiscardResponse {
                    discard: DiscardRef {
                        seat,
                        discard_index,
                    },
                    pending_riichi,
                },
                ResponseSource::Kan { seat, proposal, .. } => SeatPhase::KanResponse {
                    seat,
                    proposal: proposal.into(),
                },
                ResponseSource::Kita { seat, tile, .. } => SeatPhase::KitaResponse { seat, tile },
            };
            (phase, decision)
        }
    }
}

fn held_draw(phase: &Phase) -> Option<(Seat, Tile)> {
    match phase {
        Phase::Action(action) => match action.turn {
            ActionTurn::AfterDraw { drawn_tile, .. } => Some((action.window.seat, drawn_tile)),
            ActionTurn::AfterCall { .. } => None,
        },
        Phase::Response(response) => match response.source {
            ResponseSource::Kan {
                seat, drawn_tile, ..
            }
            | ResponseSource::Kita {
                seat, drawn_tile, ..
            } => Some((seat, drawn_tile)),
            _ => None,
        },
        Phase::End {
            reason: EndReason::Tsumo { winner },
            result,
        } => result.agari.as_ref().map(|a| (*winner, a.winning_tile)),
        _ => None,
    }
}

/// Projects an engine state to a single seat's observation without leaking hidden information.
/// Cross-round previous settlement summaries are populated from the record or runner cache.
/// Returns an error for an inactive observer or invalid snapshot fields.
pub fn project_state(state: &GameState, observer: Seat) -> Result<SeatObservation, LogError> {
    if !state.config.mode.contains_seat(observer) {
        return Err(LogError::InvalidSeat(observer));
    }
    state
        .validate_snapshot_fields()
        .map_err(|e| LogError::invalid(None, e.to_string()))?;
    let mut last_settlement = None;
    let stage = match &state.stage {
        GameStage::Finished(game) => SeatStage::Finished(game.clone()),
        GameStage::InRound(round) => match &round.play {
            RoundPlay::AwaitWall => SeatStage::AwaitWall {
                round_wind: round.round_wind,
                kyoku: round.kyoku,
                honba: round.honba,
            },
            RoundPlay::Playing {
                wall,
                players,
                revealed_indicator_count,
                phase,
            } => {
                let draw = held_draw(phase);
                let own = &players[observer];
                let mut hand = own.hand.clone();
                let drawn_tile = if let Some((seat, tile)) =
                    draw.filter(|(seat, _)| *seat == observer)
                {
                    let opening = state
                        .round_view()
                        .is_some_and(|view| view.deals_initial_fourteen(seat, false))
                        && match phase {
                            Phase::Action(action) => {
                                matches!(action.turn, ActionTurn::AfterDraw { rinshan: false, .. })
                            }
                            Phase::Response(response) => matches!(
                                response.source,
                                ResponseSource::Kan { rinshan: false, .. }
                                    | ResponseSource::Kita { rinshan: false, .. }
                            ),
                            _ => false,
                        };
                    if opening {
                        hand.insert(tile)
                            .map_err(|e| LogError::invalid(None, e.to_string()))?;
                        None
                    } else {
                        Some(tile)
                    }
                } else {
                    None
                };
                let (public_phase, decision) = visible_phase(phase, observer);
                if let Phase::End { reason, result } = phase {
                    last_settlement = Some(SeatRoundEnd {
                        reason: reason.clone(),
                        result: result.clone(),
                    });
                }
                SeatStage::Playing(Box::new(SeatRound {
                    round_wind: round.round_wind,
                    kyoku: round.kyoku,
                    honba: round.honba,
                    players: SeatMap::from_fn(state.config.mode, |seat| {
                        let p = &players[seat];
                        PublicPlayer {
                            concealed_count: p.hand.len()
                                + usize::from(draw.is_some_and(|(s, _)| s == seat)),
                            melds: p.melds.clone(),
                            discards: p.discards.clone(),
                            kita: p.kita.clone(),
                            riichi: p.riichi,
                        }
                    }),
                    hand,
                    drawn_tile,
                    furiten: own.furiten,
                    dora_indicators: (0..usize::from(*revealed_indicator_count))
                        .filter_map(|i| wall.dora_indicator(i))
                        .collect(),
                    live_remaining: wall.live_remaining(),
                    rinshan_remaining: wall.rinshan_remaining(),
                    phase: public_phase,
                    decision,
                }))
            }
        },
    };
    Ok(SeatObservation {
        observer,
        config: state.config.clone(),
        points: state.points,
        riichi_sticks: state.riichi_sticks,
        stage,
        last_settlement,
    })
}

/// Dedicated player-facing change enum so every new [`GameChange`] variant forces a projection privacy review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SeatVisibleChange {
    RoundStarted {
        #[serde(deserialize_with = "crate::engine::read_round_wind")]
        round_wind: TileType,
        #[serde(deserialize_with = "crate::engine::read_kyoku")]
        kyoku: u8,
        honba: u16,
        points: SeatMap<i32>,
        riichi_sticks: RiichiSticks,
        hand: Hand,
        concealed_counts: SeatMap<usize>,
        initial_dora_indicator: Tile,
    },
    DoraIndicatorRevealed {
        dora_indicator: Tile,
    },
    TileDrawn {
        seat: Seat,
        #[serde(deserialize_with = "Option::<Tile>::deserialize")]
        tile: Option<Tile>,
        rinshan: bool,
    },
    TileDiscarded {
        seat: Seat,
        discard_index: usize,
        discard: Discard,
    },
    ResponseLocked {
        window_id: WindowId,
        seat: Seat,
        response: Response,
    },
    RiichiDeclared {
        seat: Seat,
        declaration: usize,
    },
    RiichiEstablished {
        seat: Seat,
        kind: RiichiKind,
        declaration: usize,
    },
    IppatsuEnded {
        seat: Seat,
    },
    FuritenChanged {
        seat: Seat,
        furiten: FuritenState,
    },
    ChiPonEstablished {
        seat: Seat,
        meld_index: usize,
        meld: Meld,
        called_discard: DiscardRef,
    },
    KanDeclared {
        seat: Seat,
        proposal: SeatKan,
    },
    KanEstablished {
        seat: Seat,
        meld_index: usize,
        meld: Meld,
        #[serde(deserialize_with = "Option::<DiscardRef>::deserialize")]
        called_discard: Option<DiscardRef>,
    },
    KitaDeclared {
        seat: Seat,
        tile: Tile,
    },
    KitaEstablished {
        seat: Seat,
        tile: Tile,
    },
    RoundEnded {
        reason: EndReason,
        result: EndResult,
    },
    RoundReady {
        #[serde(deserialize_with = "crate::engine::read_round_wind")]
        round_wind: TileType,
        #[serde(deserialize_with = "crate::engine::read_kyoku")]
        kyoku: u8,
        honba: u16,
    },
    GameEnded {
        result: GameResult,
    },
}

/// Projects a batch for an already validated observer. Returns an empty batch
/// if a round starts without a hand for that seat. Prefer [`try_project_changes`]
/// to check the seat even when there is no opening in this batch.
pub fn project_changes(changes: &[GameChange], observer: Seat) -> Vec<SeatVisibleChange> {
    project_batch(changes, observer, None).unwrap_or_default()
}

/// Checks the observer against the match mode before projecting any changes.
/// An inactive observer returns [`LogError::InvalidSeat`]. A different opening
/// mode is an invalid log. A valid batch can have no visible changes.
pub fn try_project_changes(
    changes: &[GameChange],
    observer: Seat,
    mode: GameMode,
) -> Result<Vec<SeatVisibleChange>, LogError> {
    if !mode.contains_seat(observer) {
        return Err(LogError::InvalidSeat(observer));
    }
    project_batch(changes, observer, Some(mode))
}

fn project_batch(
    changes: &[GameChange],
    observer: Seat,
    mode: Option<GameMode>,
) -> Result<Vec<SeatVisibleChange>, LogError> {
    let mut visible = Vec::new();
    for change in changes {
        if let GameChange::RoundStarted {
            initial_hands,
            points,
            ..
        } = change
        {
            if mode.is_some_and(|m| initial_hands.mode() != m || points.mode() != m) {
                return Err(LogError::invalid(
                    None,
                    "opening seat maps do not match game mode",
                ));
            }
            if initial_hands.get(observer).is_none() {
                return Err(LogError::InvalidSeat(observer));
            }
        }
        if let Some(change) = project_change(change, observer) {
            // Keep private batches allocation-free. A visible change can be
            // as large as a settlement, so avoid growing the batch in steps.
            if visible.is_empty() {
                visible.reserve_exact(changes.len());
            }
            visible.push(change);
        }
    }
    Ok(visible)
}

impl GameChange {
    // Recovery only needs to know which seat cursors advance. Apply the
    // same privacy rules without allocating a projection for an old round.
    pub(crate) fn is_visible_to(&self, observer: Seat) -> bool {
        match self {
            Self::RoundStarted { initial_hands, .. } => initial_hands.get(observer).is_some(),
            Self::ResponseLocked { seat, .. } | Self::FuritenChanged { seat, .. } => {
                *seat == observer
            }
            _ => true,
        }
    }
}

pub(crate) fn project_change(change: &GameChange, observer: Seat) -> Option<SeatVisibleChange> {
    use SeatVisibleChange as V;
    if !change.is_visible_to(observer) {
        return None;
    }
    Some(match change {
        GameChange::RoundStarted {
            round_wind,
            kyoku,
            honba,
            points,
            riichi_sticks,
            initial_hands,
            initial_dora_indicator,
        } => V::RoundStarted {
            round_wind: *round_wind,
            kyoku: *kyoku,
            honba: *honba,
            points: *points,
            riichi_sticks: *riichi_sticks,
            hand: initial_hands[observer].clone(),
            concealed_counts: SeatMap::from_fn(initial_hands.mode(), |s| initial_hands[s].len()),
            initial_dora_indicator: *initial_dora_indicator,
        },
        GameChange::DoraIndicatorRevealed { dora_indicator } => V::DoraIndicatorRevealed {
            dora_indicator: *dora_indicator,
        },
        GameChange::TileDrawn {
            seat,
            tile,
            rinshan,
        } => V::TileDrawn {
            seat: *seat,
            tile: (*seat == observer).then_some(*tile),
            rinshan: *rinshan,
        },
        GameChange::TileDiscarded {
            seat,
            discard_index,
            discard,
        } => V::TileDiscarded {
            seat: *seat,
            discard_index: *discard_index,
            discard: discard.to_owned(),
        },
        GameChange::ResponseLocked {
            window_id,
            seat,
            response,
        } => V::ResponseLocked {
            window_id: *window_id,
            seat: *seat,
            response: response.to_owned(),
        },
        GameChange::RiichiDeclared { seat, declaration } => V::RiichiDeclared {
            seat: *seat,
            declaration: *declaration,
        },
        GameChange::RiichiEstablished {
            seat,
            kind,
            declaration,
        } => V::RiichiEstablished {
            seat: *seat,
            kind: *kind,
            declaration: *declaration,
        },
        GameChange::IppatsuEnded { seat } => V::IppatsuEnded { seat: *seat },
        GameChange::FuritenChanged { seat, furiten } => V::FuritenChanged {
            seat: *seat,
            furiten: *furiten,
        },
        GameChange::ChiPonEstablished {
            seat,
            meld_index,
            meld,
            called_discard,
        } => V::ChiPonEstablished {
            seat: *seat,
            meld_index: *meld_index,
            meld: meld.to_owned(),
            called_discard: *called_discard,
        },
        GameChange::KanDeclared { seat, proposal } => V::KanDeclared {
            seat: *seat,
            proposal: (*proposal).into(),
        },
        GameChange::KanEstablished {
            seat,
            meld_index,
            meld,
            called_discard,
        } => V::KanEstablished {
            seat: *seat,
            meld_index: *meld_index,
            meld: meld.to_owned(),
            called_discard: *called_discard,
        },
        GameChange::KitaDeclared { seat, tile } => V::KitaDeclared {
            seat: *seat,
            tile: *tile,
        },
        GameChange::KitaEstablished { seat, tile } => V::KitaEstablished {
            seat: *seat,
            tile: *tile,
        },
        GameChange::RoundEnded { reason, result } => V::RoundEnded {
            reason: reason.clone(),
            result: result.clone(),
        },
        GameChange::RoundReady {
            round_wind,
            kyoku,
            honba,
        } => V::RoundReady {
            round_wind: *round_wind,
            kyoku: *kyoku,
            honba: *honba,
        },
        GameChange::GameEnded { result } => V::GameEnded {
            result: result.clone(),
        },
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatHistoryUpdate {
    pub cursor: SeatCursor,
    pub changes: Vec<SeatVisibleChange>,
}

impl EngineLog {
    /// Advances the cursor once per committed batch containing visible changes for this seat.
    pub fn seat_history(&self, observer: Seat) -> Result<Vec<SeatHistoryUpdate>, LogError> {
        self.validate()?;
        if !self.config.mode.contains_seat(observer) {
            return Err(LogError::InvalidSeat(observer));
        }
        let mut updates = Vec::with_capacity(self.events.len() / 2);
        let mut cursor = SeatCursor::default();
        // Validation has already checked pairing and contiguous IDs. The
        // last unprocessed receipt, if present, cannot produce an update.
        for pair in self.events.as_chunks::<2>().0 {
            let LogEntry::MessageProcessed { changes, .. } = &pair[1] else {
                unreachable!("validated message pair")
            };
            let changes = try_project_changes(changes, observer, self.config.mode)?;
            if !changes.is_empty() {
                cursor = cursor
                    .next()
                    .ok_or_else(|| LogError::invalid(None, "seat cursor exhausted"))?;
                updates.push(SeatHistoryUpdate { cursor, changes });
            }
        }
        Ok(updates)
    }

    /// Replays a record to reconstruct the current snapshot along with the most recent settled round summary.
    pub fn seat_observation(&self, observer: Seat) -> Result<SeatObservation, LogError> {
        let replay = self.verify_replay()?;
        let mut observation = project_state(replay.engine.state(), observer)?;
        observation.last_settlement = self.events.iter().rev().find_map(|event| {
            let LogEntry::MessageProcessed { changes, .. } = event else {
                return None;
            };
            changes.iter().rev().find_map(|c| match c {
                GameChange::RoundEnded { reason, result } => Some(SeatRoundEnd {
                    reason: reason.clone(),
                    result: result.clone(),
                }),
                _ => None,
            })
        });
        Ok(observation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Choice, Engine, GameMessage, SubmitStatus};
    use crate::trace::test_support::*;

    #[test]
    fn private_locks_do_not_change_another_seats_snapshot_or_cursor() {
        let (mut record, mut engine) = opened(rules());
        use crate::engine::{EventTracker, TrackedResponse};
        let west_before = project_state(engine.state(), Seat::WEST).unwrap();
        let west_history = record.seat_history(Seat::WEST).unwrap();
        let south_before = record.seat_history(Seat::SOUTH).unwrap();
        let choice = pon(&engine);
        let step = answer(&mut record, &mut engine, Seat::SOUTH, choice.to_owned());
        assert_eq!(step.status, SubmitStatus::Locked);
        assert_eq!(
            project_state(engine.state(), Seat::WEST).unwrap(),
            west_before
        );
        assert_eq!(record.seat_history(Seat::WEST).unwrap(), west_history);
        let south_after = record.seat_history(Seat::SOUTH).unwrap();
        assert_eq!(south_after.len(), south_before.len() + 1);
        assert_eq!(
            south_after.last().unwrap().cursor.raw(),
            south_after.len() as u64
        );
        let mut south = EventTracker::for_seat(rules(), Seat::SOUTH).unwrap();
        let mut west = EventTracker::for_seat(rules(), Seat::WEST).unwrap();
        for change in south_after.iter().flat_map(|update| &update.changes) {
            south.apply_visible_change(change).unwrap();
        }
        for change in west_history.iter().flat_map(|update| &update.changes) {
            west.apply_visible_change(change).unwrap();
        }
        assert_eq!(
            south.response_status(Seat::SOUTH),
            TrackedResponse::Locked {
                window_id: id(&engine),
                response: choice.clone(),
            }
        );
        assert!(south
            .legal_responses(Seat::SOUTH)
            .unwrap()
            .contains(&choice));
        assert_eq!(west.response_status(Seat::SOUTH), TrackedResponse::Unknown);
        let snap = record.seat_observation(Seat::SOUTH).unwrap();
        let SeatStage::Playing(round) = snap.stage else {
            unreachable!()
        };
        assert!(
            matches!(round.decision, Some(SeatDecision::Locked { response, .. }) if response == choice)
        );

        let value = serde_json::to_value(&west_before).unwrap();
        let json = value.to_string();
        for field in [
            "\"message_id\":",
            "\"pending\":",
            "\"slots\":",
            "\"initial_hands\":",
        ] {
            assert!(!json.contains(field), "{field}");
        }
        // config.play.riichi.wall 是规则字段；牌局阶段本身绝不泄露牌山实体。
        assert!(!value["stage"].to_string().contains("\"wall\":"));
        let players = value["stage"]["playing"]["players"].as_array().unwrap();
        for p in players {
            assert!(p.get("hand").is_none());
            assert!(p.get("furiten").is_none());
        }
    }

    #[test]
    fn draw_identity_initial_hand_and_furiten_are_observer_specific() {
        let (record, _) = opened(rules());
        let actual = first_draw(&record);
        for observer in [Seat::EAST, Seat::WEST] {
            let updates = record.seat_history(observer).unwrap();
            let start = &updates[0].changes;
            assert!(matches!(&start[0], SeatVisibleChange::RoundStarted {
                hand, concealed_counts, ..
            } if hand.len() == 13 && *concealed_counts == SeatMap::filled(GameMode::FourPlayer, 13)));
            assert!(matches!(start[1], SeatVisibleChange::TileDrawn { tile, .. }
                if tile == (observer == Seat::EAST).then_some(actual)));
        }
        let change = GameChange::FuritenChanged {
            seat: Seat::SOUTH,
            furiten: FuritenState {
                temporary: true,
                ..Default::default()
            },
        };
        assert!(project_changes(std::slice::from_ref(&change), Seat::WEST).is_empty());
        assert_eq!(project_changes(&[change], Seat::SOUTH).len(), 1);
    }

    #[test]
    fn sanma_kita_response_projection_hides_unrelated_draw_and_rejects_north_observer() {
        let config = sanma_rules();
        let mut record = EngineLog::new(config.clone());
        let mut engine = Engine::new(config).unwrap();
        let north0 = TileType::NORTH.with_copy(0).unwrap();
        let drawn = TileType::PIN_9.with_copy(3).unwrap();
        let wall = arranged_sanma_wall(
            &[
                (Seat::EAST, "111m999m123p456s4z"),
                (Seat::SOUTH, "234p567p234s567s4z"),
            ],
            drawn,
        );
        let wid = id(&engine);
        send_accepted(
            &mut record,
            &mut engine,
            GameMessage::Wall {
                window_id: wid,
                wall,
            },
        );
        let wid = id(&engine);
        send_accepted(
            &mut record,
            &mut engine,
            GameMessage::Choose {
                window_id: wid,
                seat: Seat::EAST,
                choice: Choice::Action(Action::Kita(north0)),
            },
        );

        // 抢拔北窗口（南家听北无役不能荣和？等一下：南家纯手牌 234p567p234s567s4z 没有立直且北为客风，若无役则直接成立拔北！）
        // 核对投影：北家在三麻中非法，东/南/西均可投影且东家公开区已有拔北。
        assert!(project_state(engine.state(), Seat::NORTH).is_err());
        let opening = record
            .events
            .iter()
            .find_map(|event| match event {
                LogEntry::MessageProcessed { changes, .. } => Some(changes),
                _ => None,
            })
            .unwrap();
        assert!(!project_changes(opening, Seat::EAST).is_empty());
        assert!(project_changes(opening, Seat::NORTH).is_empty());
        assert_eq!(
            try_project_changes(opening, Seat::EAST, GameMode::ThreePlayer).unwrap(),
            project_changes(opening, Seat::EAST)
        );
        assert_eq!(
            try_project_changes(opening, Seat::NORTH, GameMode::ThreePlayer),
            Err(LogError::InvalidSeat(Seat::NORTH))
        );
        assert!(matches!(
            try_project_changes(opening, Seat::EAST, GameMode::FourPlayer),
            Err(LogError::InvalidLog { .. })
        ));
        assert!(record.seat_history(Seat::NORTH).is_err());
        assert!(record.seat_observation(Seat::NORTH).is_err());
        let south_obs = record.seat_observation(Seat::SOUTH).unwrap();
        let SeatStage::Playing(round) = south_obs.stage else {
            unreachable!()
        };
        assert_eq!(round.players.len(), 3);
        assert_eq!(round.players[Seat::EAST].kita.as_slice(), &[north0]);
        assert!(round.drawn_tile.is_none());
    }

    #[test]
    fn all_projected_and_indexed_round_positions_use_the_engine_wire_domain() {
        fn check<T: Serialize + serde::de::DeserializeOwned>(value: &T, tag: Option<&str>) {
            let original = serde_json::to_value(value).unwrap();
            assert!(serde_json::from_value::<T>(original.clone()).is_ok());
            for (key, invalid) in [
                ("round_wind", serde_json::json!(TileType::HAKU)),
                ("kyoku", serde_json::json!(0)),
                ("kyoku", serde_json::json!(5)),
            ] {
                let mut wire = original.clone();
                let fields = match tag {
                    Some(tag) => &mut wire[tag],
                    None => &mut wire,
                };
                fields[key] = invalid;
                assert!(serde_json::from_value::<T>(wire).is_err());
            }
        }
        let (record, engine) = opened(rules());
        let index = crate::trace::RoundIndex::build(&record).unwrap();
        check(index.get(0).unwrap(), None);
        let SeatStage::Playing(round) = project_state(engine.state(), Seat::EAST).unwrap().stage
        else {
            unreachable!()
        };
        check(round.as_ref(), None);
        check(
            &SeatStage::AwaitWall {
                round_wind: TileType::EAST,
                kyoku: 1,
                honba: 0,
            },
            Some("await_wall"),
        );
        let updates = record.seat_history(Seat::EAST).unwrap();
        check(&updates[0].changes[0], Some("round_started"));
        check(
            &SeatVisibleChange::RoundReady {
                round_wind: TileType::SOUTH,
                kyoku: 4,
                honba: 0,
            },
            Some("round_ready"),
        );
    }

    #[test]
    fn terminal_snapshot_recovers_the_stored_settlement() {
        let record = complete(false, false, true);
        let snapshot = record.seat_observation(Seat::NORTH).unwrap();
        assert!(matches!(snapshot.stage, SeatStage::Finished(_)));
        assert!(matches!(
            snapshot.last_settlement.unwrap().reason,
            EndReason::Ron { .. }
        ));
        let updates = record.seat_history(Seat::NORTH).unwrap();
        for (i, u) in updates.iter().enumerate() {
            assert_eq!(u.cursor.raw(), i as u64 + 1);
            assert!(!u.changes.is_empty());
        }
    }
}

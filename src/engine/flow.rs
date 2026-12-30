use crate::core::{
    Action, Discard, DiscardKind, Hand, KitaTiles, Meld, MeldRef, Response, Seat, SeatMap, Tile,
    Wall,
};
use crate::rules::{FuritenEnd, GameConfig, KanDora, KanRevealPoint, RulesError, TenpaiTiles};

use super::legality::SeatHandView;
use super::settlement;
use super::state::*;
use super::{
    action_window, forbidden_after_call, lock_response, next_step, options, resolve_window,
    response_window, DiscardRef, GameChange, WindowResolution,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engine {
    state: GameState,
}

struct TableMut<'a> {
    wall: &'a mut Wall,
    players: &'a mut SeatMap<PlayerState>,
    indicators: &'a mut u8,
    phase: &'a mut Phase,
}

impl Engine {
    pub fn new(config: GameConfig) -> Result<Self, RulesError> {
        Ok(Self {
            state: GameState::new(config)?,
        })
    }

    /// Restores an engine from a validated state snapshot.
    ///
    /// Snapshots captured at submission boundaries resume immediately; internal single-step snapshots
    /// finish pending automatic transitions without emitting historical changes as a new step.
    pub fn from_state(state: GameState) -> Result<Self, SnapshotError> {
        state.validate_snapshot_fields()?;
        let mut engine = Self { state };
        let mut historical = Vec::new();
        while engine.advance_one(&mut historical) {}
        Ok(engine)
    }

    pub fn state(&self) -> &GameState {
        &self.state
    }

    pub fn next(&self) -> NextStep {
        next_step(&self.state).expect("engine stops at external decisions")
    }

    pub fn options(&self, window_id: WindowId, seat: Seat) -> Option<ChoiceOptions<'_>> {
        options(&self.state, window_id, seat)
    }

    pub fn submit(&mut self, message: GameMessage) -> StepResult {
        let mut changes = Vec::new();
        let status = self.submit_into(message, &mut changes);
        StepResult {
            status,
            changes,
            next: self.next(),
        }
    }

    /// Reuse one event buffer for a simulation or a replay. Even a rejected
    /// message replaces the previous batch, just as a fresh StepResult would.
    pub(crate) fn submit_into(
        &mut self,
        message: GameMessage,
        changes: &mut Vec<GameChange>,
    ) -> SubmitStatus {
        changes.clear();
        match self.apply_message(message, changes) {
            Err(reason) => SubmitStatus::Rejected(reason),
            Ok(SubmitStatus::Accepted) => {
                while self.advance_one(changes) {}
                SubmitStatus::Accepted
            }
            Ok(status) => status,
        }
    }

    fn table(&self) -> RoundView<'_> {
        self.state.round_view().expect("active round")
    }

    fn round_mut(&mut self) -> &mut RoundState {
        let GameStage::InRound(round) = &mut self.state.stage else {
            unreachable!("active round")
        };
        round
    }

    fn table_mut(&mut self) -> TableMut<'_> {
        let RoundPlay::Playing {
            wall,
            players,
            revealed_indicator_count,
            phase,
        } = &mut self.round_mut().play
        else {
            unreachable!("active table")
        };
        TableMut {
            wall,
            players,
            indicators: revealed_indicator_count,
            phase,
        }
    }

    fn set_phase(&mut self, phase: Phase) {
        *self.table_mut().phase = phase;
    }

    fn ask_action(&mut self, seat: Seat, turn: ActionTurn) {
        let id = self.state.allocate_window_id();
        let window = action_window(&self.table(), id, seat, &turn).expect("active actor");
        self.set_phase(Phase::Action(ActionPhase { turn, window }));
    }

    fn ask_response(&mut self, source: ResponseSource) {
        let id = self.state.allocate_window_id();
        let window = response_window(&self.table(), id, &source)
            .expect("committed discard, kan proposal, or kita declaration");
        self.set_phase(Phase::Response(ResponsePhase { source, window }));
    }

    fn apply_message(
        &mut self,
        message: GameMessage,
        changes: &mut Vec<GameChange>,
    ) -> Result<SubmitStatus, RejectReason> {
        let next = self.next();
        let expected = match next {
            NextStep::Finished => return Err(RejectReason::Finished),
            NextStep::Choose { window_id, .. } | NextStep::AwaitWall { window_id } => window_id,
        };
        let received = match &message {
            GameMessage::Wall { window_id, .. } | GameMessage::Choose { window_id, .. } => {
                *window_id
            }
        };
        if received != expected {
            return Err(RejectReason::WrongWindow { expected, received });
        }

        match (next, message) {
            (NextStep::AwaitWall { .. }, GameMessage::Wall { wall, .. }) => {
                let mode = self.state.config.mode;
                if wall.mode() != mode || !wall.is_fresh() {
                    return Err(RejectReason::IllegalChoice);
                }
                // The opening batch consists of the deal and dealer draw.
                changes.reserve_exact(2);
                self.round_mut().play = RoundPlay::Playing {
                    wall,
                    players: SeatMap::from_fn(mode, |_| PlayerState {
                        hand: Hand::new(Vec::with_capacity(13)).expect("empty hand"),
                        melds: Default::default(),
                        discards: Default::default(),
                        kita: KitaTiles::default(),
                        riichi: RiichiState::None,
                        furiten: FuritenState::default(),
                        suukantsu_pao: None,
                    }),
                    revealed_indicator_count: 0,
                    phase: Phase::Start,
                };
                Ok(SubmitStatus::Accepted)
            }
            (NextStep::AwaitWall { .. }, _) => Err(RejectReason::ExpectedWall),
            (NextStep::Choose { .. }, GameMessage::Wall { .. }) => {
                Err(RejectReason::ExpectedChoice)
            }
            (NextStep::Choose { .. }, GameMessage::Choose { seat, choice, .. }) => {
                match (self.table().phase, choice) {
                    (Phase::Action(phase), Choice::Action(action)) => {
                        if phase.window.seat != seat {
                            return Err(RejectReason::IneligibleSeat);
                        }
                        if !phase.window.options.contains(&action) {
                            return Err(RejectReason::IllegalChoice);
                        }
                        // GameChange includes large settlements. A normal
                        // discard needs room for just itself and the next draw.
                        if matches!(action, Action::Discard(_)) {
                            changes.reserve_exact(2);
                        }
                        let turn = phase.turn.clone();
                        let missed_tsumo = action != Action::Tsumo
                            && phase.window.options.contains(&Action::Tsumo)
                            && self.table().players[seat].riichi.is_active();
                        self.act(seat, turn, action, missed_tsumo, changes);
                        Ok(SubmitStatus::Accepted)
                    }
                    (Phase::Response(_), Choice::Response(response)) => {
                        let Phase::Response(phase) = self.table_mut().phase else {
                            unreachable!()
                        };
                        lock_response(&mut phase.window, seat, response.to_owned())?;
                        changes.push(GameChange::ResponseLocked {
                            window_id: received,
                            seat,
                            response,
                        });

                        // Resolve once. If the window remains open, the
                        // locked response is the only committed change.
                        if self.advance_one(changes) {
                            Ok(SubmitStatus::Accepted)
                        } else {
                            Ok(SubmitStatus::Locked)
                        }
                    }
                    _ => Err(RejectReason::WrongChoiceKind),
                }
            }
            (NextStep::Finished, _) => unreachable!(),
        }
    }

    fn advance_one(&mut self, changes: &mut Vec<GameChange>) -> bool {
        let Some(view) = self.state.round_view() else {
            return false;
        };
        match view.phase {
            Phase::Start => self.deal(changes),
            Phase::Draw {
                seat,
                rinshan,
                rinshan_pao,
            } => {
                self.draw(*seat, *rinshan, *rinshan_pao, changes);
            }
            Phase::Response(p) => {
                let Some(resolution) = resolve_window(&p.window, p.source.seat(), view.config)
                else {
                    return false;
                };
                self.resolve(p.source, p.window.facts, resolution, changes);
            }
            Phase::End { .. } => self.apply_end(changes),
            Phase::Action(_) => return false,
        }
        true
    }

    fn deal(&mut self, changes: &mut Vec<GameChange>) {
        let mode = self.state.config.mode;
        let dealer = self.table().dealer;
        let table = self.table_mut();
        // 庄家起，三轮每人四张，最后一轮每人一张。庄家第十四张走 Draw。
        for amount in [4, 4, 4, 1] {
            let mut seat = dealer;
            for _ in 0..mode.player_count() {
                for _ in 0..amount {
                    let tile = table.wall.draw_live().expect("fresh wall");
                    table.players[seat]
                        .hand
                        .insert(tile)
                        .expect("unique dealt tile");
                }
                seat = seat.next_in(mode);
            }
        }
        *table.indicators = 1;
        let initial_dora_indicator = table.wall.dora_indicator(0).expect("initial indicator");
        let initial_hands = SeatMap::from_fn(mode, |seat| table.players[seat].hand.clone());
        let GameStage::InRound(round) = &self.state.stage else {
            unreachable!()
        };
        changes.push(GameChange::RoundStarted {
            round_wind: round.round_wind,
            kyoku: round.kyoku,
            honba: round.honba,
            points: self.state.points,
            riichi_sticks: self.state.riichi_sticks,
            initial_hands,
            initial_dora_indicator,
        });
        self.set_phase(Phase::Draw {
            seat: dealer,
            rinshan: false,
            rinshan_pao: None,
        });
    }

    fn draw(
        &mut self,
        seat: Seat,
        rinshan: bool,
        rinshan_pao: Option<Seat>,
        changes: &mut Vec<GameChange>,
    ) {
        if !rinshan && self.table().wall.live_remaining() == 0 {
            self.end(settlement::exhaustive_reason(&self.table()), None);
            return;
        }
        let wall = self.table_mut().wall;
        let drawn_tile = if rinshan {
            wall.draw_rinshan().expect("legal replacement draw")
        } else {
            wall.draw_live().expect("legal live draw")
        };
        changes.push(GameChange::TileDrawn {
            seat,
            tile: drawn_tile,
            rinshan,
        });
        if self.state.config.play.temporary_furiten_end == FuritenEnd::OwnDrawOrCall {
            self.update_furiten(seat, changes, |p| p.furiten.temporary = false);
        }
        if rinshan && self.state.config.play.kan_dora == KanDora::AfterRinshan {
            self.reveal_due(changes);
        }
        self.ask_action(
            seat,
            ActionTurn::AfterDraw {
                drawn_tile,
                rinshan,
                rinshan_pao,
            },
        );
    }

    fn reveal_due(&mut self, changes: &mut Vec<GameChange>) {
        self.reveal_to(1 + self.table().kan_count(), changes);
    }

    fn reveal_to(&mut self, target: usize, changes: &mut Vec<GameChange>) {
        let table = self.table_mut();
        while usize::from(*table.indicators) < target {
            let dora_indicator = table
                .wall
                .dora_indicator(usize::from(*table.indicators))
                .expect("at most four established kans");
            *table.indicators += 1;
            changes.push(GameChange::DoraIndicatorRevealed { dora_indicator });
        }
    }

    fn update_furiten(
        &mut self,
        seat: Seat,
        changes: &mut Vec<GameChange>,
        update: impl FnOnce(&mut PlayerState),
    ) {
        let p = &mut self.table_mut().players[seat];
        let old = p.furiten;
        update(p);
        if p.furiten != old {
            changes.push(GameChange::FuritenChanged {
                seat,
                furiten: p.furiten,
            });
        }
    }

    fn clear_ippatsu(&mut self, seat: Seat, changes: &mut Vec<GameChange>) {
        if let RiichiState::Active { ippatsu, .. } = &mut self.table_mut().players[seat].riichi {
            if *ippatsu {
                *ippatsu = false;
                changes.push(GameChange::IppatsuEnded { seat });
            }
        }
    }

    fn act(
        &mut self,
        seat: Seat,
        turn: ActionTurn,
        action: Action,
        missed_tsumo: bool,
        changes: &mut Vec<GameChange>,
    ) {
        match action {
            Action::Tsumo => {
                let ActionTurn::AfterDraw {
                    drawn_tile,
                    rinshan,
                    rinshan_pao,
                } = turn
                else {
                    unreachable!("tsumo follows a draw")
                };
                if rinshan
                    && matches!(
                        self.state.config.play.kan_dora,
                        KanDora::DelayedOpen {
                            reveal_on_tsumo: true,
                            ..
                        }
                    )
                {
                    self.reveal_due(changes);
                }
                let view = self.table();
                let method = turn.agari_method(&view, seat).expect("draw turn");
                let details = settlement::agari_details(
                    &view,
                    AgariSource::Draw { seat },
                    drawn_tile,
                    &[(seat, method)],
                    rinshan_pao,
                );
                self.end(EndReason::Tsumo { winner: seat }, Some(details));
            }
            Action::KyuushuKyuuhai => {
                self.end(
                    EndReason::AbortiveDraw(AbortReason::KyuushuKyuuhai { seat }),
                    None,
                );
            }
            Action::Discard(tile) | Action::Riichi(tile) => {
                let pending_riichi = matches!(action, Action::Riichi(_)).then(|| {
                    let view = self.table();
                    if view.opening_uninterrupted()
                        && view.players[seat].discards.as_slice().is_empty()
                    {
                        RiichiKind::Double
                    } else {
                        RiichiKind::Normal
                    }
                });
                self.discard(seat, turn, tile, pending_riichi, missed_tsumo, changes);
            }
            Action::Ankan(_) | Action::Kakan { .. } => {
                let ActionTurn::AfterDraw {
                    drawn_tile,
                    rinshan,
                    ..
                } = turn
                else {
                    unreachable!("own kan follows a draw")
                };
                if missed_tsumo {
                    self.update_furiten(seat, changes, |p| p.furiten.riichi = true);
                }
                let proposal = match action {
                    Action::Ankan(kind) => {
                        let view = self.table();
                        let mut group: Vec<_> = view.players[seat]
                            .hand
                            .tiles()
                            .iter()
                            .copied()
                            .chain(std::iter::once(drawn_tile))
                            .filter(|t| t.tile_type() == kind)
                            .collect();
                        group.sort_unstable();
                        let tiles: [Tile; 4] = group.try_into().expect("legal ankan");
                        let offered = if drawn_tile.tile_type() == kind {
                            drawn_tile
                        } else {
                            tiles[0]
                        };
                        KanProposal::Ankan { tiles, offered }
                    }
                    Action::Kakan { tile, meld_index } => {
                        let Meld::Pon {
                            tiles: pon_tiles,
                            called: pon_called,
                            ..
                        } = self.table().players[seat].melds.as_slice()[meld_index]
                        else {
                            unreachable!("legal kakan upgrades an existing pon");
                        };
                        KanProposal::Kakan {
                            tile,
                            meld_index,
                            pon_tiles,
                            pon_called,
                        }
                    }
                    _ => unreachable!(),
                };
                if matches!(
                    self.state.config.play.kan_dora,
                    KanDora::DelayedOpen {
                        reveal_previous: KanRevealPoint::BeforeNextDeclaration,
                        ..
                    }
                ) {
                    self.reveal_due(changes);
                }
                changes.push(GameChange::KanDeclared { seat, proposal });
                self.ask_response(ResponseSource::Kan {
                    seat,
                    drawn_tile,
                    rinshan,
                    proposal,
                });
            }
            Action::Kita(tile) => {
                let ActionTurn::AfterDraw {
                    drawn_tile,
                    rinshan,
                    ..
                } = turn
                else {
                    unreachable!("kita follows a draw")
                };
                if missed_tsumo {
                    self.update_furiten(seat, changes, |p| p.furiten.riichi = true);
                }
                if matches!(
                    self.state.config.play.kan_dora,
                    KanDora::DelayedOpen {
                        reveal_previous: KanRevealPoint::BeforeNextDeclaration,
                        ..
                    }
                ) {
                    self.reveal_due(changes);
                }
                changes.push(GameChange::KitaDeclared { seat, tile });
                self.ask_response(ResponseSource::Kita {
                    seat,
                    drawn_tile,
                    rinshan,
                    tile,
                });
            }
        }
    }

    fn discard(
        &mut self,
        seat: Seat,
        turn: ActionTurn,
        tile: Tile,
        pending_riichi: Option<RiichiKind>,
        missed_tsumo: bool,
        changes: &mut Vec<GameChange>,
    ) {
        let (kind, origin) = match turn {
            ActionTurn::AfterDraw {
                drawn_tile,
                rinshan,
                ..
            } => {
                if drawn_tile != tile {
                    let hand = &mut self.table_mut().players[seat].hand;
                    hand.remove(tile).expect("legal discard");
                    hand.insert(drawn_tile).expect("distinct draw");
                }
                let dealt = self.table().deals_initial_fourteen(seat, rinshan);
                let kind = if drawn_tile == tile && !dealt {
                    DiscardKind::Tsumogiri
                } else {
                    DiscardKind::Tedashi
                };
                (kind, DiscardOrigin::AfterDraw { rinshan })
            }
            ActionTurn::AfterCall { .. } => {
                self.table_mut().players[seat]
                    .hand
                    .remove(tile)
                    .expect("legal discard after call");
                (DiscardKind::Tedashi, DiscardOrigin::AfterCall)
            }
        };

        let river = &mut self.table_mut().players[seat].discards;
        let discard_index = river.as_slice().len();
        let discard = Discard {
            tile,
            kind,
            called_by: None,
        };
        river
            .push(discard.to_owned())
            .expect("new physical discard");
        // 先揭示因本巡岭上后舍牌而到期的延迟杠宝牌，再发立直宣言与舍牌，
        // 使进入舍牌响应窗时宝牌状态已完整生效且事件顺序与主流协议（MJAI / 天凤）一致。
        if matches!(self.state.config.play.kan_dora, KanDora::DelayedOpen { .. }) {
            self.reveal_due(changes);
        }
        if pending_riichi.is_some() {
            changes.push(GameChange::RiichiDeclared {
                seat,
                declaration: discard_index,
            });
        }
        changes.push(GameChange::TileDiscarded {
            seat,
            discard_index,
            discard,
        });
        let clear = self.state.config.play.temporary_furiten_end == FuritenEnd::OwnDiscard;
        let policy = self.state.config.play.tenpai_tiles;
        let tile_set = self.state.config.mode.tile_set();
        self.update_furiten(seat, changes, |p| {
            p.furiten.riichi |= missed_tsumo;
            if clear {
                p.furiten.temporary = false;
            }
            p.furiten.discard = discard_furiten(p, policy, tile_set);
        });
        self.ask_response(ResponseSource::Discard {
            seat,
            discard_index,
            origin,
            pending_riichi,
        });
    }

    fn end(&mut self, reason: EndReason, agari: Option<AgariDetails>) {
        let result = settlement::settle(&self.state, &reason, agari);
        self.set_phase(Phase::End { reason, result });
    }

    fn apply_end(&mut self, changes: &mut Vec<GameChange>) {
        let Phase::End { reason, result } = std::mem::replace(self.table_mut().phase, Phase::Start)
        else {
            unreachable!("completed round")
        };
        self.state.points = result.points_after;
        self.state.riichi_sticks = result.riichi_sticks_after;
        let continuation = result.continuation.clone();
        changes.push(GameChange::RoundEnded { reason, result });
        match continuation {
            RoundContinuation::Finished(game) => {
                self.state.stage = GameStage::Finished((*game).clone());
                changes.push(GameChange::GameEnded { result: *game });
            }
            RoundContinuation::NextRound {
                round_wind,
                kyoku,
                honba,
            } => {
                self.state.stage = GameStage::InRound(RoundState {
                    round_wind,
                    kyoku,
                    honba,
                    play: RoundPlay::AwaitWall,
                });
                self.state.allocate_window_id();
                changes.push(GameChange::RoundReady {
                    round_wind,
                    kyoku,
                    honba,
                });
            }
        }
    }

    fn missed_responses(
        &mut self,
        source: Seat,
        facts: SeatMap<ResponseFacts>,
        changes: &mut Vec<GameChange>,
    ) {
        // Ron and triple ron have already returned from resolve. No
        // opponent can have locked ron in a pass or call resolution.
        for (seat, &facts) in facts.iter() {
            // 不可抢的暗杠在 response_facts 阶段已得到 matches_wait == false；
            // 可抢暗杠（国士）、加杠、拔北及舍牌只要命中听牌张，见逃即进入同巡振听。
            if seat != source && facts.matches_wait {
                self.update_furiten(seat, changes, |p| {
                    p.furiten.missed_response(facts, p.riichi);
                });
            }
        }
    }

    fn resolve(
        &mut self,
        source: ResponseSource,
        facts: SeatMap<ResponseFacts>,
        resolution: WindowResolution,
        changes: &mut Vec<GameChange>,
    ) {
        let source_seat = source.seat();
        let mode = self.state.config.mode;
        let call = match resolution {
            WindowResolution::TripleRon { claimants } => {
                self.end(
                    EndReason::AbortiveDraw(AbortReason::TripleRon { claimants }),
                    None,
                );
                return;
            }
            WindowResolution::Ron { winners } => {
                let view = self.table();
                let tile = source.offered_tile(&view).expect("offered tile");
                let methods: Vec<_> = winners
                    .iter()
                    .map(|&s| (s, source.agari_method(&view, s).expect("active winner")))
                    .collect();
                let origin = match source {
                    ResponseSource::Discard {
                        seat,
                        discard_index,
                        ..
                    } => AgariSource::Discard(DiscardRef {
                        seat,
                        discard_index,
                    }),
                    ResponseSource::Kan {
                        seat,
                        proposal: KanProposal::Kakan { meld_index, .. },
                        ..
                    } => AgariSource::Kakan { seat, meld_index },
                    ResponseSource::Kan {
                        seat,
                        proposal: KanProposal::Ankan { .. },
                        ..
                    } => AgariSource::Ankan { seat },
                    ResponseSource::Kita { seat, .. } => AgariSource::Kita { seat },
                };
                let details = settlement::agari_details(&view, origin, tile, &methods, None);
                self.end(
                    EndReason::Ron {
                        winners,
                        source_seat,
                    },
                    Some(details),
                );
                return;
            }
            WindowResolution::Call { seat, response } => Some((seat, response)),
            WindowResolution::None => None,
        };

        match source {
            ResponseSource::Kan {
                seat,
                drawn_tile,
                proposal,
                ..
            } => {
                self.missed_responses(source_seat, facts, changes);
                self.commit_own_kan(seat, drawn_tile, proposal, changes);
            }
            ResponseSource::Kita {
                seat,
                drawn_tile,
                tile,
                ..
            } => {
                self.missed_responses(source_seat, facts, changes);
                self.commit_kita(seat, drawn_tile, tile, changes);
            }
            ResponseSource::Discard {
                seat,
                discard_index,
                pending_riichi,
                origin,
            } => {
                if let Some(reason) = self.table().discard_abort(origin) {
                    self.end(EndReason::AbortiveDraw(reason), None);
                    return;
                }
                if let Some(kind) = pending_riichi {
                    // 开窗时已检查两侧余额。在受理前，这个响应窗内没有其他扣棒操作。
                    let (points, riichi_sticks) =
                        riichi_balances(self.state.points[seat], self.state.riichi_sticks)
                            .expect("offered riichi deposit remains representable");
                    let ippatsu = self.state.config.agari.ippatsu;
                    self.table_mut().players[seat].riichi = RiichiState::Active {
                        kind,
                        ippatsu,
                        declaration: discard_index,
                    };
                    self.state.points[seat] = points;
                    self.state.riichi_sticks = riichi_sticks;
                    changes.push(GameChange::RiichiEstablished {
                        seat,
                        kind,
                        declaration: discard_index,
                    });
                    if self.state.config.play.abortive_draw.four_riichi
                        && self.table().players.values().all(|p| p.riichi.is_active())
                    {
                        self.end(EndReason::AbortiveDraw(AbortReason::FourRiichi), None);
                        return;
                    }
                }

                self.missed_responses(source_seat, facts, changes);
                if pending_riichi.is_none() {
                    self.clear_ippatsu(seat, changes);
                }
                if let Some((caller, response)) = call {
                    self.commit_call(
                        caller,
                        DiscardRef {
                            seat,
                            discard_index,
                        },
                        response,
                        changes,
                    );
                } else {
                    self.set_phase(Phase::Draw {
                        seat: seat.next_in(mode),
                        rinshan: false,
                        rinshan_pao: None,
                    });
                }
            }
        }
    }

    fn commit_call(
        &mut self,
        seat: Seat,
        reference: DiscardRef,
        response: Response,
        changes: &mut Vec<GameChange>,
    ) {
        let from = reference.seat;
        let called = self.table().players[from].discards.as_slice()[reference.discard_index].tile;
        let forbidden = forbidden_after_call(self.state.config.play.kuikae, called, &response);
        let (meld, spent): (Meld, &[Tile]) = match &response {
            Response::Chi { tiles } => (
                Meld::Chi {
                    tiles: *tiles,
                    called,
                    from,
                },
                tiles,
            ),
            Response::Pon { tiles } => (
                Meld::Pon {
                    tiles: *tiles,
                    called,
                    from,
                },
                tiles,
            ),
            Response::Minkan { tiles } => (
                Meld::Minkan {
                    tiles: *tiles,
                    called,
                    from,
                },
                tiles,
            ),
            _ => unreachable!("call resolution"),
        };
        let kan = meld.is_kan();
        let p = &mut self.table_mut().players[seat];
        for &tile in spent {
            p.hand.remove(tile).expect("called tiles in hand");
        }
        let meld_index = p.melds.len();
        p.melds.push(meld.to_owned()).expect("valid call");
        self.table_mut().players[from]
            .discards
            .mark_called(reference.discard_index, MeldRef { seat, meld_index })
            .expect("unclaimed discard");

        if kan {
            if self.state.config.settlement.pao.suukantsu_minkan {
                let p = &mut self.table_mut().players[seat];
                if p.melds.as_slice().iter().filter(|m| m.is_kan()).count() == 4 {
                    p.suukantsu_pao = Some(from);
                }
            }
            changes.push(GameChange::KanEstablished {
                seat,
                meld_index,
                meld,
                called_discard: Some(reference),
            });
        } else {
            changes.push(GameChange::ChiPonEstablished {
                seat,
                meld_index,
                meld,
                called_discard: reference,
            });
        }
        for &s in self.state.config.mode.seats() {
            self.clear_ippatsu(s, changes);
        }
        let clear = self.state.config.play.temporary_furiten_end == FuritenEnd::OwnDrawOrCall;
        let policy = self.state.config.play.tenpai_tiles;
        let tile_set = self.state.config.mode.tile_set();
        self.update_furiten(seat, changes, |p| {
            if clear {
                p.furiten.temporary = false;
            }
            if kan {
                p.furiten.discard = discard_furiten(p, policy, tile_set);
            }
        });
        if kan {
            let pao = self
                .state
                .config
                .settlement
                .pao
                .minkan_rinshan
                .then_some(from);
            self.after_kan(seat, false, pao, changes);
        } else {
            self.ask_action(seat, ActionTurn::AfterCall { forbidden });
        }
    }

    fn commit_own_kan(
        &mut self,
        seat: Seat,
        drawn: Tile,
        proposal: KanProposal,
        changes: &mut Vec<GameChange>,
    ) {
        let p = &mut self.table_mut().players[seat];
        p.hand.insert(drawn).expect("distinct draw");
        let meld_index = match proposal {
            KanProposal::Ankan { tiles, .. } => {
                for tile in tiles {
                    p.hand.remove(tile).expect("ankan tile");
                }
                let index = p.melds.len();
                p.melds.push(Meld::Ankan { tiles }).expect("valid ankan");
                index
            }
            KanProposal::Kakan {
                tile, meld_index, ..
            } => {
                p.hand.remove(tile).expect("added tile");
                p.melds
                    .upgrade_pon_to_kakan(meld_index, tile)
                    .expect("original pon");
                meld_index
            }
        };
        let meld = p.melds.as_slice()[meld_index].to_owned();
        changes.push(GameChange::KanEstablished {
            seat,
            meld_index,
            meld,
            called_discard: None,
        });
        for &s in self.state.config.mode.seats() {
            self.clear_ippatsu(s, changes);
        }
        let policy = self.state.config.play.tenpai_tiles;
        let tile_set = self.state.config.mode.tile_set();
        self.update_furiten(seat, changes, |p| {
            p.furiten.discard = discard_furiten(p, policy, tile_set)
        });
        self.after_kan(
            seat,
            matches!(proposal, KanProposal::Ankan { .. }),
            None,
            changes,
        );
    }

    fn commit_kita(&mut self, seat: Seat, drawn: Tile, tile: Tile, changes: &mut Vec<GameChange>) {
        let p = &mut self.table_mut().players[seat];
        if tile != drawn {
            p.hand.remove(tile).expect("kita tile in hand");
            p.hand.insert(drawn).expect("distinct drawn tile");
        }
        p.kita.push(tile).expect("legal kita tile");
        changes.push(GameChange::KitaEstablished { seat, tile });
        for &s in self.state.config.mode.seats() {
            self.clear_ippatsu(s, changes);
        }
        let policy = self.state.config.play.tenpai_tiles;
        let tile_set = self.state.config.mode.tile_set();
        self.update_furiten(seat, changes, |p| {
            p.furiten.discard = discard_furiten(p, policy, tile_set)
        });
        if matches!(
            self.state.config.play.kan_dora,
            KanDora::DelayedOpen {
                reveal_previous: KanRevealPoint::BeforeNextRinshan,
                ..
            }
        ) {
            self.reveal_due(changes);
        }
        self.set_phase(Phase::Draw {
            seat,
            rinshan: true,
            rinshan_pao: None,
        });
    }

    fn after_kan(
        &mut self,
        seat: Seat,
        ankan: bool,
        pao: Option<Seat>,
        changes: &mut Vec<GameChange>,
    ) {
        match self.state.config.play.kan_dora {
            KanDora::BeforeRinshan => self.reveal_due(changes),
            KanDora::DelayedOpen { .. } if ankan => self.reveal_due(changes),
            KanDora::DelayedOpen {
                reveal_previous: KanRevealPoint::BeforeNextRinshan,
                ..
            } => {
                // 新杠已经成立。1 + K - 1 恰好包含首张及全部旧杠的指示牌。
                self.reveal_to(self.table().kan_count(), changes);
            }
            _ => {}
        }
        self.set_phase(Phase::Draw {
            seat,
            rinshan: true,
            rinshan_pao: pao,
        });
    }
}

fn discard_furiten(p: &PlayerState, policy: TenpaiTiles, tile_set: crate::core::TileSet) -> bool {
    SeatHandView::from(p).discard_furiten(policy, tile_set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algorithm::{AgariMethod, HanResult, Yaku};
    use crate::core::{GameMode, TileType};
    use crate::engine::test_support::*;
    use crate::rules::{GameLength, RonClaims};

    fn id(e: &Engine) -> WindowId {
        match e.next() {
            NextStep::AwaitWall { window_id } | NextStep::Choose { window_id, .. } => window_id,
            NextStep::Finished => panic!("game ended"),
        }
    }

    fn choose(e: &mut Engine, seat: Seat, choice: Choice) -> StepResult {
        e.submit(GameMessage::Choose {
            window_id: id(e),
            seat,
            choice,
        })
    }

    fn act(e: &mut Engine, seat: Seat, action: Action) -> StepResult {
        choose(e, seat, Choice::Action(action))
    }

    fn restored(mut state: GameState, seat: Seat, turn: ActionTurn) -> Engine {
        let wid = state.allocate_window_id();
        let window =
            action_window(&state.round_view().unwrap(), wid, seat, &turn).expect("active actor");
        set_phase(&mut state, Phase::Action(ActionPhase { turn, window }));
        Engine::from_state(state).unwrap()
    }

    fn draw_turn(drawn_tile: Tile) -> ActionTurn {
        ActionTurn::AfterDraw {
            drawn_tile,
            rinshan: false,
            rinshan_pao: None,
        }
    }

    fn response_engine(mut state: GameState, source: ResponseSource) -> Engine {
        let wid = state.allocate_window_id();
        let window = response_window(&state.round_view().unwrap(), wid, &source).unwrap();
        set_phase(
            &mut state,
            Phase::Response(ResponsePhase { source, window }),
        );
        Engine::from_state(state).unwrap()
    }

    fn round_end(step: &StepResult) -> (&EndReason, &EndResult) {
        step.changes
            .iter()
            .find_map(|change| match change {
                GameChange::RoundEnded { reason, result } => Some((reason, result)),
                _ => None,
            })
            .expect("round ended")
    }

    fn assert_reject(e: &mut Engine, message: GameMessage, reason: RejectReason) {
        let before = e.state().clone();
        let step = e.submit(message);
        assert_eq!(step.status, SubmitStatus::Rejected(reason));
        assert!(step.changes.is_empty());
        assert_eq!(e.state(), &before);
        assert_eq!(e.next(), step.next);
    }

    fn discarded(tile: Tile) -> Discard {
        Discard {
            tile,
            kind: DiscardKind::Tedashi,
            called_by: None,
        }
    }

    fn pon(kind: TileType) -> Meld {
        Meld::Pon {
            tiles: [tile(kind, 0), tile(kind, 1)],
            called: tile(kind, 2),
            from: Seat::WEST,
        }
    }

    #[test]
    fn fresh_game_deals_thirteen_then_draws_and_rejects_without_mutation() {
        let mut e = Engine::new(GameConfig::tenhou(
            GameMode::FourPlayer,
            GameLength::Hanchan,
        ))
        .unwrap();
        let initial = id(&e);
        assert_reject(
            &mut e,
            GameMessage::Wall {
                window_id: WindowId::new(0),
                wall: wall(0, 135),
            },
            RejectReason::WrongWindow {
                expected: initial,
                received: WindowId::new(0),
            },
        );
        assert_reject(
            &mut e,
            GameMessage::Choose {
                window_id: initial,
                seat: Seat::SOUTH,
                choice: Choice::Response(Response::Pass),
            },
            RejectReason::ExpectedWall,
        );
        assert_reject(
            &mut e,
            GameMessage::Wall {
                window_id: initial,
                wall: wall(1, 135),
            },
            RejectReason::IllegalChoice,
        );
        assert_reject(
            &mut e,
            GameMessage::Wall {
                window_id: initial,
                wall: sanma_wall(0, 107),
            },
            RejectReason::IllegalChoice,
        );

        let step = e.submit(GameMessage::Wall {
            window_id: initial,
            wall: wall(0, 135),
        });
        assert_eq!(step.status, SubmitStatus::Accepted);
        let [GameChange::RoundStarted {
            initial_hands,
            initial_dora_indicator,
            ..
        }, GameChange::TileDrawn {
            seat,
            tile,
            rinshan: false,
        }] = step.changes.as_slice()
        else {
            panic!("unexpected start {:?}", step.changes)
        };
        assert!(initial_hands.values().all(|h| h.len() == 13));
        assert_eq!(initial_dora_indicator.id(), 131);
        assert_eq!((*seat, tile.id()), (Seat::EAST, 52));
        let current = id(&e);
        assert_reject(
            &mut e,
            GameMessage::Wall {
                window_id: current,
                wall: wall(0, 135),
            },
            RejectReason::ExpectedChoice,
        );
        assert_reject(
            &mut e,
            GameMessage::Choose {
                window_id: current,
                seat: Seat::EAST,
                choice: Choice::Response(Response::Pass),
            },
            RejectReason::WrongChoiceKind,
        );
        assert_reject(
            &mut e,
            GameMessage::Choose {
                window_id: current,
                seat: Seat::WEST,
                choice: Choice::Action(Action::Discard(*tile)),
            },
            RejectReason::IneligibleSeat,
        );
        assert_reject(
            &mut e,
            GameMessage::Choose {
                window_id: current,
                seat: Seat::EAST,
                choice: Choice::Action(Action::Discard(Tile::from_id(135).unwrap())),
            },
            RejectReason::IllegalChoice,
        );
    }

    #[cfg(feature = "record")]
    #[test]
    fn majsoul_dealer_sees_fourteen_opening_tiles_and_discards_tedashi() {
        use crate::rules::DealerOpening;
        use crate::trace::{project_state, SeatStage};

        for (mode, fresh_wall) in [
            (GameMode::FourPlayer, wall(0, 135)),
            (GameMode::ThreePlayer, sanma_wall(0, 107)),
        ] {
            for (opening, kind, hand_size) in [
                (DealerOpening::FourteenTiles, DiscardKind::Tedashi, 14),
                (DealerOpening::ActualDraw, DiscardKind::Tsumogiri, 13),
            ] {
                let mut config = GameConfig::majsoul(mode, GameLength::Tonpuu);
                config.agari.dealer_opening = opening;
                let mut engine = Engine::new(config).unwrap();
                let start = engine.submit(GameMessage::Wall {
                    window_id: id(&engine),
                    wall: fresh_wall.clone(),
                });
                let Some(GameChange::TileDrawn { tile, .. }) = start.changes.last() else {
                    panic!("opening tile")
                };
                let SeatStage::Playing(view) =
                    project_state(engine.state(), Seat::EAST).unwrap().stage
                else {
                    panic!("dealer opening observation")
                };
                assert_eq!(view.hand.len(), hand_size);
                assert_eq!(view.drawn_tile, (hand_size == 13).then_some(*tile));
                let step = act(&mut engine, Seat::EAST, Action::Discard(*tile));
                assert!(step.changes.iter().any(|change| matches!(change,
                    GameChange::TileDiscarded { discard, .. } if discard.kind == kind && discard.tile == *tile
                )));
            }
        }
    }

    #[test]
    fn complete_round_replays_message_for_message_in_four_and_three_player() {
        for (mode, expected_draws, fresh_wall) in [
            (GameMode::FourPlayer, 70, wall(0, 135)),
            (GameMode::ThreePlayer, 55, sanma_wall(0, 107)),
        ] {
            let config = GameConfig::majsoul(mode, GameLength::Hanchan);
            let mut e = Engine::new(config.clone()).unwrap();
            let mut replay = Engine::new(config).unwrap();
            let mut draws = 0;

            for _ in 0..400 {
                let wid = id(&e);
                let msg = match e.next() {
                    NextStep::AwaitWall { .. } => GameMessage::Wall {
                        window_id: wid,
                        wall: fresh_wall.clone(),
                    },
                    NextStep::Choose { pending, .. } => {
                        let seat = *mode.seats().iter().find(|&&s| pending[s]).unwrap();
                        let choice = match e.options(wid, seat).unwrap() {
                            ChoiceOptions::Responses(_) => Choice::Response(Response::Pass),
                            ChoiceOptions::Actions(_) => {
                                let Phase::Action(ActionPhase {
                                    turn: ActionTurn::AfterDraw { drawn_tile, .. },
                                    ..
                                }) = e.table().phase
                                else {
                                    unreachable!()
                                };
                                Choice::Action(Action::Discard(*drawn_tile))
                            }
                        };
                        GameMessage::Choose {
                            window_id: wid,
                            seat,
                            choice,
                        }
                    }
                    NextStep::Finished => unreachable!(),
                };
                let step = e.submit(msg.clone());
                assert_eq!(step, replay.submit(msg));
                assert_eq!(e.state(), replay.state());
                draws += step
                    .changes
                    .iter()
                    .filter(|c| matches!(c, GameChange::TileDrawn { .. }))
                    .count();
                if step
                    .changes
                    .iter()
                    .any(|c| matches!(c, GameChange::RoundEnded { .. }))
                {
                    assert!(matches!(
                        round_end(&step).0,
                        EndReason::ExhaustiveDraw { .. }
                    ));
                    assert_eq!(draws, expected_draws, "{mode:?}");
                    break;
                }
            }
            assert_eq!(draws, expected_draws, "{mode:?} did not terminate");
        }
    }

    #[test]
    fn sanma_kita_establishes_breaks_ippatsu_draws_rinshan_and_can_be_robbed() {
        // 1) 拔北成立：不入舍牌（不产生舍牌振听）、破坏一发与首巡、不翻杠宝牌、补摸岭上牌并可岭上自摸。
        let mut state = playing_sanma();
        state.config.play.kan_dora = KanDora::BeforeRinshan;
        let north0 = tile(TileType::NORTH, 0);
        let north1 = tile(TileType::NORTH, 1);
        set_player(
            &mut state,
            Seat::EAST,
            player("111m999m123p456s4z", vec![], vec![]),
        );
        let mut south = player(
            "111p222p333s444s5s",
            vec![],
            vec![discarded(tile(TileType::PIN_9, 0))],
        );
        south.riichi = RiichiState::Active {
            kind: RiichiKind::Normal,
            ippatsu: true,
            declaration: 0,
        };
        set_player(&mut state, Seat::SOUTH, south);
        let mut e = restored(state, Seat::EAST, draw_turn(north1));
        let step = act(&mut e, Seat::EAST, Action::Kita(north0));
        assert_eq!(step.status, SubmitStatus::Accepted);
        assert!(step.changes.iter().any(
            |c| matches!(c, GameChange::KitaDeclared { seat: Seat::EAST, tile } if *tile == north0)
        ));
        assert!(step.changes.iter().any(|c| matches!(c, GameChange::KitaEstablished { seat: Seat::EAST, tile } if *tile == north0)));
        assert!(step
            .changes
            .iter()
            .any(|c| matches!(c, GameChange::IppatsuEnded { seat: Seat::SOUTH })));
        assert!(!step
            .changes
            .iter()
            .any(|c| matches!(c, GameChange::DoraIndicatorRevealed { .. })));
        assert!(step.changes.iter().any(|c| matches!(
            c,
            GameChange::TileDrawn {
                seat: Seat::EAST,
                rinshan: true,
                ..
            }
        )));
        assert_eq!(e.table().players[Seat::EAST].kita.as_slice(), &[north0]);
        assert!(e.table().players[Seat::EAST].discards.as_slice().is_empty());
        assert!(!e.table().players[Seat::EAST].furiten.discard);
        assert!(!e.table().opening_uninterrupted());

        // 2) 抢拔北：允许双响、保留抢和者一发、不计抢杠；见逃无役拔北同样进入同巡振听。
        let mut state = playing_sanma();
        set_player(
            &mut state,
            Seat::EAST,
            player("111m999m123p456s7z", vec![], vec![]),
        );
        let mut south = player(
            "234p567p234s567s4z",
            vec![],
            vec![discarded(tile(TileType::PIN_9, 0))],
        );
        south.riichi = RiichiState::Active {
            kind: RiichiKind::Normal,
            ippatsu: true,
            declaration: 0,
        };
        set_player(&mut state, Seat::SOUTH, south);
        // 西家单骑北但无役：无法荣和但命中听张，见逃进入同巡振听。
        set_player(
            &mut state,
            Seat::WEST,
            player(
                "123p456p789s123s4z",
                vec![],
                vec![discarded(tile(TileType::SOU_9, 0))],
            ),
        );

        let mut e = restored(
            state.clone(),
            Seat::EAST,
            draw_turn(tile(TileType::NORTH, 3)),
        );
        let step = act(&mut e, Seat::EAST, Action::Kita(tile(TileType::NORTH, 3)));
        assert_eq!(step.status, SubmitStatus::Accepted);
        // 南家可以抢拔北，西家无役无法荣和但标记 matches_wait。
        let step = choose(&mut e, Seat::SOUTH, Choice::Response(Response::Ron));
        let (reason, result) = round_end(&step);
        assert_eq!(
            reason,
            &EndReason::Ron {
                winners: vec![Seat::SOUTH],
                source_seat: Seat::EAST
            }
        );
        let details = result.agari.as_ref().unwrap();
        assert_eq!(details.source, AgariSource::Kita { seat: Seat::EAST });
        assert_eq!(details.winners[0].method, AgariMethod::RobKita);
        let HanResult::Regular { yaku, .. } = &details.winners[0].info.han else {
            panic!("regular")
        };
        assert!(yaku.iter().any(|y| y.yaku == Yaku::Ippatsu));
        assert!(!yaku.iter().any(|y| y.yaku == Yaku::Chankan));

        // 南家跳过抢拔北：南家进入立直振听+同巡振听，无役的西家也进入同巡振听。
        let mut e = restored(state, Seat::EAST, draw_turn(tile(TileType::NORTH, 3)));
        let kita = act(&mut e, Seat::EAST, Action::Kita(tile(TileType::NORTH, 3)));
        assert_eq!(kita.status, SubmitStatus::Accepted);
        let step = choose(&mut e, Seat::SOUTH, Choice::Response(Response::Pass));
        assert_eq!(step.status, SubmitStatus::Accepted);
        assert!(e.table().players[Seat::SOUTH].furiten.riichi);
        assert!(e.table().players[Seat::SOUTH].furiten.temporary);
        assert!(e.table().players[Seat::WEST].furiten.temporary);
        assert!(!e.table().players[Seat::WEST].furiten.riichi);
    }

    #[test]
    fn sanma_riichi_kita_passing_tsumo_sets_riichi_furiten_and_delayed_kan_dora_reveals() {
        // 立直中听北自摸北，不选自摸而选拔北 -> 触发立直振听。
        let mut state = playing_sanma();
        let mut east = player(
            "111m999m234p567s4z",
            vec![],
            vec![discarded(tile(TileType::PIN_9, 0))],
        );
        east.riichi = RiichiState::Active {
            kind: RiichiKind::Normal,
            ippatsu: false,
            declaration: 0,
        };
        set_player(&mut state, Seat::EAST, east);
        let drawn_north = tile(TileType::NORTH, 3);
        let mut e = restored(state, Seat::EAST, draw_turn(drawn_north));
        let opts = match e.options(id(&e), Seat::EAST).unwrap() {
            ChoiceOptions::Actions(opts) => opts.to_vec(),
            _ => unreachable!(),
        };
        assert!(opts.contains(&Action::Tsumo));
        assert!(opts.contains(&Action::Kita(drawn_north)));
        let step = act(&mut e, Seat::EAST, Action::Kita(drawn_north));
        assert_eq!(step.status, SubmitStatus::Accepted);
        assert!(e.table().players[Seat::EAST].furiten.riichi);

        // 先大明杠/加杠后延迟未翻杠宝牌，岭上摸北再拔北：雀魂在拔北宣告前翻，天凤在拔北岭上摸牌前翻。
        for when in [
            KanRevealPoint::BeforeNextDeclaration,
            KanRevealPoint::BeforeNextRinshan,
        ] {
            let mut state = playing_sanma();
            state.config.play.kan_dora = KanDora::DelayedOpen {
                reveal_on_tsumo: false,
                reveal_previous: when,
            };
            let minkan = Meld::Minkan {
                tiles: [
                    tile(TileType::PIN_1, 0),
                    tile(TileType::PIN_1, 1),
                    tile(TileType::PIN_1, 2),
                ],
                called: tile(TileType::PIN_1, 3),
                from: Seat::WEST,
            };
            set_player(
                &mut state,
                Seat::EAST,
                player("111m999m234p5s", vec![minkan], vec![]),
            );
            let mut south = player(
                "234s567s678p999p4z",
                vec![],
                vec![discarded(tile(TileType::SOU_9, 0))],
            );
            south.riichi = RiichiState::Active {
                kind: RiichiKind::Normal,
                ippatsu: false,
                declaration: 0,
            };
            set_player(&mut state, Seat::SOUTH, south);
            let drawn = tile(TileType::NORTH, 3);
            let mut e = restored(
                state,
                Seat::EAST,
                ActionTurn::AfterDraw {
                    drawn_tile: drawn,
                    rinshan: true,
                    rinshan_pao: Some(Seat::WEST),
                },
            );
            let step = act(&mut e, Seat::EAST, Action::Kita(drawn));
            let flip = reveals(&step);
            if when == KanRevealPoint::BeforeNextDeclaration {
                assert_eq!(flip.len(), 1);
            } else {
                assert!(flip.is_empty());
            }
            let step = choose(&mut e, Seat::SOUTH, Choice::Response(Response::Pass));
            if when == KanRevealPoint::BeforeNextRinshan {
                assert_eq!(reveals(&step).len(), 1);
            } else {
                assert!(reveals(&step).is_empty());
            }
        }
    }

    fn kakan_engine(timing: KanDora, previous_kan: bool, robber: bool) -> Engine {
        let mut state = playing();
        state.config.play.kan_dora = timing;
        let kind = TileType::PIN_3;
        let mut melds = Vec::new();
        let concealed = if previous_kan {
            melds.push(ankan(TileType::WEST));
            "123m789s7z"
        } else {
            "123m456m789s7z"
        };
        melds.push(pon(kind));
        set_player(&mut state, Seat::SOUTH, player(concealed, melds, vec![]));
        if robber {
            set_player(
                &mut state,
                Seat::NORTH,
                player("123s456s789m12p77z", vec![], vec![]),
            );
        }
        set_wall(&mut state, 52, if previous_kan { 134 } else { 135 });
        restored(
            state,
            Seat::SOUTH,
            ActionTurn::AfterDraw {
                drawn_tile: tile(kind, 3),
                rinshan: previous_kan,
                rinshan_pao: previous_kan.then_some(Seat::WEST),
            },
        )
    }

    fn kakan(e: &mut Engine, index: usize) -> StepResult {
        act(
            e,
            Seat::SOUTH,
            Action::Kakan {
                tile: tile(TileType::PIN_3, 3),
                meld_index: index,
            },
        )
    }

    fn reveals(step: &StepResult) -> Vec<usize> {
        step.changes
            .iter()
            .enumerate()
            .filter_map(|(i, c)| matches!(c, GameChange::DoraIndicatorRevealed { .. }).then_some(i))
            .collect()
    }

    #[test]
    fn all_kan_dora_timings_and_delayed_rinshan_tsumo() {
        for (timing, before, after, at_win) in [
            (KanDora::Disabled, false, false, false),
            (KanDora::BeforeRinshan, true, false, false),
            (KanDora::AfterRinshan, false, true, false),
            (
                KanDora::DelayedOpen {
                    reveal_on_tsumo: false,
                    reveal_previous: KanRevealPoint::BeforeNextRinshan,
                },
                false,
                false,
                false,
            ),
            (
                KanDora::DelayedOpen {
                    reveal_on_tsumo: true,
                    reveal_previous: KanRevealPoint::BeforeNextRinshan,
                },
                false,
                false,
                true,
            ),
        ] {
            let mut e = kakan_engine(timing, false, false);
            let step = kakan(&mut e, 0);
            let draw = step
                .changes
                .iter()
                .position(|c| matches!(c, GameChange::TileDrawn { rinshan: true, .. }))
                .unwrap();
            let flip = reveals(&step);
            assert_eq!(flip.iter().any(|&i| i < draw), before);
            assert_eq!(flip.iter().any(|&i| i > draw), after);
            let step = act(&mut e, Seat::SOUTH, Action::Tsumo);
            assert_eq!(reveals(&step).len(), usize::from(at_win));
            let details = round_end(&step).1.agari.as_ref().unwrap();
            assert_eq!(
                details.winners[0].method,
                crate::algorithm::AgariMethod::Rinshan
            );
            let crate::algorithm::HanResult::Regular { dora, .. } = &details.winners[0].info.han
            else {
                panic!("expected regular hand")
            };
            assert_eq!(dora.omote, if before || after || at_win { 4 } else { 2 });
        }
    }

    #[test]
    fn previous_delayed_kan_and_robbed_second_kan() {
        for when in [
            KanRevealPoint::BeforeNextDeclaration,
            KanRevealPoint::BeforeNextRinshan,
        ] {
            let timing = KanDora::DelayedOpen {
                reveal_on_tsumo: true,
                reveal_previous: when,
            };
            let mut e = kakan_engine(timing, true, true);
            let step = kakan(&mut e, 1);
            let declared = step
                .changes
                .iter()
                .position(|c| matches!(c, GameChange::KanDeclared { .. }))
                .unwrap();
            let flip = reveals(&step);
            if when == KanRevealPoint::BeforeNextDeclaration {
                assert_eq!(flip.len(), 1);
                assert!(flip[0] < declared);
            } else {
                assert!(flip.is_empty());
            }
            assert_eq!(e.table().kan_count(), 1);
            let step = choose(&mut e, Seat::NORTH, Choice::Response(Response::Ron));
            assert!(matches!(
                round_end(&step).0,
                EndReason::Ron {
                    source_seat: Seat::SOUTH,
                    ..
                }
            ));
            assert!(!step.changes.iter().any(|c| matches!(
                c,
                GameChange::DoraIndicatorRevealed { .. }
                    | GameChange::KanEstablished { .. }
                    | GameChange::TileDrawn { .. }
            )));

            let mut e = kakan_engine(timing, true, false);
            let step = kakan(&mut e, 1);
            let draw = step
                .changes
                .iter()
                .position(|c| matches!(c, GameChange::TileDrawn { .. }))
                .unwrap();
            let established = step
                .changes
                .iter()
                .position(|c| matches!(c, GameChange::KanEstablished { .. }))
                .unwrap();
            let flip = reveals(&step);
            assert_eq!(flip.len(), 1);
            assert!(flip[0] < draw);
            assert_eq!(
                flip[0] > established,
                when == KanRevealPoint::BeforeNextRinshan
            );
            assert!(matches!(
                e.table().phase,
                Phase::Action(ActionPhase {
                    turn: ActionTurn::AfterDraw {
                        rinshan: true,
                        rinshan_pao: None,
                        ..
                    },
                    ..
                })
            ));
        }
    }

    #[test]
    fn fourth_riichi_deposit_depends_on_the_abort_reason() {
        for winds in [false, true] {
            let mut state = playing();
            state.config.play.abortive_draw.four_wind_discards = true;
            state.config.play.abortive_draw.four_riichi = true;
            let kind = if winds {
                TileType::EAST
            } else {
                TileType::PIN_1
            };
            for (index, seat) in [Seat::EAST, Seat::SOUTH, Seat::WEST]
                .into_iter()
                .enumerate()
            {
                let mut p = player("", vec![], vec![discarded(tile(kind, index as u8))]);
                p.riichi = RiichiState::Active {
                    declaration: 0,
                    kind: RiichiKind::Normal,
                    ippatsu: false,
                };
                set_player(&mut state, seat, p);
                state.points[seat] -= 1000;
            }
            state.riichi_sticks = RiichiSticks::new(3);
            set_player(
                &mut state,
                Seat::NORTH,
                player("123m456m789p123s7z", vec![], vec![]),
            );
            let drawn = tile(TileType::EAST, 3);
            let mut e = restored(state, Seat::NORTH, draw_turn(drawn));
            let points = e.state.points[Seat::NORTH];
            let step = act(&mut e, Seat::NORTH, Action::Riichi(drawn));
            let (reason, result) = round_end(&step);
            assert_eq!(
                reason,
                &EndReason::AbortiveDraw(if winds {
                    AbortReason::FourWindDiscards
                } else {
                    AbortReason::FourRiichi
                })
            );
            assert_eq!(
                result.riichi_sticks_after,
                RiichiSticks::new(if winds { 3 } else { 4 })
            );
            assert_eq!(
                result.points_after[Seat::NORTH],
                points - if winds { 0 } else { 1000 }
            );
            assert_eq!(
                step.changes
                    .iter()
                    .any(|c| matches!(c, GameChange::RiichiEstablished { .. })),
                !winds
            );
        }
    }

    #[test]
    fn three_claimants_lock_restore_and_resolve_under_both_rules() {
        for abort in [false, true] {
            let mut state = playing();
            state.config.play.ron = RonClaims::Multiple;
            state.config.play.abortive_draw.triple_ron = abort;
            let offered = tile(TileType::PIN_5, 3);
            set_player(
                &mut state,
                Seat::EAST,
                player("", vec![], vec![discarded(offered)]),
            );
            for (seat, notation) in [
                (Seat::SOUTH, "123m456m789m46p11z"),
                (Seat::WEST, "123s456s789s34p22z"),
                (Seat::NORTH, "111m222s777p67p33z"),
            ] {
                let mut p = player(
                    notation,
                    vec![],
                    vec![discarded(tile(TileType::NORTH, seat.index() as u8))],
                );
                p.riichi = RiichiState::Active {
                    declaration: 0,
                    kind: RiichiKind::Normal,
                    ippatsu: false,
                };
                set_player(&mut state, seat, p);
                state.points[seat] -= 1000;
            }
            state.riichi_sticks = RiichiSticks::new(3);
            let mut e = response_engine(
                state,
                ResponseSource::Discard {
                    seat: Seat::EAST,
                    discard_index: 0,
                    origin: DiscardOrigin::AfterCall,
                    pending_riichi: None,
                },
            );
            let wid = id(&e);
            assert_eq!(
                choose(&mut e, Seat::WEST, Choice::Response(Response::Ron)).status,
                SubmitStatus::Locked
            );
            let snapshot: GameState =
                serde_json::from_slice(&serde_json::to_vec(e.state()).unwrap()).unwrap();
            let mut e = Engine::from_state(snapshot).unwrap();
            assert!(e.options(wid, Seat::WEST).is_none());
            assert_reject(
                &mut e,
                GameMessage::Choose {
                    window_id: wid,
                    seat: Seat::WEST,
                    choice: Choice::Response(Response::Pass),
                },
                RejectReason::AlreadyLocked,
            );
            assert_eq!(
                choose(&mut e, Seat::NORTH, Choice::Response(Response::Ron)).status,
                SubmitStatus::Locked
            );
            let step = choose(&mut e, Seat::SOUTH, Choice::Response(Response::Ron));
            let ordered = [Seat::SOUTH, Seat::WEST, Seat::NORTH];
            let expected = if abort {
                EndReason::AbortiveDraw(AbortReason::TripleRon { claimants: ordered })
            } else {
                EndReason::Ron {
                    winners: ordered.to_vec(),
                    source_seat: Seat::EAST,
                }
            };
            assert_eq!(round_end(&step).0, &expected);
        }
    }

    #[test]
    fn direct_minkan_pao_expires_and_fourth_kan_must_itself_be_minkan() {
        for fourth_minkan in [false, true] {
            let mut state = playing();
            state.config.settlement.pao.suukantsu_minkan = true;
            state.config.settlement.pao.minkan_rinshan = true;
            let mut prior = vec![ankan(TileType::PIN_1), ankan(TileType::SOU_1)];
            if fourth_minkan {
                prior.push(ankan(TileType::WEST));
            } else {
                prior.push(pon(TileType::PIN_3));
            }
            let mut p = player("", prior, vec![]);
            let fourth = if fourth_minkan {
                tile(TileType::CHUN, 0)
            } else {
                tile(TileType::PIN_3, 3)
            };
            let kind = TileType::MAN_4;
            p.hand = Hand::new(vec![tile(kind, 0), tile(kind, 1), tile(kind, 2), fourth]).unwrap();
            set_player(&mut state, Seat::SOUTH, p);
            set_player(
                &mut state,
                Seat::EAST,
                player("", vec![], vec![discarded(tile(kind, 3))]),
            );
            let mut e = response_engine(
                state,
                ResponseSource::Discard {
                    seat: Seat::EAST,
                    discard_index: 0,
                    origin: DiscardOrigin::AfterCall,
                    pending_riichi: None,
                },
            );
            let step = choose(
                &mut e,
                Seat::SOUTH,
                Choice::Response(Response::Minkan {
                    tiles: [tile(kind, 0), tile(kind, 1), tile(kind, 2)],
                }),
            );
            assert_eq!(step.status, SubmitStatus::Accepted);
            assert!(matches!(
                e.table().phase,
                Phase::Action(ActionPhase {
                    turn: ActionTurn::AfterDraw {
                        rinshan_pao: Some(Seat::EAST),
                        ..
                    },
                    ..
                })
            ));
            if !fourth_minkan {
                let step = kakan(&mut e, 2);
                assert_eq!(step.status, SubmitStatus::Accepted);
                assert!(matches!(
                    e.table().phase,
                    Phase::Action(ActionPhase {
                        turn: ActionTurn::AfterDraw {
                            rinshan_pao: None,
                            ..
                        },
                        ..
                    })
                ));
            }
            assert_eq!(
                e.table().players[Seat::SOUTH].suukantsu_pao,
                fourth_minkan.then_some(Seat::EAST)
            );
            let step = act(&mut e, Seat::SOUTH, Action::Tsumo);
            let pao = &round_end(&step).1.agari.as_ref().unwrap().winners[0].pao;
            assert_eq!(
                pao.iter().any(|p| p.reason == PaoReason::Suukantsu),
                fourth_minkan
            );
            assert_eq!(
                pao.iter().any(|p| p.reason == PaoReason::MinkanRinshan),
                fourth_minkan
            );
        }
    }

    #[test]
    fn four_kans_only_abort_after_the_unclaimed_rinshan_discard() {
        for branch in 0..3 {
            let mut state = playing();
            state.config.play.abortive_draw.four_kans = true;
            state.config.play.kan_dora = KanDora::BeforeRinshan;
            let mut south = player("", vec![pon(TileType::PIN_3)], vec![]);
            let mut concealed = tiles("123m456m789s");
            concealed.push(tile(TileType::CHUN, 2));
            south.hand = Hand::new(concealed).unwrap();
            set_player(&mut state, Seat::SOUTH, south);
            let mut east = player(
                "",
                vec![
                    ankan(TileType::EAST),
                    ankan(TileType::SOUTH),
                    ankan(TileType::WEST),
                ],
                vec![],
            );
            if branch == 1 {
                let mut ready = tiles("456p");
                ready.push(tile(TileType::CHUN, 1));
                east.hand = Hand::new(ready).unwrap();
            }
            set_player(&mut state, Seat::EAST, east);
            let GameStage::InRound(round) = &mut state.stage else {
                unreachable!()
            };
            let RoundPlay::Playing {
                revealed_indicator_count,
                ..
            } = &mut round.play
            else {
                unreachable!()
            };
            *revealed_indicator_count = 4;
            set_wall(&mut state, 52, 132);
            let mut e = restored(state, Seat::SOUTH, draw_turn(tile(TileType::PIN_3, 3)));
            let step = kakan(&mut e, 0);
            assert!(step
                .changes
                .iter()
                .any(|c| matches!(c, GameChange::TileDrawn { rinshan: true, .. })));
            if branch == 0 {
                let step = act(&mut e, Seat::SOUTH, Action::Tsumo);
                assert_eq!(
                    round_end(&step).0,
                    &EndReason::Tsumo {
                        winner: Seat::SOUTH
                    }
                );
            } else {
                let step = act(
                    &mut e,
                    Seat::SOUTH,
                    Action::Discard(Tile::from_id(132).unwrap()),
                );
                if branch == 1 {
                    let step = choose(&mut e, Seat::EAST, Choice::Response(Response::Ron));
                    assert!(matches!(round_end(&step).0, EndReason::Ron { .. }));
                } else {
                    assert_eq!(
                        round_end(&step).0,
                        &EndReason::AbortiveDraw(AbortReason::FourKans)
                    );
                }
            }
        }
    }

    #[test]
    fn own_kan_establishment_precedes_ippatsu_furiten_reveal_and_draw() {
        for added in [false, true] {
            let mut state = playing();
            state.config.agari.ippatsu = true;
            state.config.play.kan_dora = KanDora::BeforeRinshan;
            let river = vec![discarded(tile(TileType::NORTH, 1))];
            let (p, action) = if added {
                let mut p = player("123m456m789s", vec![pon(TileType::PIN_3)], river);
                let fourth = tile(TileType::PIN_3, 3);
                p.hand.insert(fourth).unwrap();
                (
                    p,
                    Action::Kakan {
                        tile: fourth,
                        meld_index: 0,
                    },
                )
            } else {
                (
                    player("1111p123m456m789s", vec![], river),
                    Action::Ankan(TileType::PIN_1),
                )
            };
            set_player(&mut state, Seat::SOUTH, p);

            let mut west = player(
                "123m456s789p45s22z",
                vec![],
                vec![discarded(tile(TileType::WEST, 2))],
            );
            west.riichi = RiichiState::Active {
                kind: RiichiKind::Normal,
                ippatsu: true,
                declaration: 0,
            };
            set_player(&mut state, Seat::WEST, west);
            let mut engine = restored(state, Seat::SOUTH, draw_turn(tile(TileType::NORTH, 0)));
            let step = act(&mut engine, Seat::SOUTH, action);
            assert_eq!(step.status, SubmitStatus::Accepted);
            let events: Vec<_> = step
                .changes
                .iter()
                .filter_map(|change| match change {
                    GameChange::KanEstablished { .. } => Some("kan"),
                    GameChange::IppatsuEnded { seat: Seat::WEST } => Some("ippatsu"),
                    GameChange::FuritenChanged {
                        seat: Seat::SOUTH,
                        furiten,
                    } if furiten.discard => Some("furiten"),
                    GameChange::DoraIndicatorRevealed { .. } => Some("dora"),
                    GameChange::TileDrawn {
                        seat: Seat::SOUTH,
                        rinshan: true,
                        ..
                    } => Some("draw"),
                    _ => None,
                })
                .collect();
            assert_eq!(events, ["kan", "ippatsu", "furiten", "dora", "draw"]);
        }
    }

    #[test]
    fn riichi_establishment_can_reach_the_lowest_representable_balance() {
        let mut state = playing();
        state.config.play.riichi.min_points = None;
        state.points[Seat::EAST] = i32::MIN + 1000;
        state.riichi_sticks = RiichiSticks::new(u16::MAX - 1);
        set_player(
            &mut state,
            Seat::EAST,
            player("123m456m789p123s7z", vec![], vec![]),
        );
        let drawn = tile(TileType::NORTH, 1);
        let mut engine = restored(state, Seat::EAST, draw_turn(drawn));
        let step = act(&mut engine, Seat::EAST, Action::Riichi(drawn));
        assert_eq!(step.status, SubmitStatus::Accepted);
        assert_eq!(engine.state().points[Seat::EAST], i32::MIN);
        assert_eq!(engine.state().riichi_sticks, RiichiSticks::new(u16::MAX));
        assert_eq!(
            step.changes
                .iter()
                .filter(|c| matches!(c, GameChange::RiichiEstablished { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn disabled_ippatsu_never_emits_expiry_and_finished_rejects_messages() {
        let mut state = playing();
        state.config.agari.ippatsu = false;
        set_player(
            &mut state,
            Seat::EAST,
            player("123m456m789p123s7z", vec![], vec![]),
        );
        let drawn = tile(TileType::NORTH, 1);
        let mut e = restored(state, Seat::EAST, draw_turn(drawn));
        let step = act(&mut e, Seat::EAST, Action::Riichi(drawn));
        assert!(matches!(
            e.table().players[Seat::EAST].riichi,
            RiichiState::Active { ippatsu: false, .. }
        ));
        assert!(!step
            .changes
            .iter()
            .any(|c| matches!(c, GameChange::IppatsuEnded { .. })));

        let mut state = e.state().clone();
        let GameStage::InRound(round) = &mut state.stage else {
            unreachable!()
        };
        round.round_wind = TileType::SOUTH;
        round.kyoku = 4;
        state.config.length = GameLength::Hanchan;
        state.config.end.extend_one_wind = false;
        state.config.end.target_points = None;
        state.config.end.last_dealer.on_agari = crate::rules::DealerStop::Disabled;
        state.config.end.last_dealer.on_tenpai = crate::rules::DealerStop::Disabled;
        let p = player(
            "123m456m789p123s7z",
            vec![],
            vec![discarded(tile(TileType::NORTH, 2))],
        );
        set_player(&mut state, Seat::SOUTH, p);
        let mut e = restored(state, Seat::SOUTH, draw_turn(tile(TileType::CHUN, 3)));
        let step = act(&mut e, Seat::SOUTH, Action::Tsumo);
        assert!(matches!(
            step.changes.last(),
            Some(GameChange::GameEnded { .. })
        ));
        assert_eq!(e.next(), NextStep::Finished);
        assert_reject(
            &mut e,
            GameMessage::Wall {
                window_id: WindowId::new(42),
                wall: wall(0, 135),
            },
            RejectReason::Finished,
        );
    }

    #[test]
    fn ankan_temporary_furiten_triggers_only_when_kokushi_can_rob_ankan() {
        for kokushi_rob_ankan in [false, true] {
            let mut state = playing();
            state.config.agari.kokushi_rob_ankan = kokushi_rob_ankan;
            // 东家摸 1m#3 后暗杠 1m。
            set_player(
                &mut state,
                Seat::EAST,
                player("111m234p567p234s5s", vec![], vec![]),
            );
            // 南家常规听 1m（非国士）：任何规则下都抢不了暗杠，也不应进入同巡振听。
            set_player(
                &mut state,
                Seat::SOUTH,
                player("23m456p789p234s66s", vec![], vec![]),
            );
            // 西家国士听 1m（并立直）：仅在开启国士抢暗杠时可抢，见逃则进入同巡+立直振听。
            let mut west = player(
                "9m19p19s12345677z",
                vec![],
                vec![discarded(tile(TileType::PIN_5, 0))],
            );
            west.riichi = RiichiState::Active {
                kind: RiichiKind::Normal,
                ippatsu: false,
                declaration: 0,
            };
            set_player(&mut state, Seat::WEST, west);

            let mut e = restored(state, Seat::EAST, draw_turn(tile(TileType::MAN_1, 3)));
            let step = act(&mut e, Seat::EAST, Action::Ankan(TileType::MAN_1));
            assert_eq!(step.status, SubmitStatus::Accepted);
            if kokushi_rob_ankan {
                // 开启国士抢暗杠：西家得到响应窗，选择跳过后西家进入同巡与立直振听，南家不振听。
                assert!(
                    matches!(e.next(), NextStep::Choose { pending, .. } if pending[Seat::WEST] && !pending[Seat::SOUTH])
                );
                let step = choose(&mut e, Seat::WEST, Choice::Response(Response::Pass));
                assert_eq!(step.status, SubmitStatus::Accepted);
                assert!(e.table().players[Seat::WEST].furiten.temporary);
                assert!(e.table().players[Seat::WEST].furiten.riichi);
                assert!(!e.table().players[Seat::SOUTH].furiten.temporary);
            } else {
                // 关闭国士抢暗杠：无人进入响应窗，直接暗杠成立，南家与西家均不进入振听。
                assert!(step
                    .changes
                    .iter()
                    .any(|c| matches!(c, GameChange::KanEstablished { .. })));
                assert!(!e.table().players[Seat::WEST].furiten.temporary);
                assert!(!e.table().players[Seat::WEST].furiten.riichi);
                assert!(!e.table().players[Seat::SOUTH].furiten.temporary);
            }
        }
    }

    #[test]
    fn sanma_supports_four_kans_plus_four_kitas_using_all_eight_rinshan_tiles() {
        let mut state = playing_sanma();
        // 东家已有一人四杠（占 4 张岭上牌），仍持有 3 张北风，摸到第 4 张北风后可连续拔完 4 次北。
        let east_melds = vec![
            ankan(TileType::EAST),
            ankan(TileType::SOUTH),
            ankan(TileType::WEST),
            ankan(TileType::HAKU),
        ];
        set_player(&mut state, Seat::EAST, player("444z1m", east_melds, vec![]));
        let GameStage::InRound(round) = &mut state.stage else {
            unreachable!()
        };
        let RoundPlay::Playing {
            wall,
            revealed_indicator_count,
            ..
        } = &mut round.play
        else {
            unreachable!()
        };
        // 构造已消耗 4 张岭上牌（back = 103）的三麻牌山，并令剩余 4 张岭上牌为 2p/3p/4p/5p（非北，无重复）。
        let mut w = sanma_wall(39, 103);
        let mut wire = serde_json::to_value(&w).unwrap();
        let tiles_arr = wire["tiles"].as_array_mut().unwrap();
        // 确保 103..=100 处放非北且不与东家手牌/副露冲突的牌（使用 2p#0..=5p#0，索引为 40,44,48,52）。
        let wanted = [
            tile(TileType::PIN_2, 0).id(),
            tile(TileType::PIN_3, 0).id(),
            tile(TileType::PIN_4, 0).id(),
            tile(TileType::PIN_5, 0).id(),
        ];
        for (offset, id_val) in wanted.into_iter().enumerate() {
            let target_pos = 103 - offset;
            let cur_pos = tiles_arr
                .iter()
                .position(|v| v.as_u64() == Some(u64::from(id_val)))
                .unwrap();
            tiles_arr.swap(target_pos, cur_pos);
        }
        w = serde_json::from_value(wire).unwrap();
        *wall = w;
        *revealed_indicator_count = 5;

        let mut e = restored(state, Seat::EAST, draw_turn(tile(TileType::NORTH, 3)));
        assert_eq!(e.table().wall.rinshan_remaining(), 4);
        for copy in 0..4u8 {
            let n = tile(TileType::NORTH, copy);
            let step = act(&mut e, Seat::EAST, Action::Kita(n));
            assert_eq!(step.status, SubmitStatus::Accepted);
            assert!(step.changes.iter().any(|c| matches!(c, GameChange::KitaEstablished { seat: Seat::EAST, tile } if *tile == n)));
            assert!(step.changes.iter().any(|c| matches!(
                c,
                GameChange::TileDrawn {
                    seat: Seat::EAST,
                    rinshan: true,
                    ..
                }
            )));
        }
        assert_eq!(e.table().players[Seat::EAST].kita.len(), 4);
        assert_eq!(e.table().kan_count(), 4);
        assert_eq!(e.table().wall.rinshan_remaining(), 0);
    }

    #[test]
    fn discard_emits_delayed_dora_then_riichi_then_discard_and_end_reveals_hands() {
        // 1) 立直宣言必须在舍牌之前，延迟杠宝牌必须在舍牌之前（从而无需下游前瞻重排）。
        let mut state = playing();
        state.config.play.kan_dora = KanDora::DelayedOpen {
            reveal_on_tsumo: false,
            reveal_previous: KanRevealPoint::BeforeNextDeclaration,
        };
        set_player(
            &mut state,
            Seat::EAST,
            player("123m456m789p123s7z", vec![], vec![]),
        );
        let drawn = tile(TileType::NORTH, 1);
        let mut e = restored(state.clone(), Seat::EAST, draw_turn(drawn));
        let step = act(&mut e, Seat::EAST, Action::Riichi(drawn));
        let riichi_pos = step
            .changes
            .iter()
            .position(|c| matches!(c, GameChange::RiichiDeclared { .. }))
            .unwrap();
        let discard_pos = step
            .changes
            .iter()
            .position(|c| matches!(c, GameChange::TileDiscarded { .. }))
            .unwrap();
        assert!(riichi_pos < discard_pos);

        // 延迟杠宝牌：南家已有 1 组未翻杠宝牌的明杠，岭上摸牌后立直舍牌不可，改为普通舍牌，检查 DoraIndicatorRevealed < TileDiscarded。
        let mut state_kan = playing();
        state_kan.config.play.kan_dora = KanDora::DelayedOpen {
            reveal_on_tsumo: false,
            reveal_previous: KanRevealPoint::BeforeNextDeclaration,
        };
        let minkan = Meld::Minkan {
            tiles: [
                tile(TileType::EAST, 0),
                tile(TileType::EAST, 1),
                tile(TileType::EAST, 2),
            ],
            called: tile(TileType::EAST, 3),
            from: Seat::WEST,
        };
        set_player(
            &mut state_kan,
            Seat::SOUTH,
            player("123m456m789p1z", vec![minkan], vec![]),
        );
        let drawn = tile(TileType::CHUN, 0);
        let mut e = restored(
            state_kan,
            Seat::SOUTH,
            ActionTurn::AfterDraw {
                drawn_tile: drawn,
                rinshan: true,
                rinshan_pao: None,
            },
        );
        let step = act(&mut e, Seat::SOUTH, Action::Discard(drawn));
        let dora_pos = step
            .changes
            .iter()
            .position(|c| matches!(c, GameChange::DoraIndicatorRevealed { .. }))
            .unwrap();
        let discard_pos = step
            .changes
            .iter()
            .position(|c| matches!(c, GameChange::TileDiscarded { .. }))
            .unwrap();
        assert!(dora_pos < discard_pos);

        // 2) 九种九牌终局公开 14 张完整实体手牌（含刚摸到的第 14 张）。
        let mut state_9 = playing();
        set_player(
            &mut state_9,
            Seat::EAST,
            player("19m19p19s12z345m67p", vec![], vec![]),
        );
        let drawn_9 = tile(TileType::HAKU, 0);
        let mut e = restored(state_9, Seat::EAST, draw_turn(drawn_9));
        let step = act(&mut e, Seat::EAST, Action::KyuushuKyuuhai);
        let (_, res) = round_end(&step);
        let east_hand = res.revealed_hands[Seat::EAST]
            .as_ref()
            .expect("kyuushu reveals declarer hand");
        assert_eq!(east_hand.len(), 14);
        assert!(east_hand.contains(drawn_9));
        assert!(res.revealed_hands[Seat::SOUTH].is_none());

        // 3) 荒牌流局公开听牌家手牌，隐藏不听家手牌。
        let mut state_draw = playing();
        set_player(
            &mut state_draw,
            Seat::EAST,
            player("123m456m789p123s7z", vec![], vec![]),
        );
        set_player(
            &mut state_draw,
            Seat::SOUTH,
            player("19m19p19s246m246p1z", vec![], vec![]),
        );
        set_wall(&mut state_draw, 122, 135);
        let discard_tile = tile(TileType::NORTH, 2);
        let mut e = restored(state_draw, Seat::WEST, draw_turn(discard_tile));
        let step = act(&mut e, Seat::WEST, Action::Discard(discard_tile));
        let (reason, res) = round_end(&step);
        assert!(matches!(reason, EndReason::ExhaustiveDraw { .. }));
        assert!(res.revealed_hands[Seat::EAST].is_some());
        assert!(res.revealed_hands[Seat::SOUTH].is_none());
    }
}

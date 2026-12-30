//! Shared state transitions for native, seat-projected and observed input.
use super::*;
use crate::core::{Discard, Meld, MeldRef, TileSet};
use crate::engine::legality::forbidden_after_call;
use crate::engine::state::riichi_balances;
use crate::engine::{DiscardRef, EndReason, EndResult};
use crate::rules::FuritenEnd;

pub(super) struct RoundStart {
    pub round_wind: TileType,
    pub kyoku: u8,
    pub honba: u16,
    pub points: SeatMap<i32>,
    pub riichi_sticks: RiichiSticks,
    pub hands: SeatMap<(Option<Hand>, usize)>,
    pub initial_dora_indicator: Tile,
    pub dealer: Option<Seat>,
    pub turn: TrackedTurn,
}

impl TrackedPlayer {
    fn end_ippatsu(&mut self) {
        if let RiichiState::Active { ippatsu, .. } = &mut self.riichi {
            *ippatsu = false;
        }
    }
}

impl TrackedRound {
    fn interrupt_opening(&mut self) {
        self.opening_uninterrupted = false;
        for player in self.players.values_mut() {
            player.end_ippatsu();
        }
    }

    fn take_replacement_draw(&mut self, seat: Seat) -> Result<(), TrackerError> {
        if let (Some(tile), Some(hand)) = (self.pending_draw, &mut self.players[seat].hand) {
            hand.insert(tile)
                .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
        }
        self.pending_draw = None;
        Ok(())
    }

    fn await_replacement(&mut self, seat: Seat) {
        self.interrupt_opening();
        self.pending_rinshan_seat = Some(seat);
        self.rinshan_pao = None;
        self.turn = TrackedTurn::Start;
    }
}

impl EventTracker {
    // Calls, kan and settlement can change several players before a later
    // check fails. Keep the whole snapshot for these less frequent events.
    pub(super) fn track_event(
        &mut self,
        apply: impl FnOnce(&mut Self) -> Result<(), TrackerError>,
    ) -> Result<(), TrackerError> {
        let previous = self.clone();
        if let Err(error) = apply(self) {
            *self = previous;
            return Err(error);
        }
        Ok(())
    }

    // Before apply_tile_drawn finishes checking the wall, an adapter can
    // reserve a copy and infer missed wins. The draw itself is infallible
    // once it starts decrementing the wall counters.
    pub(super) fn track_draw(
        &mut self,
        apply: impl FnOnce(&mut Self) -> Result<(), TrackerError>,
    ) -> Result<(), TrackerError> {
        let pool = self.tile_pool.clone();
        let furiten = self
            .round
            .as_ref()
            .map(|round| SeatMap::from_fn(self.mode(), |seat| round.players[seat].furiten));
        if let Err(error) = apply(self) {
            self.tile_pool = pool;
            if let (Some(round), Some(states)) = (&mut self.round, furiten) {
                for (seat, player) in round.players.iter_mut() {
                    player.furiten = states[seat];
                }
            }
            return Err(error);
        }
        Ok(())
    }

    // Discards::push is the last fallible step. Until then only the actor's
    // concealed tiles and furiten, the declaration and the pool can change.
    // In particular, never copy a growing river for each discard.
    pub(super) fn track_discard(
        &mut self,
        seat: Seat,
        apply: impl FnOnce(&mut Self) -> Result<(), TrackerError>,
    ) -> Result<(), TrackerError> {
        let Some(round) = &self.round else {
            return self.track_event(apply);
        };
        let player = round
            .players
            .get(seat)
            .ok_or(TrackerError::InvalidSeat(seat))?;
        let pool = self.tile_pool.clone();
        let pending = round.pending_riichi_declaration;
        // A Hand contains distinct physical tiles. Save its small slice on
        // the stack and allocate a replacement only when rolling back.
        let mut saved_hand =
            [Tile::from_id(0).expect("first tile"); TileSet::FourPlayer.tile_count()];
        let hand_len = player.hand.as_ref().map(|hand| {
            saved_hand[..hand.len()].copy_from_slice(hand.tiles());
            hand.len()
        });
        let partial = player.partial.clone();
        let count = player.concealed_count;
        let furiten = player.furiten;
        if let Err(error) = apply(self) {
            self.tile_pool = pool;
            let round = self.round.as_mut().expect("discard keeps the round active");
            round.pending_riichi_declaration = pending;
            let player = &mut round.players[seat];
            player.hand = hand_len.map(|len| {
                Hand::new(saved_hand[..len].to_vec()).expect("snapshot of a validated hand")
            });
            player.partial = partial;
            player.concealed_count = count;
            player.furiten = furiten;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn apply_response_locked(
        &mut self,
        window_id: WindowId,
        seat: Seat,
        response: &Response,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        if self.observer.is_some_and(|obs| obs != seat) {
            return Ok(());
        }
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        round.locks[seat] = Some((window_id, response.clone()));
        Ok(())
    }

    pub(super) fn start_round(&mut self, start: RoundStart) -> Result<(), TrackerError> {
        let RoundStart {
            round_wind,
            kyoku,
            honba,
            points,
            riichi_sticks,
            hands,
            initial_dora_indicator,
            dealer,
            turn,
        } = start;
        let mode = self.mode();
        if points.mode() != mode || hands.mode() != mode {
            return Err(TrackerError::InconsistentState(
                "round start mode mismatch".into(),
            ));
        }
        let dealer = match dealer {
            Some(seat) => seat,
            None => kyoku
                .checked_sub(1)
                .and_then(|i| Seat::from_index_in(usize::from(i), mode))
                .ok_or_else(|| TrackerError::InconsistentState(format!("invalid kyoku {kyoku}")))?,
        };

        let mut pool = TileCopyPool::new(mode.tile_set(), self.config.agari.aka_dora);
        pool.mark_physical(initial_dora_indicator)?;
        if let TrackedTurn::AfterDraw {
            drawn_tile: Some(tile),
            ..
        } = turn
        {
            pool.mark_physical(tile)?;
        }
        for (hand, _) in hands.values() {
            if let Some(hand) = hand {
                for &tile in hand.tiles() {
                    pool.mark_physical(tile)?;
                }
            }
        }
        let players = hands.map(|(hand, concealed_count)| TrackedPlayer {
            partial: Vec::new(),
            hand,
            concealed_count,
            melds: Melds::default(),
            discards: Discards::default(),
            kita: KitaTiles::default(),
            riichi: RiichiState::None,
            furiten: FuritenState::default(),
        });
        let dealt: usize = players.values().map(|p| p.concealed_count).sum();
        let live_remaining = mode.initial_live_end().saturating_sub(dealt);
        self.tile_pool = pool;
        self.points = points;
        self.riichi_sticks = riichi_sticks;
        self.round = Some(TrackedRound {
            round_wind,
            kyoku,
            honba,
            dealer,
            players,
            settlement_started: false,
            missing_payment: false,
            dora_indicators: vec![initial_dora_indicator],
            live_remaining,
            rinshan_remaining: mode.rinshan_count(),
            turn,
            opening_uninterrupted: true,
            submitted: SeatMap::filled(mode, false),
            locks: SeatMap::from_fn(mode, |_| None),
            pending_draw: None,
            pending_riichi_declaration: None,
            pending_rinshan_seat: None,
            rinshan_pao: None,
            suukantsu_pao: SeatMap::filled(mode, None),
            pre_commit_riichi: None,
        });
        Ok(())
    }

    pub(super) fn apply_dora_revealed(&mut self, indicator: Tile) -> Result<(), TrackerError> {
        self.tile_pool.mark_physical(indicator)?;
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        round.dora_indicators.push(indicator);
        Ok(())
    }

    pub(super) fn apply_tile_drawn(
        &mut self,
        seat: Seat,
        tile: Option<Tile>,
        rinshan: bool,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        if let Some(t) = tile {
            self.tile_pool.mark_physical(t)?;
        }
        let clear_on_draw = self.config.play.temporary_furiten_end == FuritenEnd::OwnDrawOrCall;
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        if round.live_remaining == 0 {
            return Err(TrackerError::InconsistentState(
                "live wall exhausted on draw".into(),
            ));
        }
        if rinshan {
            if round.rinshan_remaining == 0 {
                return Err(TrackerError::InconsistentState(
                    "rinshan exhausted on draw".into(),
                ));
            }
            round.rinshan_remaining -= 1;
        }
        round.live_remaining -= 1;
        round.pending_rinshan_seat = None;
        round.pre_commit_riichi = None;
        if !rinshan {
            round.rinshan_pao = None;
        }
        let player = &mut round.players[seat];
        player.concealed_count += 1;
        if clear_on_draw {
            player.furiten.temporary = false;
        }
        round.submitted = SeatMap::filled(round.players.mode(), false);
        round.locks = SeatMap::from_fn(round.players.mode(), |_| None);
        round.turn = TrackedTurn::AfterDraw {
            seat,
            drawn_tile: tile,
            rinshan,
        };
        Ok(())
    }

    pub(super) fn apply_riichi_declared(
        &mut self,
        seat: Seat,
        declaration: usize,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        round.pending_riichi_declaration = Some((seat, declaration));
        Ok(())
    }

    pub(super) fn apply_tile_discarded(
        &mut self,
        seat: Seat,
        discard_index: usize,
        discard: &Discard,
        observed: bool,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        self.tile_pool.mark_physical(discard.tile)?;
        let clear_on_discard = self.config.play.temporary_furiten_end == FuritenEnd::OwnDiscard;
        let policy = self.config.play.tenpai_tiles;
        let tile_set = self.mode().tile_set();

        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        let (drawn_tile, from_rinshan) = match round.turn {
            TrackedTurn::AfterDraw {
                seat: actor,
                drawn_tile,
                rinshan,
            } if actor == seat => (drawn_tile, rinshan),
            TrackedTurn::AfterCall { seat: actor, .. } if actor == seat => (None, false),
            _ => {
                return Err(TrackerError::InconsistentState(format!(
                    "discard by {seat:?} outside their turn"
                )));
            }
        };

        let pending_riichi = match round.pending_riichi_declaration {
            Some((declarer, decl_idx)) if declarer == seat && decl_idx == discard_index => {
                round.pending_riichi_declaration = None;
                Some(if round.opening_uninterrupted && discard_index == 0 {
                    RiichiKind::Double
                } else {
                    RiichiKind::Normal
                })
            }
            _ => None,
        };

        let player = &mut round.players[seat];
        if player.discards.as_slice().len() != discard_index {
            return Err(TrackerError::InconsistentState(format!(
                "discard index mismatch for {seat:?}"
            )));
        }
        if let Some(hand) = &mut player.hand {
            match drawn_tile {
                Some(drawn) if drawn == discard.tile => {}
                Some(drawn) => {
                    hand.remove(discard.tile).map_err(|_| {
                        TrackerError::InconsistentState(format!(
                            "discarded tile {} not in hand",
                            discard.tile.tile_type()
                        ))
                    })?;
                    hand.insert(drawn)
                        .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                }
                None => {
                    hand.remove(discard.tile).map_err(|_| {
                        TrackerError::InconsistentState(format!(
                            "discarded tile {} not in hand after call",
                            discard.tile.tile_type()
                        ))
                    })?;
                }
            }
        }
        player.concealed_count = player
            .concealed_count
            .checked_sub(1)
            .ok_or_else(|| TrackerError::InconsistentState("concealed count underflow".into()))?;
        // Validate a newly complete observed hand before committing the
        // discard. The furiten update still uses the pre-recovery hand.
        let recovered = if observed
            && player.hand.is_none()
            && !player.partial.is_empty()
            && player.concealed_count == player.partial.len()
        {
            Some(
                Hand::new(std::mem::take(&mut player.partial))
                    .map_err(|e| TrackerError::InconsistentState(e.to_string()))?,
            )
        } else {
            None
        };
        player
            .discards
            .push(*discard)
            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;

        // Commit point for track_discard. Nothing below can return an error.
        if clear_on_discard {
            player.furiten.temporary = false;
        }
        recompute_discard_furiten(player, policy, tile_set);
        if let Some(hand) = recovered {
            player.hand = Some(hand);
        }
        if observed {
            // Native and projected feeds send a separate IppatsuEnded event.
            player.end_ippatsu();
        }
        round.submitted = SeatMap::filled(round.players.mode(), false);
        round.locks = SeatMap::from_fn(round.players.mode(), |_| None);
        round.turn = TrackedTurn::OfferedDiscard {
            seat,
            discard_index,
            tile: discard.tile,
            pending_riichi,
            from_rinshan,
        };
        Ok(())
    }

    pub(super) fn apply_riichi_established(
        &mut self,
        seat: Seat,
        kind: RiichiKind,
        declaration: usize,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        let ippatsu = self.config.agari.ippatsu;
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        (self.points[seat], self.riichi_sticks) =
            riichi_balances(self.points[seat], self.riichi_sticks)
                .ok_or_else(|| TrackerError::InconsistentState("riichi balance overflow".into()))?;
        round.players[seat].riichi = RiichiState::Active {
            kind,
            ippatsu,
            declaration,
        };
        Ok(())
    }

    pub(super) fn apply_ippatsu_ended(&mut self, seat: Seat) -> Result<(), TrackerError> {
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        if let Some(player) = round.players.get_mut(seat) {
            player.end_ippatsu();
        }
        Ok(())
    }

    pub(super) fn apply_furiten_changed(
        &mut self,
        seat: Seat,
        furiten: FuritenState,
    ) -> Result<(), TrackerError> {
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        if self.observer.is_some_and(|obs| obs != seat) {
            return Ok(());
        }
        if let Some(player) = round.players.get_mut(seat) {
            player.furiten = furiten;
        }
        Ok(())
    }

    pub(super) fn apply_call_established(
        &mut self,
        seat: Seat,
        meld_index: usize,
        meld: &Meld,
        called_discard: DiscardRef,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) || !self.mode().contains_seat(called_discard.seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        for tile in meld.all_tiles() {
            self.tile_pool.mark_physical(tile)?;
        }
        let clear_on_call = self.config.play.temporary_furiten_end == FuritenEnd::OwnDrawOrCall;
        let kuikae = self.config.play.kuikae;
        let policy = self.config.play.tenpai_tiles;
        let tile_set = self.mode().tile_set();

        let (spent, called, response): (&[Tile], Tile, Response) = match meld {
            Meld::Chi { tiles, called, .. } => (tiles, *called, Response::Chi { tiles: *tiles }),
            Meld::Pon { tiles, called, .. } => (tiles, *called, Response::Pon { tiles: *tiles }),
            Meld::Minkan { tiles, called, .. } => {
                (tiles, *called, Response::Minkan { tiles: *tiles })
            }
            _ => {
                return Err(TrackerError::InconsistentState(
                    "called meld must be chi, pon, or minkan".into(),
                ));
            }
        };

        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        let caller = &mut round.players[seat];
        if caller.melds.len() != meld_index {
            return Err(TrackerError::InconsistentState(
                "non-contiguous meld index".into(),
            ));
        }
        if let Some(hand) = &mut caller.hand {
            for &tile in spent {
                hand.remove(tile).map_err(|_| {
                    TrackerError::InconsistentState(format!(
                        "called tile {} not in hand",
                        tile.tile_type()
                    ))
                })?;
            }
        }
        caller.concealed_count =
            caller
                .concealed_count
                .checked_sub(spent.len())
                .ok_or_else(|| {
                    TrackerError::InconsistentState("concealed count underflow on call".into())
                })?;
        caller
            .melds
            .push(meld.to_owned())
            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
        if clear_on_call {
            caller.furiten.temporary = false;
        }
        if meld.is_kan() {
            recompute_discard_furiten(caller, policy, tile_set);
        }

        round.players[called_discard.seat]
            .discards
            .mark_called(called_discard.discard_index, MeldRef { seat, meld_index })
            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;

        round.interrupt_opening();
        if meld.is_kan() {
            round.rinshan_pao = Some(called_discard.seat);
            if round.players[seat]
                .melds
                .as_slice()
                .iter()
                .filter(|meld| meld.is_kan())
                .count()
                == 4
            {
                round.suukantsu_pao[seat] = Some(called_discard.seat);
            }
            round.pending_rinshan_seat = Some(seat);
            round.turn = TrackedTurn::Start;
        } else {
            let forbidden = forbidden_after_call(kuikae, called, &response);
            round.turn = TrackedTurn::AfterCall { seat, forbidden };
        }
        Ok(())
    }

    // Preserve the draw separately until a kan/kita actually stands. A rob
    // must leave the declarer's concealed hand untouched.
    fn prepare_replacement(&mut self, seat: Seat) -> Result<&mut TrackedRound, TrackerError> {
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        round.pending_draw = match round.turn {
            TrackedTurn::AfterDraw {
                seat: actor,
                drawn_tile,
                ..
            } if actor == seat => drawn_tile,
            _ => {
                return Err(TrackerError::InconsistentState(
                    "replacement declaration outside draw turn".into(),
                ))
            }
        };
        Ok(round)
    }

    pub(super) fn apply_kan_declared(
        &mut self,
        seat: Seat,
        proposal: TrackedKan,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        match proposal {
            TrackedKan::Ankan { tiles } => {
                for t in tiles {
                    self.tile_pool.mark_physical(t)?;
                }
            }
            TrackedKan::Kakan { tile, .. } => {
                self.tile_pool.mark_physical(tile)?;
            }
        }
        let round = self.prepare_replacement(seat)?;
        round.turn = TrackedTurn::OfferedKan {
            seat,
            proposal,
            committed: false,
        };
        Ok(())
    }

    pub(super) fn commit_own_kan(
        &mut self,
        seat: Seat,
        meld_index: usize,
        meld: &Meld,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        let policy = self.config.play.tenpai_tiles;
        let tile_set = self.mode().tile_set();
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        round.take_replacement_draw(seat)?;
        let player = &mut round.players[seat];
        match meld {
            Meld::Ankan { tiles } => {
                if let Some(hand) = &mut player.hand {
                    for &t in tiles {
                        hand.remove(t)
                            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                    }
                }
                player.concealed_count =
                    player.concealed_count.checked_sub(4).ok_or_else(|| {
                        TrackerError::InconsistentState("concealed count underflow on ankan".into())
                    })?;
                if player.melds.len() != meld_index {
                    return Err(TrackerError::InconsistentState(
                        "ankan meld index mismatch".into(),
                    ));
                }
                player
                    .melds
                    .push(meld.to_owned())
                    .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
            }
            Meld::Kakan { added, .. } => {
                if let Some(hand) = &mut player.hand {
                    hand.remove(*added)
                        .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
                }
                player.concealed_count =
                    player.concealed_count.checked_sub(1).ok_or_else(|| {
                        TrackerError::InconsistentState("concealed count underflow on kakan".into())
                    })?;
                player
                    .melds
                    .upgrade_pon_to_kakan(meld_index, *added)
                    .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
            }
            _ => {
                return Err(TrackerError::InconsistentState(
                    "own kan must be ankan or kakan".into(),
                ));
            }
        }
        recompute_discard_furiten(player, policy, tile_set);
        round.await_replacement(seat);
        Ok(())
    }

    pub(super) fn apply_kita_declared(
        &mut self,
        seat: Seat,
        tile: Tile,
    ) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        self.tile_pool.mark_physical(tile)?;
        let round = self.prepare_replacement(seat)?;
        round.turn = TrackedTurn::OfferedKita {
            seat,
            tile,
            committed: false,
        };
        Ok(())
    }

    pub(super) fn commit_kita(&mut self, seat: Seat, tile: Tile) -> Result<(), TrackerError> {
        if !self.mode().contains_seat(seat) {
            return Err(TrackerError::InvalidSeat(seat));
        }
        let policy = self.config.play.tenpai_tiles;
        let tile_set = self.mode().tile_set();
        let round = self.round.as_mut().ok_or(TrackerError::NoActiveRound)?;
        round.take_replacement_draw(seat)?;
        let player = &mut round.players[seat];
        if let Some(hand) = &mut player.hand {
            hand.remove(tile)
                .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
        }
        player.concealed_count = player.concealed_count.checked_sub(1).ok_or_else(|| {
            TrackerError::InconsistentState("concealed count underflow on kita".into())
        })?;
        player
            .kita
            .push(tile)
            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?;
        recompute_discard_furiten(player, policy, tile_set);
        round.await_replacement(seat);
        Ok(())
    }

    pub(super) fn apply_round_ended(
        &mut self,
        _reason: &EndReason,
        result: &EndResult,
    ) -> Result<(), TrackerError> {
        let mode = self.mode();
        self.points = result.points_after;
        self.riichi_sticks = result.riichi_sticks_after;
        if let Some(round) = &mut self.round {
            for &seat in mode.seats() {
                if let Some(hand) = &result.revealed_hands[seat] {
                    for &tile in hand.tiles() {
                        self.tile_pool.mark_physical(tile)?;
                    }
                    round.players[seat].partial.clear();
                    round.players[seat].hand = Some(hand.clone());
                }
            }
            if let Some(details) = &result.agari {
                self.tile_pool.mark_physical(details.winning_tile)?;
                for &tile in &details.ura_indicators {
                    self.tile_pool.mark_physical(tile)?;
                }
            }
            round.turn = TrackedTurn::Ended;
        }
        Ok(())
    }
}

fn recompute_discard_furiten(
    player: &mut TrackedPlayer,
    policy: crate::rules::TenpaiTiles,
    tile_set: TileSet,
) {
    if let Some(view) = EventTracker::seat_view(player) {
        player.furiten.discard = view.discard_furiten(policy, tile_set);
    }
}

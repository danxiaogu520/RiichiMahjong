use crate::core::{
    Discard, DiscardKind, GameMode, Hand, KitaTiles, Meld, Melds, Seat, SeatMap, Tile, TileType,
    Wall,
};
use crate::engine::{
    AgariSource, Choice, DiscardRef, EndReason, EndResult, Engine, GameChange, GameMessage,
    KanProposal, NextStep, PointAccount, RoundContinuation, SubmitStatus, VisibleTiles, WindowId,
};

mod decision;
mod ledger;

use crate::algorithm::AgariMethod;
use crate::core::{Action, Response};
use crate::engine::AbortReason;
use crate::rules::{GameConfig, UraDora};

use super::types::Batch;
use super::{EngineLog, LogError, MessageId};
use decision::Resolution;

type Check<T> = Result<T, &'static str>;
type Position = (TileType, u8, u16);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayOutcome {
    pub engine: Engine,
    pub trailing_received: Option<(MessageId, GameMessage)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    Draw { seat: Seat, rinshan: bool },
    Discard { seat: Seat, drawn: Option<Tile> },
    Offered(DiscardRef),
    Kan { seat: Seat, proposal: KanProposal },
    Kita { seat: Seat, tile: Tile },
}

// Only the current offer can be claimed. The river length also identifies
// the declaration index and whether the first-discard abort is possible.
#[derive(Clone, Copy, Default)]
struct River {
    len: usize,
    last: Option<Tile>,
}

fn hand_tiles(hand: &Hand) -> VisibleTiles {
    let mut copies = VisibleTiles::new();
    for &tile in hand.tiles() {
        copies.mark(tile);
    }
    copies
}

struct Table {
    mode: GameMode,
    wall: Wall,
    // 在此归属表里，本巡摸牌暂计入持牌。Turn 单独保留实体以核对摸切。
    hands: SeatMap<VisibleTiles>,
    melds: SeatMap<Melds>,
    kita: SeatMap<KitaTiles>,
    rivers: SeatMap<River>,
    discarded: VisibleTiles,
    indicators: usize,
    riichi: SeatMap<bool>,
    ippatsu: SeatMap<bool>,
    declaration: Option<DiscardRef>,
    established_on_offer: bool,
    last_draw_rinshan: bool,
    locked: SeatMap<Option<Response>>,
    turn: Turn,
}

impl Table {
    fn start(
        mode: GameMode,
        wall: &Wall,
        hands: &SeatMap<Hand>,
        indicator: Tile,
        kyoku: u8,
    ) -> Check<Self> {
        if wall.mode() != mode || !wall.is_fresh() {
            return Err("round started with an incompatible or consumed wall");
        }
        if hands.mode() != mode {
            return Err("initial hands mode differs from game mode");
        }
        if wall.dora_indicator(0) != Some(indicator) {
            return Err("initial dora indicator differs from wall");
        }
        let dealer = kyoku
            .checked_sub(1)
            .and_then(|i| Seat::from_index_in(usize::from(i), mode))
            .ok_or("invalid kyoku")?;
        let mut wall = wall.clone();
        let mut dealt = [false; 136];
        let dealt_tiles = mode.player_count() * 13;
        for _ in 0..dealt_tiles {
            let tile = wall
                .draw_live()
                .expect("fresh validated wall has initial deal tiles");
            dealt[usize::from(tile.id())] = true;
        }
        let mut held = SeatMap::filled(mode, VisibleTiles::new());
        for (seat, hand) in hands.iter() {
            if hand.len() != 13 {
                return Err("initial hand must have thirteen physical tiles");
            }
            for &tile in hand.tiles() {
                if !std::mem::take(&mut dealt[usize::from(tile.id())]) {
                    return Err("initial hands duplicate a tile or use an undealt tile");
                }
                held[seat].mark(tile);
            }
        }
        Ok(Self {
            mode,
            wall,
            hands: held,
            melds: SeatMap::from_fn(mode, |_| Melds::default()),
            kita: SeatMap::from_fn(mode, |_| KitaTiles::default()),
            rivers: SeatMap::filled(mode, River::default()),
            discarded: VisibleTiles::new(),
            indicators: 1,
            riichi: SeatMap::filled(mode, false),
            ippatsu: SeatMap::filled(mode, false),
            declaration: None,
            established_on_offer: false,
            last_draw_rinshan: false,
            locked: SeatMap::from_fn(mode, |_| None),
            turn: Turn::Draw {
                seat: dealer,
                rinshan: false,
            },
        })
    }

    fn draw(&mut self, seat: Seat, tile: Tile, rinshan: bool, config: &GameConfig) -> Check<()> {
        let expected = match self.turn {
            Turn::Draw { seat, rinshan } => (seat, rinshan),
            Turn::Offered(reference) => {
                self.require_discharged_declaration()?;
                if self.resolution(config)? != Resolution::Continue {
                    return Err("draw skipped a locked claim or abortive draw");
                }
                (reference.seat.next_in(self.mode), false)
            }
            _ => return Err("draw while previous action is incomplete"),
        };
        if expected != (seat, rinshan) {
            return Err("unexpected drawing seat or draw source");
        }
        if self.wall.live_remaining() == 0 || (rinshan && self.wall.rinshan_remaining() == 0) {
            return Err("draw beyond the wall boundary");
        }
        let actual = if rinshan {
            self.wall
                .draw_rinshan()
                .expect("checked replacement capacity")
        } else {
            self.wall.draw_live().expect("checked live capacity")
        };
        if actual != tile {
            return Err("drawn physical tile differs from wall");
        }
        if self.hands[seat].contains(tile) {
            return Err("draw duplicates a held tile");
        }
        self.hands[seat].mark(tile);
        self.turn = Turn::Discard {
            seat,
            drawn: Some(tile),
        };
        self.clear_offer();
        self.last_draw_rinshan = rinshan;
        Ok(())
    }

    fn discard(
        &mut self,
        seat: Seat,
        index: usize,
        discard: &Discard,
        config: &GameConfig,
    ) -> Check<()> {
        let Turn::Discard { seat: actor, drawn } = self.turn else {
            return Err("discard outside turn");
        };
        if seat != actor {
            return Err("invalid discard actor, index, kind or initial called_by");
        }
        let dealt = config.agari.dealer_opening.deals_fourteen()
            && !self.last_draw_rinshan
            && self.wall.front() == self.mode.player_count() * 13 + 1;
        let kind = if drawn == Some(discard.tile) && !dealt {
            DiscardKind::Tsumogiri
        } else {
            DiscardKind::Tedashi
        };
        let river = &mut self.rivers[seat];
        if index != river.len || discard.kind != kind || discard.called_by.is_some() {
            return Err("invalid discard actor, index, kind or initial called_by");
        }
        if let Some(pending) = self.declaration {
            if pending
                != (DiscardRef {
                    seat,
                    discard_index: index,
                })
            {
                return Err("discard does not match preceding riichi declaration");
            }
        }
        self.hands[seat]
            .remove(discard.tile)
            .ok_or("discarded tile not held")?;
        if self.discarded.contains(discard.tile) {
            return Err("duplicate discard");
        }
        self.discarded.mark(discard.tile);
        river.len += 1;
        river.last = Some(discard.tile);
        self.turn = Turn::Offered(DiscardRef {
            seat,
            discard_index: index,
        });
        Ok(())
    }

    fn call(
        &mut self,
        seat: Seat,
        index: usize,
        meld: &Meld,
        reference: DiscardRef,
        config: &GameConfig,
    ) -> Check<()> {
        if !self.mode.contains_seat(seat) || !self.mode.contains_seat(reference.seat) {
            return Err("call references an inactive seat");
        }
        self.require_discharged_declaration()?;
        if self.riichi[seat] || self.wall.live_remaining() == 0 {
            return Err("open call after riichi or on the final discard");
        }
        if matches!(meld, Meld::Minkan { .. }) {
            self.require_kan_capacity()?;
        }
        let answer = match meld {
            Meld::Chi { tiles, .. } => Response::Chi { tiles: *tiles },
            Meld::Pon { tiles, .. } => Response::Pon { tiles: *tiles },
            Meld::Minkan { tiles, .. } => Response::Minkan { tiles: *tiles },
            _ => return Err("open call has the wrong meld kind"),
        };
        if self.resolution(config)? != Resolution::Call(seat, answer) {
            return Err("established call differs from the winning locked response");
        }
        let (spent, called, from): (&[Tile], Tile, Seat) = match meld {
            Meld::Chi {
                tiles,
                called,
                from,
                ..
            }
            | Meld::Pon {
                tiles,
                called,
                from,
                ..
            } => (tiles, *called, *from),
            Meld::Minkan {
                tiles,
                called,
                from,
                ..
            } => (tiles, *called, *from),
            _ => return Err("called discard attached to a concealed or added kan"),
        };
        if self.turn != Turn::Offered(reference) || reference.seat != from || seat == from {
            return Err("call does not refer to the currently offered discard");
        }
        if matches!(meld, Meld::Chi { .. })
            && (!self.mode.allows_chi() || seat != from.next_in(self.mode))
        {
            return Err("chi from wrong seat");
        }
        if self.rivers[from].last != Some(called) {
            return Err("called tile or prior owner differs");
        }
        if self.melds[seat].len() != index {
            return Err("new meld index is not append-only");
        }
        for &tile in spent {
            self.hands[seat]
                .remove(tile)
                .ok_or("caller did not hold contributed tile")?;
        }
        self.melds[seat]
            .push(meld.to_owned())
            .map_err(|_| "invalid meld list")?;
        // Appending to the checked meld slot and leaving Turn::Offered
        // permanently consumes both the meld index and this discard.
        self.turn = if meld.is_kan() {
            Turn::Draw {
                seat,
                rinshan: true,
            }
        } else {
            Turn::Discard { seat, drawn: None }
        };
        self.clear_offer();
        self.last_draw_rinshan = false;
        Ok(())
    }

    fn declare_kan(&mut self, seat: Seat, proposal: KanProposal) -> Check<()> {
        if !self.mode.contains_seat(seat) {
            return Err("kan declarer is inactive in this game mode");
        }
        self.require_kan_capacity()?;
        if self.riichi[seat] && matches!(proposal, KanProposal::Kakan { .. }) {
            return Err("kakan after riichi");
        }
        if !matches!(self.turn, Turn::Discard { seat: actor, drawn: Some(_) } if actor == seat) {
            return Err("kan declaration outside a draw action");
        }
        let hand = &self.hands[seat];
        match proposal {
            KanProposal::Ankan { tiles, offered } => {
                if !tiles.contains(&offered)
                    || tiles.iter().enumerate().any(|(i, &t)| {
                        t.tile_type() != offered.tile_type()
                            || tiles[..i].contains(&t)
                            || !hand.contains(t)
                    })
                {
                    return Err("invalid four physical tiles in ankan declaration");
                }
            }
            KanProposal::Kakan {
                tile,
                meld_index,
                pon_tiles,
                pon_called,
            } => {
                if !hand.contains(tile)
                    || !matches!(
                        self.melds[seat].as_slice().get(meld_index),
                        Some(Meld::Pon { tiles, called, .. })
                            if *tiles == pon_tiles && *called == pon_called && called.tile_type() == tile.tile_type()
                    )
                {
                    return Err("kakan declaration lacks the original pon or the added tile");
                }
            }
        }
        self.turn = Turn::Kan { seat, proposal };
        Ok(())
    }

    fn own_kan(&mut self, seat: Seat, index: usize, meld: &Meld, config: &GameConfig) -> Check<()> {
        let Turn::Kan {
            seat: actor,
            proposal,
        } = self.turn
        else {
            return Err("kan without declaration");
        };
        if self.resolution(config)? != Resolution::Continue {
            return Err("kan established despite a locked robbing claim");
        }
        if seat != actor {
            return Err("kan declarer changed");
        }
        let hand = &mut self.hands[seat];
        let melds = &mut self.melds[seat];
        match (proposal, meld) {
            (KanProposal::Ankan { tiles, .. }, Meld::Ankan { tiles: actual, .. })
                if melds.len() == index && &tiles == actual =>
            {
                for tile in tiles {
                    hand.remove(tile).ok_or("ankan tile not held")?;
                }
                melds
                    .push(meld.to_owned())
                    .map_err(|_| "invalid established ankan")?;
            }
            (
                KanProposal::Kakan {
                    tile, meld_index, ..
                },
                Meld::Kakan { .. },
            ) if meld_index == index => {
                hand.remove(tile).ok_or("added tile not held")?;
                melds
                    .upgrade_pon_to_kakan(index, tile)
                    .map_err(|_| "invalid pon upgrade")?;
                if &melds.as_slice()[index] != meld {
                    return Err("kakan changed original pon identity");
                }
            }
            _ => return Err("established kan differs from its declaration"),
        }
        self.turn = Turn::Draw {
            seat,
            rinshan: true,
        };
        self.clear_offer();
        Ok(())
    }

    fn declare_kita(&mut self, seat: Seat, tile: Tile, config: &GameConfig) -> Check<()> {
        if !self.mode.contains_seat(seat) {
            return Err("kita declarer is inactive in this game mode");
        }
        if !config.agari.kita {
            return Err("kita declared when kita is disabled");
        }
        self.require_kita_capacity()?;
        if tile.tile_type() != TileType::NORTH {
            return Err("kita tile must be north");
        }
        let Turn::Discard {
            seat: actor,
            drawn: Some(drawn),
        } = self.turn
        else {
            return Err("kita declaration outside a draw action");
        };
        if actor != seat {
            return Err("kita declaration outside a draw action");
        }
        if self.riichi[seat] && tile != drawn {
            return Err("kita of non-drawn tile after riichi");
        }
        if !self.hands[seat].contains(tile) {
            return Err("kita tile not held");
        }
        self.turn = Turn::Kita { seat, tile };
        Ok(())
    }

    fn commit_kita(&mut self, seat: Seat, tile: Tile, config: &GameConfig) -> Check<()> {
        let Turn::Kita {
            seat: actor,
            tile: declared,
        } = self.turn
        else {
            return Err("kita without declaration");
        };
        if self.resolution(config)? != Resolution::Continue {
            return Err("kita established despite a locked robbing claim");
        }
        if seat != actor || tile != declared {
            return Err("established kita differs from its declaration");
        }
        self.hands[seat].remove(tile).ok_or("kita tile not held")?;
        self.kita[seat]
            .push(tile)
            .map_err(|_| "invalid established kita")?;
        self.turn = Turn::Draw {
            seat,
            rinshan: true,
        };
        self.clear_offer();
        Ok(())
    }

    fn response_source(&self) -> Option<Seat> {
        match self.turn {
            Turn::Offered(d) => Some(d.seat),
            Turn::Kan { seat, .. } | Turn::Kita { seat, .. } => Some(seat),
            _ => None,
        }
    }

    fn change(
        &mut self,
        change: &GameChange,
        points: &mut SeatMap<i128>,
        pot: &mut i128,
        config: &GameConfig,
    ) -> Check<()> {
        match change {
            GameChange::DoraIndicatorRevealed { dora_indicator } => {
                let kans = self.kan_count();
                if self.indicators > kans
                    || self.wall.dora_indicator(self.indicators) != Some(*dora_indicator)
                {
                    return Err("extra or misplaced dora indicator");
                }
                self.indicators += 1;
            }
            GameChange::TileDrawn {
                seat,
                tile,
                rinshan,
            } => self.draw(*seat, *tile, *rinshan, config)?,
            GameChange::TileDiscarded {
                seat,
                discard_index,
                discard,
            } => self.discard(*seat, *discard_index, discard, config)?,
            GameChange::ResponseLocked { seat, response, .. } => {
                self.lock(*seat, response, config)?;
            }
            GameChange::RiichiDeclared { seat, declaration } => {
                let d = DiscardRef {
                    seat: *seat,
                    discard_index: *declaration,
                };
                let valid_turn = matches!(
                    self.turn,
                    Turn::Discard { seat: actor, drawn: Some(_) }
                        if actor == *seat && *declaration == self.rivers[*seat].len
                );
                if !valid_turn
                    || self.declaration.is_some()
                    || self.riichi[*seat]
                    || self.melds[*seat].as_slice().iter().any(Meld::is_open)
                {
                    return Err("riichi declaration does not identify a fresh declaration discard");
                }
                self.declaration = Some(d);
            }
            GameChange::RiichiEstablished {
                seat, declaration, ..
            } => {
                let d = DiscardRef {
                    seat: *seat,
                    discard_index: *declaration,
                };
                if self.declaration != Some(d)
                    || self.turn != Turn::Offered(d)
                    || self.riichi[*seat]
                    || self.melds[*seat].as_slice().iter().any(Meld::is_open)
                {
                    return Err("riichi established without an eligible declaration");
                }
                if matches!(
                    self.resolution(config)?,
                    Resolution::Ron(_) | Resolution::Abort(_)
                ) {
                    return Err("riichi deposit precedes a higher-priority terminal outcome");
                }
                let balance = points[*seat] - 1000;
                let deposited = *pot + 1000;
                if i32::try_from(balance).is_err() || u32::try_from(deposited).is_err() {
                    return Err("unrepresentable riichi deposit");
                }
                self.declaration = None;
                self.established_on_offer = true;
                self.riichi[*seat] = true;
                self.ippatsu[*seat] = config.agari.ippatsu;
                points[*seat] = balance;
                *pot = deposited;
            }
            GameChange::IppatsuEnded { seat } => {
                if !self.mode.contains_seat(*seat) || !std::mem::take(&mut self.ippatsu[*seat]) {
                    return Err("ippatsu ended without active ippatsu");
                }
            }
            GameChange::FuritenChanged { seat, .. } => {
                if !self.mode.contains_seat(*seat) {
                    return Err("furiten change for inactive seat");
                }
            }
            GameChange::ChiPonEstablished {
                seat,
                meld_index,
                meld,
                called_discard,
            } => {
                if !matches!(meld, Meld::Chi { .. } | Meld::Pon { .. }) {
                    return Err("expected chi or pon");
                }
                self.call(*seat, *meld_index, meld, *called_discard, config)?;
            }
            GameChange::KanDeclared { seat, proposal } => self.declare_kan(*seat, *proposal)?,
            GameChange::KanEstablished {
                seat,
                meld_index,
                meld,
                called_discard,
            } => {
                if !meld.is_kan() {
                    return Err("expected kan");
                }
                if let Some(reference) = called_discard {
                    self.call(*seat, *meld_index, meld, *reference, config)?;
                } else {
                    self.own_kan(*seat, *meld_index, meld, config)?;
                }
            }
            GameChange::KitaDeclared { seat, tile } => self.declare_kita(*seat, *tile, config)?,
            GameChange::KitaEstablished { seat, tile } => self.commit_kita(*seat, *tile, config)?,
            _ => return Err("unexpected round boundary inside table changes"),
        }
        Ok(())
    }

    fn check_revealed_hands(&self, reason: &EndReason, result: &EndResult) -> Check<()> {
        if result.revealed_hands.mode() != self.mode {
            return Err("revealed hands mode mismatch");
        }
        let mut expected = SeatMap::from_fn(self.mode, |_| None);
        match reason {
            EndReason::Tsumo { winner } => {
                let mut hand = self.hands[*winner];
                if let Some(agari) = &result.agari {
                    let _ = hand.remove(agari.winning_tile);
                }
                expected[*winner] = Some(hand);
            }
            EndReason::Ron { winners, .. } => {
                for &seat in winners {
                    expected[seat] = Some(self.hands[seat]);
                }
            }
            EndReason::ExhaustiveDraw { tenpai, .. } => {
                for &seat in self.mode.seats() {
                    if tenpai[seat] {
                        expected[seat] = Some(self.hands[seat]);
                    }
                }
            }
            EndReason::AbortiveDraw(AbortReason::KyuushuKyuuhai { seat }) => {
                expected[*seat] = Some(self.hands[*seat]);
            }
            EndReason::AbortiveDraw(AbortReason::FourRiichi) => {
                for &seat in self.mode.seats() {
                    expected[seat] = Some(self.hands[seat]);
                }
            }
            EndReason::AbortiveDraw(AbortReason::TripleRon { claimants }) => {
                for &seat in claimants {
                    expected[seat] = Some(self.hands[seat]);
                }
            }
            EndReason::AbortiveDraw(AbortReason::FourWindDiscards | AbortReason::FourKans) => {}
        }
        if result
            .revealed_hands
            .iter()
            .any(|(seat, hand)| hand.as_ref().map(hand_tiles) != expected[seat])
        {
            return Err("revealed hands differ from actual round hands");
        }
        Ok(())
    }

    fn check_end(&self, reason: &EndReason, result: &EndResult, config: &GameConfig) -> Check<()> {
        if self.declaration.is_some()
            && !matches!(
                reason,
                EndReason::Ron { .. }
                    | EndReason::AbortiveDraw(
                        AbortReason::TripleRon { .. }
                            | AbortReason::FourWindDiscards
                            | AbortReason::FourKans
                    )
            )
        {
            return Err("unresolved riichi declaration at round end");
        }
        self.check_revealed_hands(reason, result)?;
        let Some(agari) = &result.agari else {
            return match reason {
                EndReason::AbortiveDraw(AbortReason::KyuushuKyuuhai { seat })
                    if config.play.abortive_draw.kyuushu_kyuuhai
                        && matches!(self.turn, Turn::Discard { seat: actor, drawn: Some(_) } if actor == *seat) =>
                {
                    Ok(())
                }
                EndReason::AbortiveDraw(abort)
                    if self.resolution(config)? == Resolution::Abort(*abort) =>
                {
                    Ok(())
                }
                EndReason::ExhaustiveDraw {
                    tenpai,
                    nagashi_mangan,
                } if tenpai.mode() == self.mode
                    && nagashi_mangan.mode() == self.mode
                    && matches!(self.turn, Turn::Offered(_))
                    && self.wall.live_remaining() == 0
                    && self.resolution(config)? == Resolution::Continue =>
                {
                    Ok(())
                }
                _ => Err("round end differs from its action, claims, or wall boundary"),
            };
        };
        if agari
            .winners
            .iter()
            .any(|w| !self.mode.contains_seat(w.seat))
        {
            return Err("winner seat is inactive in this game mode");
        }
        let ura_limit = if agari.winners.iter().any(|w| self.riichi[w.seat]) {
            match config.agari.ura_dora {
                UraDora::Disabled => 0,
                UraDora::FirstIndicator => self.indicators.min(1),
                UraDora::AllRevealed => self.indicators,
            }
        } else {
            0
        };
        if agari.ura_indicators.len() > ura_limit
            || agari
                .ura_indicators
                .iter()
                .enumerate()
                .any(|(i, &t)| self.wall.ura_indicator(i) != Some(t))
        {
            return Err("invalid revealed ura prefix");
        }
        match reason {
            EndReason::Tsumo { winner } => {
                let [detail] = agari.winners.as_slice() else {
                    return Err("tsumo requires exactly one winner");
                };
                if self.turn
                    != (Turn::Discard {
                        seat: *winner,
                        drawn: Some(agari.winning_tile),
                    })
                    || agari.source != (AgariSource::Draw { seat: *winner })
                    || detail.seat != *winner
                    || !detail.method.is_tsumo()
                {
                    return Err("tsumo details differ from held draw or winner");
                }
                if let Some(tile) = detail.info.scoring_tile {
                    let dealt_tiles = self.mode.player_count() * 13;
                    if !config.agari.dealer_opening.deals_fourteen()
                        || detail.method != AgariMethod::FirstTsumo
                        || self.wall.front() != dealt_tiles + 1
                        || self.last_draw_rinshan
                        || tile == agari.winning_tile.tile_type()
                        || self.hands[*winner].count(tile) == 0
                    {
                        return Err(
                            "alternate scoring tile must come from the dealer's initial hand",
                        );
                    }
                }
            }
            EndReason::Ron {
                winners,
                source_seat,
            } => {
                if !matches!(self.resolution(config)?, Resolution::Ron(claims) if claims == *winners)
                    || !agari
                        .winners
                        .iter()
                        .map(|w| w.seat)
                        .eq(winners.iter().copied())
                    || agari
                        .winners
                        .iter()
                        .any(|w| w.method.is_tsumo() || w.info.scoring_tile.is_some())
                    || self.response_source() != Some(*source_seat)
                {
                    return Err("invalid ron winner or source order");
                }
                let (source, tile) = match self.turn {
                    Turn::Offered(d) => (
                        AgariSource::Discard(d),
                        self.rivers[d.seat].last.ok_or("missing called discard")?,
                    ),
                    Turn::Kan { seat, proposal } => {
                        let source = match proposal {
                            KanProposal::Ankan { .. } => AgariSource::Ankan { seat },
                            KanProposal::Kakan { meld_index, .. } => {
                                AgariSource::Kakan { seat, meld_index }
                            }
                        };
                        (source, proposal.offered_tile())
                    }
                    Turn::Kita { seat, tile } => (AgariSource::Kita { seat }, tile),
                    _ => return Err("ron without an offered tile"),
                };
                if agari.source != source || agari.winning_tile != tile {
                    return Err("ron does not reference the actual offered tile");
                }
            }
            _ => return Err("draw settlement contains agari details"),
        }
        Ok(())
    }
}

enum Stage {
    Await(Position),
    Playing(Box<Table>),
    Closing(RoundContinuation),
    Finished,
}

struct Audit<'a> {
    config: &'a GameConfig,
    stage: Stage,
    next: NextStep,
    points: SeatMap<i128>,
    pot: i128,
}

impl<'a> Audit<'a> {
    fn new(config: &'a GameConfig) -> Self {
        Self {
            config,
            stage: Stage::Await((TileType::EAST, 1, 0)),
            next: NextStep::AwaitWall {
                window_id: WindowId::new(1),
            },
            points: SeatMap::filled(config.mode, i128::from(config.starting_points)),
            pot: 0,
        }
    }

    fn settle(
        &mut self,
        reason: &EndReason,
        result: &EndResult,
        riichi: SeatMap<bool>,
    ) -> Check<()> {
        ledger::reconcile(self.points, self.pot, reason, result, riichi, self.config)?;
        self.points = result.points_after.map(i128::from);
        self.pot = i128::from(result.riichi_sticks_after.points());
        self.stage = Stage::Closing(result.continuation.clone());
        Ok(())
    }

    fn change(&mut self, change: &GameChange, wall: Option<&Wall>) -> Check<()> {
        match change {
            GameChange::RoundStarted {
                round_wind,
                kyoku,
                honba,
                points,
                riichi_sticks,
                initial_hands,
                initial_dora_indicator,
            } => {
                if !matches!(self.stage, Stage::Await(p) if p == (*round_wind, *kyoku, *honba))
                    || self.points != points.map(i128::from)
                    || self.pot != i128::from(riichi_sticks.points())
                {
                    return Err("round start position or balances do not follow preceding state");
                }
                let table = Table::start(
                    self.config.mode,
                    wall.ok_or("round start without matching wall input")?,
                    initial_hands,
                    *initial_dora_indicator,
                    *kyoku,
                )?;
                self.stage = Stage::Playing(Box::new(table));
            }
            GameChange::RoundEnded { reason, result } => {
                let Stage::Playing(table) = &self.stage else {
                    return Err("round ended outside a round");
                };
                table.check_end(reason, result, self.config)?;
                let riichi = table.riichi;
                self.settle(reason, result, riichi)?;
            }
            GameChange::RoundReady {
                round_wind,
                kyoku,
                honba,
            } => {
                let position = (*round_wind, *kyoku, *honba);
                if !matches!(&self.stage, Stage::Closing(RoundContinuation::NextRound {
                    round_wind: w, kyoku: k, honba: h,
                }) if (*w, *k, *h) == position)
                {
                    return Err("unexpected next round");
                }
                self.stage = Stage::Await(position);
            }
            GameChange::GameEnded { result } => {
                if !matches!(&self.stage, Stage::Closing(RoundContinuation::Finished(g)) if g.as_ref() == result)
                {
                    return Err("unexpected game result");
                }
                self.stage = Stage::Finished;
            }
            _ => {
                let Stage::Playing(table) = &mut self.stage else {
                    return Err("table change outside a round");
                };
                table.change(change, &mut self.points, &mut self.pot, self.config)?;
            }
        }
        Ok(())
    }

    fn batch(&mut self, batch: &Batch<'_>) -> Check<()> {
        if matches!(batch.status, SubmitStatus::Rejected(_)) {
            return if batch.changes.is_empty() && batch.next == &self.next {
                Ok(())
            } else {
                Err("rejected input changed the game or its request")
            };
        }

        decision::check_input(batch.message, batch.changes)?;
        let (old_id, wall, response) = match (&self.next, batch.message) {
            (
                NextStep::AwaitWall { window_id },
                GameMessage::Wall {
                    window_id: id,
                    wall,
                },
            ) if window_id == id => {
                if !matches!(batch.changes.first(), Some(GameChange::RoundStarted { .. })) {
                    return Err("accepted wall did not start a round");
                }
                (*id, Some(wall), None)
            }
            (
                NextStep::Choose { window_id, pending },
                GameMessage::Choose {
                    window_id: id,
                    seat,
                    choice,
                },
            ) if window_id == id && pending.get(*seat) == Some(&true) => {
                let Stage::Playing(table) = &self.stage else {
                    return Err("choice outside a round");
                };
                let response = match (table.turn, choice) {
                    (Turn::Discard { seat: actor, drawn }, Choice::Action(action))
                        if actor == *seat
                            && (drawn.is_some() || matches!(action, Action::Discard(_))) =>
                    {
                        None
                    }
                    (
                        Turn::Offered(_) | Turn::Kan { .. } | Turn::Kita { .. },
                        Choice::Response(r),
                    ) => Some((*seat, r)),
                    _ => return Err("accepted choice has wrong actor or phase"),
                };
                (*id, None, response)
            }
            _ => return Err("accepted input does not answer the current request"),
        };

        let locks = batch
            .changes
            .iter()
            .filter(|c| matches!(c, GameChange::ResponseLocked { .. }))
            .count();
        if let Some((seat, response)) = response {
            if locks != 1
                || !matches!(batch.changes.first(),
                Some(GameChange::ResponseLocked { window_id, seat: actor, response: r })
                    if *window_id == old_id && *actor == seat && r == response)
            {
                return Err("accepted response lacks its exact lock");
            }
        } else if locks != 0 {
            return Err("unexpected response lock");
        }

        if batch.status == &SubmitStatus::Locked {
            let (Some((seat, _)), NextStep::Choose { pending, .. }) = (response, &self.next) else {
                return Err("locked status without response");
            };
            let mut pending = *pending;
            pending[seat] = false;
            if batch.changes.len() != 1
                || !pending.values().any(|&v| v)
                || batch.next
                    != &(NextStep::Choose {
                        window_id: old_id,
                        pending,
                    })
            {
                return Err("locked status advanced the window or changed other pending seats");
            }
        } else {
            if batch.changes.is_empty() {
                return Err("accepted input produced no changes");
            }
            match batch.next {
                NextStep::Choose { window_id, .. } | NextStep::AwaitWall { window_id }
                    if *window_id <= old_id =>
                {
                    return Err("completed window id was reused")
                }
                _ => {}
            }
        }

        for (i, change) in batch.changes.iter().enumerate() {
            self.change(change, if i == 0 { wall } else { None })?;
        }
        match (&self.stage, batch.next) {
            (Stage::Await(_), NextStep::AwaitWall { .. })
            | (Stage::Finished, NextStep::Finished) => {}
            (Stage::Playing(table), NextStep::Choose { pending, .. })
                if pending.mode() == self.config.mode && pending.values().any(|&v| v) =>
            {
                match table.turn {
                    Turn::Discard { seat, .. }
                        if *pending == SeatMap::from_fn(self.config.mode, |s| s == seat) => {}
                    Turn::Offered(_) | Turn::Kan { .. } | Turn::Kita { .. }
                        if !table.established_on_offer
                            && (response.is_none() || batch.status == &SubmitStatus::Locked)
                            && table.response_source().is_some_and(|s| !pending[s])
                            && self
                                .config
                                .mode
                                .seats()
                                .iter()
                                .all(|&s| !pending[s] || table.locked[s].is_none()) => {}
                    _ => return Err("pending seats do not match the recorded turn"),
                }
            }
            _ => return Err("processing stopped outside the recorded waiting point"),
        }
        self.next = batch.next.clone();
        Ok(())
    }
}

impl EngineLog {
    fn audit(&self, complete: bool) -> Result<(), LogError> {
        self.config
            .validate()
            .map_err(|e| LogError::invalid(None, e.to_string()))?;
        let mut audit = Audit::new(&self.config);
        let tail = self.walk(|batch| {
            audit
                .batch(&batch)
                .map_err(|e| LogError::invalid(Some(batch.id), e))
        })?;
        if complete {
            if let Some((id, _)) = tail {
                return Err(LogError::invalid(
                    Some(id),
                    "archive has an unprocessed receipt",
                ));
            }
            if !matches!(audit.stage, Stage::Finished) {
                return Err(LogError::invalid(None, "archive has no confirmed game end"));
            }
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), LogError> {
        self.audit(false)
    }

    pub fn validate_complete(&self) -> Result<(), LogError> {
        self.audit(true)
    }

    pub fn verify_replay(&self) -> Result<ReplayOutcome, LogError> {
        let mut engine =
            Engine::new(self.config.clone()).map_err(|e| LogError::invalid(None, e.to_string()))?;
        let mut audit = Audit::new(&self.config);
        let mut changes = Vec::new();
        let tail = self.walk(|batch| {
            let status = engine.submit_into(batch.message.clone(), &mut changes);
            let field = if &status != batch.status {
                Some("status")
            } else if changes.as_slice() != batch.changes {
                Some("changes")
            } else if &engine.next() != batch.next {
                Some("next")
            } else {
                None
            };
            if let Some(field) = field {
                return Err(LogError::ReplayMismatch {
                    message_id: batch.id,
                    field,
                });
            }
            audit
                .batch(&batch)
                .map_err(|e| LogError::invalid(Some(batch.id), e))
        })?;
        Ok(ReplayOutcome {
            engine,
            trailing_received: tail.map(|(id, message)| (id, message.clone())),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{DealerOpening, GameLength};
    use crate::trace::test_support::*;
    use crate::trace::{decode_json, decode_jsonl, encode_json, encode_jsonl, LogEntry};

    #[test]
    fn engine_replays_a_complete_game_to_the_end() {
        let record = complete(true, false, true);
        record.validate_complete().unwrap();
        assert_eq!(
            record.verify_replay().unwrap().engine.next(),
            NextStep::Finished
        );
    }

    #[test]
    fn tenhou_replay_preserves_the_draw_and_the_configured_scoring_tile() {
        let draw = TileType::PIN_1.with_copy(2).unwrap();
        for (policy, scoring_tile, payment) in [
            (DealerOpening::FourteenTiles, Some(TileType::WEST), 48_000),
            (DealerOpening::ActualDraw, None, 32_000),
        ] {
            let mut config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
            config.agari.dealer_opening = policy;
            let mut record = EngineLog::new(config.clone());
            let mut engine = Engine::new(config).unwrap();
            let window_id = id(&engine);
            send_accepted(
                &mut record,
                &mut engine,
                GameMessage::Wall {
                    window_id,
                    wall: arranged_wall(&[(Seat::EAST, "11999p999s33777z")], draw),
                },
            );
            let window_id = id(&engine);
            let step = send(
                &mut record,
                &mut engine,
                GameMessage::Choose {
                    window_id,
                    seat: Seat::EAST,
                    choice: Choice::Action(Action::Tsumo),
                },
            );
            let result = step
                .changes
                .iter()
                .find_map(|change| match change {
                    GameChange::RoundEnded { result, .. } => Some(result),
                    _ => None,
                })
                .expect("tenhou ends the round");
            let details = result.agari.as_ref().unwrap();
            assert_eq!(details.winning_tile, draw);
            assert_eq!(details.winners[0].info.scoring_tile, scoring_tile);
            assert_eq!(
                result.points_after,
                SeatMap::from([
                    25_000 + 3 * payment,
                    25_000 - payment,
                    25_000 - payment,
                    25_000 - payment
                ])
            );

            let json = encode_json(&record).unwrap();
            let value = serde_json::from_str::<serde_json::Value>(&json).unwrap();
            assert_eq!(
                value["config"]["agari"]["dealer_opening"],
                serde_json::to_value(policy).unwrap()
            );
            let mut info = serde_json::to_value(&details.winners[0].info).unwrap();
            assert_eq!(
                info.get("scoring_tile"),
                Some(&serde_json::to_value(scoring_tile).unwrap())
            );
            info.as_object_mut().unwrap().remove("scoring_tile");
            assert!(serde_json::from_value::<crate::algorithm::AgariInfo>(info).is_err());
            for restored in [
                decode_json(json).unwrap(),
                decode_jsonl(encode_jsonl(&record).unwrap()).unwrap(),
            ] {
                assert_eq!(restored, record);
                assert_eq!(
                    restored.fingerprint().unwrap(),
                    record.fingerprint().unwrap()
                );
                assert_eq!(
                    restored.verify_replay().unwrap().engine.state(),
                    engine.state()
                );
            }
        }
    }

    #[test]
    fn partial_window_and_received_only_tail_recover_independently() {
        let (mut record, mut engine) = opened(rules());
        let choice = pon(&engine);
        let step = answer(&mut record, &mut engine, Seat::SOUTH, choice);
        assert_eq!(step.status, SubmitStatus::Locked);
        let window_id = id(&engine);
        let message = GameMessage::Choose {
            window_id,
            seat: Seat::WEST,
            choice: Choice::Response(Response::Ron),
        };
        let message_id = MessageId::new(4);
        record.events.push(LogEntry::MessageReceived {
            message_id,
            message: message.clone(),
        });

        record.validate().unwrap();
        assert!(record.validate_complete().is_err());
        let recovered = record.verify_replay().unwrap();
        assert_eq!(recovered.engine.state(), engine.state());
        assert_eq!(
            recovered.trailing_received,
            Some((message_id, message.clone()))
        );
        assert!(recovered.engine.options(window_id, Seat::SOUTH).is_none());
        assert!(recovered.engine.options(window_id, Seat::WEST).is_some());
        let mut resumed = recovered.engine;
        assert_eq!(resumed.submit(message.clone()), engine.submit(message));
    }

    fn offered_table() -> Table {
        let (record, _) = opened(rules());
        let mut audit = Audit::new(&record.config);
        record
            .walk(|batch| {
                audit
                    .batch(&batch)
                    .map_err(|detail| LogError::invalid(Some(batch.id), detail))
            })
            .unwrap();
        let Stage::Playing(table) = audit.stage else {
            unreachable!()
        };
        *table
    }

    fn assert_invalid_at(record: &EngineLog, number: u64) {
        assert!(matches!(record.validate(), Err(LogError::InvalidLog {
            message_id: Some(id), ..
        }) if id.raw() == number));
    }

    #[test]
    fn four_winds_requires_exactly_one_matching_discard_from_each_seat() {
        let mut table = offered_table();
        let mut config = rules();
        config.play.abortive_draw.four_wind_discards = true;
        table.rivers = SeatMap::from_fn(table.mode, |seat| River {
            len: 1,
            last: TileType::EAST.with_copy(seat.index() as u8),
        });
        assert_eq!(
            table.resolution(&config),
            Ok(Resolution::Abort(AbortReason::FourWindDiscards))
        );
        table.rivers[Seat::SOUTH].len = 2;
        assert_eq!(table.resolution(&config), Ok(Resolution::Continue));
        table.rivers[Seat::SOUTH].len = 1;
        table.rivers[Seat::SOUTH].last = TileType::WEST.with_copy(1);
        assert_eq!(table.resolution(&config), Ok(Resolution::Continue));
        table.rivers[Seat::SOUTH] = River::default();
        assert_eq!(table.resolution(&config), Ok(Resolution::Continue));
    }

    #[test]
    fn revealed_hands_require_the_same_physical_copies() {
        let mut record = complete(false, false, true);
        record.validate_complete().unwrap();
        let (id, hand) = record
            .events
            .iter_mut()
            .find_map(|entry| {
                let LogEntry::MessageProcessed {
                    message_id,
                    changes,
                    ..
                } = entry
                else {
                    return None;
                };
                changes.iter_mut().find_map(|change| {
                    let GameChange::RoundEnded { result, .. } = change else {
                        return None;
                    };
                    let hand = result.revealed_hands.values_mut().flatten().next()?;
                    Some((*message_id, hand))
                })
            })
            .unwrap();
        let (held, other) = hand
            .tiles()
            .iter()
            .find_map(|&tile| {
                let other = (0..4)
                    .filter_map(|copy| tile.tile_type().with_copy(copy))
                    .find(|&copy| !hand.contains(copy))?;
                Some((tile, other))
            })
            .unwrap();
        hand.remove(held).unwrap();
        hand.insert(other).unwrap();
        assert_invalid_at(&record, id.raw());
        assert_eq!(
            record.seat_history(Seat::EAST).unwrap_err(),
            record.validate().unwrap_err()
        );
    }

    #[test]
    fn wall_and_action_batches_have_exactly_one_external_decision() {
        let (base, _) = opened(rules());
        let LogEntry::MessageProcessed {
            changes: discard_batch,
            next: after_discard,
            ..
        } = &base.events[3]
        else {
            unreachable!()
        };
        let mut forged = base.clone();
        forged.events.truncate(2);
        let LogEntry::MessageProcessed { changes, next, .. } = &mut forged.events[1] else {
            unreachable!()
        };
        changes.extend_from_slice(discard_batch);
        *next = after_discard.clone();
        assert_invalid_at(&forged, 1);

        let tile = first_draw(&base);
        for action in [
            Action::Discard(Tile::from_id((tile.id() + 1) % 136).unwrap()),
            Action::Riichi(tile),
            Action::Tsumo,
            Action::KyuushuKyuuhai,
            Action::Ankan(tile.tile_type()),
            Action::Kakan {
                tile,
                meld_index: 0,
            },
            Action::Kita(TileType::NORTH.with_copy(0).unwrap()),
        ] {
            let mut forged = base.clone();
            let LogEntry::MessageReceived {
                message: GameMessage::Choose { choice, .. },
                ..
            } = &mut forged.events[2]
            else {
                unreachable!()
            };
            *choice = Choice::Action(action);
            assert_invalid_at(&forged, 2);
        }

        let mut config = rules();
        config.agari.kokushi_rob_ankan = false;
        let mut engine = Engine::new(config.clone()).unwrap();
        let mut record = EngineLog::new(config);
        let wall = serde_json::from_value(serde_json::json!({
            "tiles": (0u8..136).collect::<Vec<_>>(), "front": 0, "back": 135
        }))
        .unwrap();
        let window_id = id(&engine);
        send_accepted(
            &mut record,
            &mut engine,
            GameMessage::Wall { window_id, wall },
        );
        let window_id = id(&engine);
        let step = send(
            &mut record,
            &mut engine,
            GameMessage::Choose {
                window_id,
                seat: Seat::EAST,
                choice: Choice::Action(Action::Ankan(TileType::MAN_1)),
            },
        );
        assert!(step
            .changes
            .iter()
            .any(|c| matches!(c, GameChange::KanEstablished { .. })));
        assert!(step
            .changes
            .iter()
            .any(|c| matches!(c, GameChange::TileDrawn { rinshan: true, .. })));
        record.validate().unwrap();

        let window_id = id(&engine);
        let Some(crate::engine::ChoiceOptions::Actions(choices)) =
            engine.options(window_id, Seat::EAST)
        else {
            unreachable!()
        };
        let discard = choices
            .iter()
            .find(|a| matches!(a, Action::Discard(_)))
            .unwrap()
            .to_owned();
        let extra = engine.submit(GameMessage::Choose {
            window_id,
            seat: Seat::EAST,
            choice: Choice::Action(discard),
        });
        let LogEntry::MessageProcessed { changes, next, .. } = &mut record.events[3] else {
            unreachable!()
        };
        changes.extend(extra.changes);
        *next = extra.next;
        assert_invalid_at(&record, 2);
    }

    #[test]
    fn ron_outcomes_use_the_actual_locked_claims_in_source_order() {
        use crate::rules::RonClaims;
        let mut table = offered_table();
        let mut config = rules();
        for seat in [Seat::NORTH, Seat::WEST, Seat::SOUTH] {
            table.lock(seat, &Response::Ron, &config).unwrap();
        }
        assert!(table.lock(Seat::WEST, &Response::Pass, &config).is_err());
        config.play.abortive_draw.triple_ron = false;
        config.play.ron = RonClaims::HeadBump;
        assert_eq!(
            table.resolution(&config).unwrap(),
            Resolution::Ron(vec![Seat::SOUTH])
        );
        config.play.ron = RonClaims::Multiple;
        let seats = [Seat::SOUTH, Seat::WEST, Seat::NORTH];
        assert_eq!(
            table.resolution(&config).unwrap(),
            Resolution::Ron(seats.to_vec())
        );
        config.play.abortive_draw.triple_ron = true;
        assert_eq!(
            table.resolution(&config).unwrap(),
            Resolution::Abort(AbortReason::TripleRon { claimants: seats })
        );

        let mut forged = complete(false, true, false);
        for event in &mut forged.events {
            match event {
                LogEntry::MessageReceived {
                    message:
                        GameMessage::Choose {
                            seat: Seat::WEST,
                            choice: Choice::Response(r),
                            ..
                        },
                    ..
                } => *r = Response::Pass,
                LogEntry::MessageProcessed { changes, .. } => {
                    for c in changes {
                        if let GameChange::ResponseLocked {
                            seat: Seat::WEST,
                            response,
                            ..
                        } = c
                        {
                            *response = Response::Pass;
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(matches!(
            forged.validate_complete(),
            Err(LogError::InvalidLog {
                message_id: Some(_),
                ..
            })
        ));
    }

    #[test]
    fn established_pon_requires_the_exact_locked_tiles() {
        let (mut record, mut engine) = opened(rules());
        let choice = pon(&engine);
        let old = id(&engine);
        let _ = answer(&mut record, &mut engine, Seat::SOUTH, choice);
        let _ = answer(&mut record, &mut engine, Seat::WEST, Response::Pass);
        if matches!(engine.next(), NextStep::Choose { window_id, .. } if window_id == old) {
            let _ = answer(&mut record, &mut engine, Seat::NORTH, Response::Pass);
        }
        record.validate().unwrap();
        for pass in [false, true] {
            let mut forged = record.clone();
            for event in &mut forged.events {
                let choice = match event {
                    LogEntry::MessageReceived {
                        message:
                            GameMessage::Choose {
                                seat: Seat::SOUTH,
                                choice: Choice::Response(r),
                                ..
                            },
                        ..
                    } => Some(r),
                    LogEntry::MessageProcessed { changes, .. } => {
                        changes.iter_mut().find_map(|c| {
                            if let GameChange::ResponseLocked {
                                seat: Seat::SOUTH,
                                response,
                                ..
                            } = c
                            {
                                Some(response)
                            } else {
                                None
                            }
                        })
                    }
                    _ => None,
                };
                if let Some(r @ Response::Pon { .. }) = choice {
                    if pass {
                        *r = Response::Pass;
                    } else if let Response::Pon { tiles } = r {
                        tiles[1] = tiles[0];
                    }
                }
            }
            assert!(forged.validate().is_err());
        }
    }

    #[test]
    fn pending_riichi_must_be_paid_or_cancelled_by_the_offered_tile() {
        let config = rules();
        let mut table = offered_table();
        let Turn::Offered(d) = table.turn else {
            unreachable!()
        };
        let mut points = SeatMap::filled(GameMode::FourPlayer, 25_000);
        let mut pot = 0;
        let declare = GameChange::RiichiDeclared {
            seat: d.seat,
            declaration: d.discard_index,
        };
        let establish = GameChange::RiichiEstablished {
            seat: d.seat,
            declaration: d.discard_index,
            kind: crate::engine::RiichiKind::Normal,
        };
        // 舍牌后才出现 RiichiDeclared 必须被拒绝（须在舍牌之前宣告）。
        assert!(table
            .change(&declare, &mut points, &mut pot, &config)
            .is_err());
        table.declaration = Some(d);
        let next_tile = table.wall.clone().draw_live().unwrap();
        assert!(table
            .draw(
                d.seat.next_in(GameMode::FourPlayer),
                next_tile,
                false,
                &config
            )
            .is_err());
        assert_eq!(table.declaration, Some(d));

        table.lock(Seat::WEST, &Response::Ron, &config).unwrap();
        assert!(table
            .change(&establish, &mut points, &mut pot, &config)
            .is_err());
        assert_eq!(pot, 0);

        // 把真实的宣言牌荣和历史改为立直宣言（先 RiichiDeclared，后 TileDiscarded）。宣言保留，点棒无需改动。
        let mut ron = complete(false, true, false);
        let tile = first_draw(&ron);
        let LogEntry::MessageReceived {
            message: GameMessage::Choose { choice, .. },
            ..
        } = &mut ron.events[2]
        else {
            unreachable!()
        };
        *choice = Choice::Action(Action::Riichi(tile));
        let LogEntry::MessageProcessed { changes, .. } = &mut ron.events[3] else {
            unreachable!()
        };
        let i = changes
            .iter()
            .position(|c| matches!(c, GameChange::TileDiscarded { .. }))
            .unwrap();
        changes.insert(i, declare);
        ron.validate_complete().unwrap();

        let mut table = offered_table();
        table.declaration = Some(d);
        table.riichi = SeatMap::from([false, true, true, true]);
        let mut config = config;
        config.play.abortive_draw.four_riichi = true;
        config.agari.ippatsu = true;
        assert_ne!(
            table.resolution(&config).unwrap(),
            Resolution::Abort(AbortReason::FourRiichi)
        );
        table
            .change(&establish, &mut points, &mut pot, &config)
            .unwrap();
        assert_eq!(pot, 1000);
        assert_eq!(points[d.seat], 24_000);
        assert_eq!(
            table.resolution(&config).unwrap(),
            Resolution::Abort(AbortReason::FourRiichi)
        );
        let expiry = GameChange::IppatsuEnded { seat: d.seat };
        table
            .change(&expiry, &mut points, &mut pot, &config)
            .unwrap();
        assert!(table
            .change(&expiry, &mut points, &mut pot, &config)
            .is_err());

        config.agari.ippatsu = false;
        let mut table = offered_table();
        table.declaration = Some(d);
        table
            .change(&establish, &mut points, &mut pot, &config)
            .unwrap();
        assert!(table
            .change(&expiry, &mut points, &mut pot, &config)
            .is_err());
    }

    #[test]
    fn open_riichi_kan_capacity_and_exhaustive_draw_boundary_are_checked() {
        let mut table = offered_table();
        let config = rules();
        let Turn::Offered(d) = table.turn else {
            unreachable!()
        };
        let group = Meld::Pon {
            tiles: [Tile::from_id(0).unwrap(), Tile::from_id(1).unwrap()],
            called: Tile::from_id(2).unwrap(),
            from: Seat::SOUTH,
        };
        table.melds[d.seat].push(group).unwrap();
        let mut points = SeatMap::filled(GameMode::FourPlayer, 25_000);
        let mut pot = 0;
        let change = GameChange::RiichiDeclared {
            seat: d.seat,
            declaration: d.discard_index,
        };
        assert!(table
            .change(&change, &mut points, &mut pot, &config)
            .is_err());
        table.declaration = Some(d);
        let change = GameChange::RiichiEstablished {
            seat: d.seat,
            declaration: d.discard_index,
            kind: crate::engine::RiichiKind::Normal,
        };
        assert!(table
            .change(&change, &mut points, &mut pot, &config)
            .is_err());

        let (_, engine) = opened(config.clone());
        let response = pon(&engine);
        table.riichi[Seat::SOUTH] = true;
        assert!(table.lock(Seat::SOUTH, &response, &config).is_err());
        let kakan = KanProposal::Kakan {
            tile: Tile::from_id(3).unwrap(),
            meld_index: 0,
            pon_tiles: [Tile::from_id(0).unwrap(), Tile::from_id(1).unwrap()],
            pon_called: Tile::from_id(2).unwrap(),
        };
        assert_eq!(
            table.declare_kan(Seat::SOUTH, kakan),
            Err("kakan after riichi")
        );

        let mut table = offered_table();
        for &s in GameMode::FourPlayer.seats() {
            let kind = s.wind_tile_type();
            table.melds[s]
                .push(Meld::Ankan {
                    tiles: std::array::from_fn(|i| kind.with_copy(i as u8).unwrap()),
                })
                .unwrap();
        }
        assert!(table.require_kan_capacity().is_err());
        for (front, back) in [(122, 135), (52, 131)] {
            let mut table = offered_table();
            let mut wire = serde_json::to_value(&table.wall).unwrap();
            wire["front"] = serde_json::json!(front);
            wire["back"] = serde_json::json!(back);
            table.wall = serde_json::from_value(wire).unwrap();
            assert_eq!(
                table.declare_kan(d.seat, kakan),
                Err("kan without replacement capacity")
            );
            assert!(table.require_kan_capacity().is_err());
        }

        let mut table = offered_table();
        while table.wall.draw_live().is_ok() {}
        let result = EndResult {
            agari: None,
            revealed_hands: SeatMap::from_fn(GameMode::FourPlayer, |_| None),
            transfers: vec![],
            points_after: SeatMap::filled(GameMode::FourPlayer, 25_000),
            riichi_sticks_after: crate::engine::RiichiSticks::ZERO,
            continuation: RoundContinuation::NextRound {
                round_wind: TileType::EAST,
                kyoku: 2,
                honba: 1,
            },
        };
        let reason = EndReason::ExhaustiveDraw {
            tenpai: SeatMap::filled(GameMode::FourPlayer, false),
            nagashi_mangan: SeatMap::filled(GameMode::FourPlayer, false),
        };
        table.check_end(&reason, &result, &config).unwrap();
        table.declaration = Some(d);
        assert!(table.check_end(&reason, &result, &config).is_err());
        table.declaration = None;
        table.turn = Turn::Discard {
            seat: d.seat,
            drawn: None,
        };
        assert!(table.check_end(&reason, &result, &config).is_err());
    }

    #[test]
    fn revealed_ura_requires_a_qualified_winner_and_the_exact_policy_limit() {
        let record = complete(false, true, false);
        let (reason, result) = record
            .events
            .iter()
            .find_map(|e| {
                let LogEntry::MessageProcessed { changes, .. } = e else {
                    return None;
                };
                changes.iter().find_map(|c| match c {
                    GameChange::RoundEnded { reason, result } => Some((reason, result)),
                    _ => None,
                })
            })
            .unwrap();
        let mut table = offered_table();
        table.locked[Seat::WEST] = Some(Response::Ron);
        table.indicators = 2;
        let mut result = result.clone();
        let mut config = rules();
        for (mode, riichi, length, valid) in [
            (UraDora::Disabled, true, 1, false),
            (UraDora::AllRevealed, false, 1, false),
            (UraDora::FirstIndicator, true, 1, true),
            (UraDora::FirstIndicator, true, 2, false),
            (UraDora::AllRevealed, true, 2, true),
        ] {
            config.agari.ura_dora = mode;
            table.riichi[Seat::WEST] = riichi;
            result.agari.as_mut().unwrap().ura_indicators = (0..length)
                .map(|i| table.wall.ura_indicator(i).unwrap())
                .collect();
            assert_eq!(table.check_end(reason, &result, &config).is_ok(), valid);
        }
    }

    #[test]
    fn terminal_ledger_checks_destinations_policy_recipients_and_exact_remainder() {
        use crate::engine::{
            ExactPoints, GameResult, PointTransfer, RiichiSticks, SeatRanking, TransferReason,
        };
        use crate::rules::{FinalRiichiSticks, RiichiStickSplit};
        use std::num::NonZeroU32;

        let mut config = rules();
        let reason = EndReason::AbortiveDraw(AbortReason::FourRiichi);
        let start = SeatMap::from([30_000, 30_000, 30_000, 8_000]);
        let zero = ExactPoints {
            numerator: 0,
            denominator: NonZeroU32::MIN,
        };
        let ranking = SeatRanking {
            place: 1,
            score: zero,
            placement_bonus: zero,
        };
        let payment = |seat, points| PointTransfer {
            from: PointAccount::RiichiSticks,
            to: PointAccount::Seat(seat),
            points,
            reason: TransferReason::RiichiSticks,
        };
        for (policy, awards, left, remainder) in [
            (
                FinalRiichiSticks::LeaveOnTable,
                [0, 0, 0, 0],
                RiichiSticks::new(2),
                0,
            ),
            (
                FinalRiichiSticks::FirstBySeat,
                [2000, 0, 0, 0],
                RiichiSticks::ZERO,
                0,
            ),
            (
                FinalRiichiSticks::ShareFirst(RiichiStickSplit::ByStick),
                [800, 600, 600, 0],
                RiichiSticks::ZERO,
                0,
            ),
            (
                FinalRiichiSticks::ShareFirst(RiichiStickSplit::RoundDown),
                [666, 666, 666, 0],
                RiichiSticks::ZERO,
                2,
            ),
        ] {
            config.end.final_riichi_sticks = policy;
            let awards = SeatMap::from(awards);
            let points_after =
                SeatMap::from_fn(GameMode::FourPlayer, |s| start[s] + awards[s] as i32);
            let game = GameResult {
                points: points_after,
                unallocated_riichi_sticks: left,
                rounding_remainder: remainder,
                rankings: SeatMap::filled(GameMode::FourPlayer, ranking),
            };
            let result = EndResult {
                agari: None,
                revealed_hands: SeatMap::from_fn(GameMode::FourPlayer, |_| None),
                points_after,
                riichi_sticks_after: left,
                transfers: GameMode::FourPlayer
                    .seats()
                    .iter()
                    .copied()
                    .filter(|&s| awards[s] > 0)
                    .map(|s| payment(s, awards[s]))
                    .collect(),
                continuation: RoundContinuation::Finished(Box::new(game)),
            };
            let check = |r: &EndResult| {
                ledger::reconcile(
                    start.map(i128::from),
                    2000,
                    &reason,
                    r,
                    SeatMap::filled(GameMode::FourPlayer, false),
                    &config,
                )
            };
            check(&result).unwrap();

            let mut forged = result.clone();
            let RoundContinuation::Finished(g) = &mut forged.continuation else {
                unreachable!()
            };
            g.rounding_remainder += 1;
            assert!(check(&forged).is_err());

            if !result.transfers.is_empty() {
                let mut forged = result.clone();
                forged.transfers[0].to = PointAccount::Seat(Seat::NORTH);
                // 使篡改后的支付与余额完全对平，仍须拒绝错误受领者。
                let amount = forged.transfers[0].points as i32;
                forged.points_after[Seat::EAST] -= amount;
                forged.points_after[Seat::NORTH] += amount;
                let RoundContinuation::Finished(g) = &mut forged.continuation else {
                    unreachable!()
                };
                g.points = forged.points_after;
                assert!(check(&forged).is_err());
                let mut forged = result.clone();
                forged.transfers[0].reason = TransferReason::Agari;
                assert!(check(&forged).is_err());
            }
            let mut forged = result.clone();
            forged.transfers.push(PointTransfer {
                from: PointAccount::Seat(Seat::NORTH),
                to: PointAccount::RiichiSticks,
                points: 500,
                reason: TransferReason::RiichiSticks,
            });
            assert!(check(&forged).is_err());
            forged.transfers.last_mut().unwrap().to = PointAccount::Seat(Seat::EAST);
            forged.transfers.last_mut().unwrap().reason = TransferReason::Agari;
            assert!(check(&forged).is_err());
        }
    }

    #[test]
    fn tampering_reports_the_first_bad_message() {
        let original = complete(false, true, false);
        let mut forged = original.clone();
        let LogEntry::MessageProcessed { changes, .. } = &mut forged.events[1] else {
            unreachable!()
        };
        let GameChange::TileDrawn { tile, .. } = changes.last_mut().unwrap() else {
            unreachable!()
        };
        *tile = Tile::from_id((tile.id() + 1) % 136).unwrap();
        assert!(
            matches!(forged.validate(), Err(LogError::InvalidLog { message_id: Some(id), .. }) if id.raw() == 1)
        );
        assert_eq!(
            forged.verify_replay().unwrap_err(),
            LogError::ReplayMismatch {
                message_id: MessageId::new(1),
                field: "changes",
            }
        );

        let mut forged = original.clone();
        for event in &mut forged.events {
            if let LogEntry::MessageProcessed { changes, .. } = event {
                for c in changes {
                    if let GameChange::RoundEnded { result, .. } = c {
                        result.points_after[Seat::EAST] += 100;
                    }
                }
            }
        }
        assert!(forged.validate().is_err());
        let mut forged = original;
        forged.events.remove(0);
        assert!(forged.validate().is_err());
    }

    #[test]
    fn called_discard_reuses_one_physical_tile_and_bad_reference_fails() {
        let (mut record, mut engine) = opened(rules());
        let choice = pon(&engine);
        let old = id(&engine);
        let _ = answer(&mut record, &mut engine, Seat::SOUTH, choice);
        let _ = answer(&mut record, &mut engine, Seat::WEST, Response::Pass);
        if matches!(engine.next(), NextStep::Choose { window_id, .. } if window_id == old) {
            let _ = answer(&mut record, &mut engine, Seat::NORTH, Response::Pass);
        }
        record.validate().unwrap();
        let mut changed = false;
        for event in &mut record.events {
            if let LogEntry::MessageProcessed { changes, .. } = event {
                for c in changes {
                    if let GameChange::ChiPonEstablished { called_discard, .. } = c {
                        called_discard.discard_index += 1;
                        changed = true;
                    }
                }
            }
        }
        assert!(changed);
        assert!(record.validate().is_err());
    }

    #[test]
    fn sanma_kita_and_rob_kita_records_validate_replay_and_round_trip() {
        let config = sanma_rules();
        let north = TileType::NORTH.with_copy(3).unwrap();
        // 情况一：无人抢北，拔北直接成立并补摸岭上牌，再和牌结束。
        let wall_establish = arranged_sanma_wall(
            &[
                (Seat::EAST, "123p456p789s555z9m"),
                (Seat::SOUTH, "19p19s112233667z"),
            ],
            north,
        );
        let mut record = EngineLog::new(config.clone());
        let mut engine = Engine::new(config.clone()).unwrap();
        let wid = id(&engine);
        send_accepted(
            &mut record,
            &mut engine,
            GameMessage::Wall {
                window_id: wid,
                wall: wall_establish,
            },
        );
        let wid = id(&engine);
        let step = send(
            &mut record,
            &mut engine,
            GameMessage::Choose {
                window_id: wid,
                seat: Seat::EAST,
                choice: Choice::Action(Action::Kita(north)),
            },
        );
        assert!(step.changes.iter().any(
            |c| matches!(c, GameChange::KitaDeclared { seat: Seat::EAST, tile } if *tile == north)
        ));
        assert!(step.changes.iter().any(|c| matches!(c, GameChange::KitaEstablished { seat: Seat::EAST, tile } if *tile == north)));
        assert!(step.changes.iter().any(|c| matches!(
            c,
            GameChange::TileDrawn {
                seat: Seat::EAST,
                rinshan: true,
                ..
            }
        )));
        record.validate().unwrap();
        assert_eq!(
            record.verify_replay().unwrap().engine.state(),
            engine.state()
        );
        assert_eq!(decode_json(encode_json(&record).unwrap()).unwrap(), record);
        assert_eq!(
            decode_jsonl(encode_jsonl(&record).unwrap()).unwrap(),
            record
        );

        // 情况二：南家听北，东家拔北触发抢北响应窗口，南家荣和并飞人结束对局。
        let wall_rob = arranged_sanma_wall(
            &[
                (Seat::EAST, "234p456s789s5566z"),
                (Seat::SOUTH, "19m19p19s123567z1m"),
            ],
            north,
        );
        let mut record = EngineLog::new(config.clone());
        let mut engine = Engine::new(config).unwrap();
        let wid = id(&engine);
        send_accepted(
            &mut record,
            &mut engine,
            GameMessage::Wall {
                window_id: wid,
                wall: wall_rob,
            },
        );
        let wid = id(&engine);
        let step = send(
            &mut record,
            &mut engine,
            GameMessage::Choose {
                window_id: wid,
                seat: Seat::EAST,
                choice: Choice::Action(Action::Kita(north)),
            },
        );
        assert!(step.changes.iter().any(
            |c| matches!(c, GameChange::KitaDeclared { seat: Seat::EAST, tile } if *tile == north)
        ));
        assert!(!step
            .changes
            .iter()
            .any(|c| matches!(c, GameChange::KitaEstablished { .. })));

        // 在未答完的抢北窗口上检验投影与记录校验。
        record.validate().unwrap();
        let south_obs = record.seat_observation(Seat::SOUTH).unwrap();
        let crate::trace::SeatStage::Playing(round) = south_obs.stage else {
            unreachable!()
        };
        assert!(
            matches!(round.phase, crate::trace::SeatPhase::KitaResponse { seat: Seat::EAST, tile, .. } if tile == north)
        );
        assert!(record.seat_observation(Seat::NORTH).is_err());

        let step = answer(&mut record, &mut engine, Seat::SOUTH, Response::Ron);
        assert_eq!(step.next, NextStep::Finished);
        record.validate_complete().unwrap();
        assert_eq!(
            record.verify_replay().unwrap().engine.state(),
            engine.state()
        );
        for restored in [
            decode_json(encode_json(&record).unwrap()).unwrap(),
            decode_jsonl(encode_jsonl(&record).unwrap()).unwrap(),
        ] {
            assert_eq!(restored, record);
            assert_eq!(
                restored.fingerprint().unwrap(),
                record.fingerprint().unwrap()
            );
            assert_eq!(
                restored.verify_replay().unwrap().engine.state(),
                engine.state()
            );
        }
    }
}

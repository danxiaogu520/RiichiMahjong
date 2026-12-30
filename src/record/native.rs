//! Derive public game facts from accepted engine changes. Receipts never become game events.
use super::{
    Event, Record, RecordError, RecordSource, ReplaySettlement, ReplayWinner, ReplayYaku, TileFace,
    WallEvidence,
};
use crate::algorithm::HanResult;
use crate::core::{DiscardKind, GameMode, Meld, Seat, SeatMap, Tile};
use crate::engine::{AbortReason, EndReason, EndResult, GameChange, GameMessage, PointAccount};
use crate::rules::{AkaDora, GameConfig};
use crate::trace::{
    project_change, ArchivedLog, EngineLog, LogEntry, SeatKan, SeatVisibleChange as Change,
};

impl TileFace {
    pub(crate) fn physical(tile: Tile, aka: AkaDora) -> Self {
        Self {
            kind: tile.tile_type(),
            red: aka.is_aka(tile),
            copy: Some(tile.copy_index()),
        }
    }
}

impl ArchivedLog {
    pub fn to_record(&self) -> Result<Record, RecordError> {
        self.validate()?;
        let mut record = self.log.record_from_validated()?;
        record.game_id.clone_from(&self.metadata.game_id);
        record.rule_label.clone_from(&self.metadata.title);
        if let Some(names) = &self.metadata.player_names {
            for (seat, name) in names.iter() {
                record.players[seat].name.clone_from(name);
            }
        }
        Ok(record)
    }
}

impl EngineLog {
    /// Convert committed messages only. An unprocessed trailing receipt is not a game action.
    pub fn to_record(&self) -> Result<Record, RecordError> {
        self.validate()?;
        self.record_from_validated()
    }

    fn record_from_validated(&self) -> Result<Record, RecordError> {
        let mut out = Record::new(self.config.clone());
        out.source = RecordSource::Engine;
        let batches = self.events.as_chunks::<2>().0.iter().map(|pair| {
            let [LogEntry::MessageReceived { message, .. }, LogEntry::MessageProcessed { changes, .. }] =
                pair
            else {
                unreachable!("validated pair")
            };
            (message, changes)
        });
        // Most changes produce one observation. Each round can also have
        // a separate win per opponent and a round-end marker.
        let capacity = batches
            .clone()
            .map(|(message, changes)| {
                let opening = !changes.is_empty() && matches!(message, GameMessage::Wall { .. });
                changes.len() + usize::from(opening) * self.config.mode.player_count()
            })
            .sum();
        out.events.reserve(capacity);
        let mut index = 0;
        for (message, changes) in batches {
            for change in changes {
                if let GameChange::RoundStarted { initial_hands, .. } = change {
                    let GameMessage::Wall { wall, .. } = message else {
                        return Err(RecordError::invalid("missing opening wall"));
                    };
                    let aka = self.config.agari.aka_dora;
                    let positions = wall
                        .tiles()
                        .iter()
                        .enumerate()
                        .map(|(i, t)| (i, TileFace::physical(*t, aka)))
                        .collect();
                    out.walls.insert(
                        index,
                        WallEvidence {
                            positions,
                            source_hint: None,
                        },
                    );
                    index += 1;
                    let hands = SeatMap::from_fn(self.config.mode, |seat| {
                        initial_hands[seat]
                            .tiles()
                            .iter()
                            .map(|t| Some(TileFace::physical(*t, aka)))
                            .collect()
                    });
                    let opening = project_change(change, Seat::EAST)
                        .ok_or_else(|| RecordError::invalid("missing opening"))?;
                    out.push_change(&opening, Some(hands))?;
                } else {
                    let observer = match change {
                        GameChange::TileDrawn { seat, .. }
                        | GameChange::ResponseLocked { seat, .. }
                        | GameChange::FuritenChanged { seat, .. } => *seat,
                        _ => Seat::EAST,
                    };
                    if let Some(visible) = project_change(change, observer) {
                        out.push_change(&visible, None)?;
                    }
                }
            }
        }
        Ok(out)
    }
}

impl Record {
    /// Build a restricted timeline from a seat's live stream.
    pub fn from_visible_changes(
        config: GameConfig,
        observer: Seat,
        changes: &[Change],
    ) -> Result<Self, RecordError> {
        let mut record = Self::for_seat(config, observer)?;
        record.source = RecordSource::Engine;
        record.events.reserve(changes.len());
        for change in changes {
            record.push_visible(change)?;
        }
        Ok(record)
    }
    pub fn push_visible(&mut self, change: &Change) -> Result<(), RecordError> {
        if self.observer.is_none() {
            return Err(RecordError::invalid("a visible stream requires a seat"));
        }
        self.push_change(change, None)
    }
    fn push_change(
        &mut self,
        change: &Change,
        all_hands: Option<SeatMap<Vec<Option<TileFace>>>>,
    ) -> Result<(), RecordError> {
        let aka = self.config.agari.aka_dora;
        let face = |t| TileFace::physical(t, aka);
        let mode = self.config.mode;
        let visible = |seat: Seat| self.observer.is_none_or(|s| s == seat);
        let event = match change {
            Change::RoundStarted {
                round_wind,
                kyoku,
                honba,
                points,
                riichi_sticks,
                hand,
                concealed_counts,
                initial_dora_indicator,
            } => {
                let dealer = kyoku
                    .checked_sub(1)
                    .and_then(|v| Seat::from_index_in(v as usize, mode))
                    .ok_or_else(|| RecordError::invalid("invalid dealer"))?;
                if points.mode() != mode
                    || concealed_counts.mode() != mode
                    || concealed_counts.values().any(|n| *n > 14)
                {
                    return Err(RecordError::invalid("invalid round header"));
                }
                let hands = all_hands.unwrap_or_else(|| {
                    SeatMap::from_fn(mode, |s| {
                        if self.observer == Some(s) {
                            hand.tiles().iter().map(|t| Some(face(*t))).collect()
                        } else {
                            vec![None; concealed_counts[s]]
                        }
                    })
                });
                Event::RoundStarted {
                    round_wind: *round_wind,
                    kyoku: *kyoku,
                    honba: *honba,
                    points: *points,
                    riichi_sticks: riichi_sticks.sticks(),
                    dealer,
                    hands,
                    indicator: face(*initial_dora_indicator),
                }
            }
            Change::TileDrawn { seat, tile, .. } => Event::Draw {
                seat: *seat,
                tile: tile.filter(|_| visible(*seat)).map(face),
            },
            Change::TileDiscarded { seat, discard, .. } => Event::Discard {
                seat: *seat,
                tile: face(discard.tile),
                tsumogiri: (discard.kind != DiscardKind::Unknown)
                    .then_some(discard.kind == DiscardKind::Tsumogiri),
            },
            Change::RiichiDeclared { seat, .. } => Event::RiichiDeclared { seat: *seat },
            Change::RiichiEstablished { seat, .. } => Event::RiichiEstablished { seat: *seat },
            Change::ResponseLocked { seat, .. } if visible(*seat) => {
                Event::ResponseSubmitted { seat: *seat }
            }
            Change::FuritenChanged { seat, furiten } if visible(*seat) => Event::FuritenChanged {
                seat: *seat,
                furiten: *furiten,
            },
            Change::DoraIndicatorRevealed { dora_indicator } => Event::Dora {
                indicator: face(*dora_indicator),
            },
            Change::ChiPonEstablished {
                seat,
                meld:
                    Meld::Chi {
                        tiles,
                        called,
                        from,
                        ..
                    },
                ..
            } => Event::Chi {
                seat: *seat,
                from: *from,
                called: face(*called),
                consumed: tiles.map(face),
            },
            Change::ChiPonEstablished {
                seat,
                meld:
                    Meld::Pon {
                        tiles,
                        called,
                        from,
                        ..
                    },
                ..
            } => Event::Pon {
                seat: *seat,
                from: *from,
                called: face(*called),
                consumed: tiles.map(face),
            },
            Change::KanDeclared {
                seat,
                proposal: SeatKan::Ankan { tiles },
            } => Event::ConcealedKan {
                seat: *seat,
                consumed: tiles.map(face),
            },
            Change::KanDeclared {
                seat,
                proposal:
                    SeatKan::Kakan {
                        tile,
                        pon_tiles,
                        pon_called,
                        ..
                    },
            } => Event::AddedKan {
                seat: *seat,
                tile: face(*tile),
                consumed: [face(*pon_called), face(pon_tiles[0]), face(pon_tiles[1])],
            },
            Change::KanEstablished {
                seat,
                meld:
                    Meld::Minkan {
                        tiles,
                        called,
                        from,
                        ..
                    },
                ..
            } => Event::OpenKan {
                seat: *seat,
                from: *from,
                called: face(*called),
                consumed: tiles.map(face),
            },
            Change::KitaDeclared { seat, tile } => Event::Kita {
                seat: *seat,
                tile: face(*tile),
            },
            Change::RoundEnded { reason, result } => {
                apply_round_end(self, reason, result, aka);
                return Ok(());
            }
            Change::GameEnded { result } => {
                if result.points.mode() != mode {
                    return Err(RecordError::invalid("invalid game result"));
                }
                for &seat in mode.seats() {
                    self.players[seat].final_points = Some(result.points[seat]);
                }
                self.result = Some(result.clone());
                Event::GameEnded
            }
            _ => return Ok(()),
        };
        self.events.push(event);
        Ok(())
    }
}
fn compute_deltas(mode: GameMode, result: &EndResult, winner: Option<Seat>) -> SeatMap<i32> {
    let mut delta = SeatMap::filled(mode, 0i32);
    for transfer in &result.transfers {
        if winner.is_some_and(|seat| transfer.to != PointAccount::Seat(seat)) {
            continue;
        }
        if let PointAccount::Seat(seat) = transfer.from {
            delta[seat] -= transfer.points as i32;
        }
        if let PointAccount::Seat(seat) = transfer.to {
            delta[seat] += transfer.points as i32;
        }
    }
    delta
}

fn apply_round_end(record: &mut Record, reason: &EndReason, result: &EndResult, aka_dora: AkaDora) {
    let mode = record.config.mode;
    let mut settlement = ReplaySettlement::Incomplete;
    let face = |t| TileFace::physical(t, aka_dora);
    let total_deltas = compute_deltas(mode, result, None);
    match reason {
        EndReason::Tsumo { winner } => {
            if let Some(agari) = &result.agari {
                let ura: Vec<_> = agari.ura_indicators.iter().map(|t| face(*t)).collect();
                let ura_markers = (!ura.is_empty()).then_some(ura);
                let win_tile = face(agari.winning_tile);
                let mut winners = Vec::new();
                for w in &agari.winners {
                    let per = compute_deltas(mode, result, Some(w.seat));
                    record.events.push(Event::Win {
                        seat: w.seat,
                        from: *winner,
                        tile: Some(win_tile),
                        deltas: Some(per),
                        ura: ura_markers.clone(),
                    });
                    winners.push(winner_from_details(w, *winner, win_tile, per));
                }
                settlement = ReplaySettlement::Agari {
                    winners,
                    deltas: Some(total_deltas),
                };
            }
        }
        EndReason::Ron { source_seat, .. } => {
            if let Some(agari) = &result.agari {
                let ura: Vec<_> = agari.ura_indicators.iter().map(|t| face(*t)).collect();
                let ura_markers = (!ura.is_empty()).then_some(ura);
                let win_tile = face(agari.winning_tile);
                let mut winners = Vec::new();
                for w in &agari.winners {
                    let per = compute_deltas(mode, result, Some(w.seat));
                    record.events.push(Event::Win {
                        seat: w.seat,
                        from: *source_seat,
                        tile: Some(win_tile),
                        deltas: Some(per),
                        ura: ura_markers.clone(),
                    });
                    winners.push(winner_from_details(w, *source_seat, win_tile, per));
                }
                settlement = ReplaySettlement::Agari {
                    winners,
                    deltas: Some(total_deltas),
                };
            }
        }
        EndReason::ExhaustiveDraw {
            tenpai,
            nagashi_mangan,
        } => {
            let reason_name = if nagashi_mangan.values().any(|&v| v) {
                "nagashi_mangan"
            } else {
                "exhaustive_draw"
            };
            record.events.push(Event::DrawnRound {
                declarer: None,
                reason: Some(reason_name.into()),
                deltas: Some(total_deltas),
            });
            settlement = ReplaySettlement::Draw {
                reason: Some(reason_name.into()),
                declarer: None,
                tenpai: Some(*tenpai),
                deltas: Some(total_deltas),
            };
        }
        EndReason::AbortiveDraw(abort) => {
            let (declarer, reason_name) = match abort {
                AbortReason::KyuushuKyuuhai { seat } => (Some(*seat), "kyuushu_kyuuhai"),
                AbortReason::FourWindDiscards => (None, "four_wind_discards"),
                AbortReason::FourRiichi => (None, "four_riichi"),
                AbortReason::FourKans => (None, "four_kans"),
                AbortReason::TripleRon { .. } => (None, "triple_ron"),
            };
            record.events.push(Event::DrawnRound {
                declarer,
                reason: Some(reason_name.into()),
                deltas: Some(total_deltas),
            });
            settlement = ReplaySettlement::Draw {
                reason: Some(reason_name.into()),
                declarer,
                tenpai: None,
                deltas: Some(total_deltas),
            };
        }
    }
    if !matches!(settlement, ReplaySettlement::Incomplete) {
        let index = record
            .events
            .iter()
            .filter(|e| matches!(e, Event::RoundStarted { .. }))
            .count();
        if index > 0 {
            record.settlements.insert(index - 1, settlement);
        }
    }
    record.events.push(Event::RoundEnded);
}

fn winner_from_details(
    details: &crate::engine::WinnerDetails,
    from: Seat,
    winning_tile: TileFace,
    deltas: SeatMap<i32>,
) -> ReplayWinner {
    let (han, yakuman, yaku) = match &details.info.han {
        HanResult::Regular { yaku, dora } => {
            let mut items: Vec<ReplayYaku> = yaku
                .iter()
                .map(|item| ReplayYaku {
                    name: format!("{:?}", item.yaku),
                    han: Some(u32::from(item.han)),
                })
                .collect();
            if dora.omote > 0 {
                items.push(ReplayYaku {
                    name: "Dora".into(),
                    han: Some(u32::from(dora.omote)),
                });
            }
            if dora.aka > 0 {
                items.push(ReplayYaku {
                    name: "AkaDora".into(),
                    han: Some(u32::from(dora.aka)),
                });
            }
            if dora.ura > 0 {
                items.push(ReplayYaku {
                    name: "UraDora".into(),
                    han: Some(u32::from(dora.ura)),
                });
            }
            if dora.kita > 0 {
                items.push(ReplayYaku {
                    name: "Kita".into(),
                    han: Some(u32::from(dora.kita)),
                });
            }
            let total = details
                .info
                .han
                .total_han()
                .and_then(|v| u32::try_from(v).ok());
            (total, false, items)
        }
        HanResult::Yakuman { items } => {
            let list = items
                .iter()
                .map(|item| ReplayYaku {
                    name: format!("{:?}", item.yakuman),
                    han: Some(u32::from(item.multiplier) * 13),
                })
                .collect();
            (None, true, list)
        }
    };
    ReplayWinner {
        seat: details.seat,
        from,
        winning_tile: Some(winning_tile),
        han,
        fu: details.info.fu.scoring_fu().map(u32::from),
        points: None,
        yakuman,
        yaku,
        deltas: Some(deltas),
    }
}

use super::{codec::encode_events, tile_type_name, Event};
use crate::core::Seat;
use crate::import::ReplayError;
use crate::record::{Event as RecordEvent, Record, TileFace};

fn name(t: TileFace) -> String {
    tile_type_name(t.kind, t.red)
}
fn hidden(t: Option<TileFace>) -> String {
    t.map(name).unwrap_or_else(|| "?".into())
}

impl From<&RecordEvent> for Event {
    fn from(fact: &RecordEvent) -> Self {
        Self::from_record(fact, None)
    }
}

impl Event {
    fn from_record(fact: &RecordEvent, observer: Option<Seat>) -> Self {
        use RecordEvent::*;
        let id = |s: Seat| s.index() as u8;
        let visible = |s| observer.is_none_or(|observer| observer == s);
        match fact {
            RoundStarted {
                round_wind,
                kyoku,
                honba,
                riichi_sticks,
                dealer,
                points,
                hands,
                indicator,
            } => Self::StartKyoku {
                bakaze: tile_type_name(*round_wind, false),
                dora_marker: name(*indicator),
                kyoku: *kyoku,
                honba: *honba,
                kyotaku: *riichi_sticks,
                oya: id(*dealer),
                scores: points.as_slice().to_vec(),
                tehais: hands
                    .iter()
                    .map(|(seat, h)| {
                        if visible(seat) {
                            h.iter().copied().map(hidden).collect()
                        } else {
                            vec!["?".into(); h.len()]
                        }
                    })
                    .collect(),
            },
            Draw { seat, tile } => Self::Tsumo {
                actor: id(*seat),
                pai: hidden(tile.filter(|_| visible(*seat))),
            },
            Discard {
                seat,
                tile,
                tsumogiri,
            } => Self::Dahai {
                actor: id(*seat),
                pai: name(*tile),
                tsumogiri: *tsumogiri,
            },
            Chi {
                seat,
                from,
                called,
                consumed,
            } => Self::Chi {
                actor: id(*seat),
                target: id(*from),
                pai: name(*called),
                consumed: consumed.map(name),
            },
            Pon {
                seat,
                from,
                called,
                consumed,
            } => Self::Pon {
                actor: id(*seat),
                target: id(*from),
                pai: name(*called),
                consumed: consumed.map(name),
            },
            OpenKan {
                seat,
                from,
                called,
                consumed,
            } => Self::Daiminkan {
                actor: id(*seat),
                target: id(*from),
                pai: name(*called),
                consumed: consumed.map(name),
            },
            ConcealedKan { seat, consumed } => Self::Ankan {
                actor: id(*seat),
                consumed: consumed.map(name),
            },
            AddedKan {
                seat,
                tile,
                consumed,
            } => Self::Kakan {
                actor: id(*seat),
                pai: name(*tile),
                consumed: consumed.map(name),
            },
            Kita { seat, tile } => Self::Kita {
                actor: id(*seat),
                pai: name(*tile),
            },
            Dora { indicator } => Self::Dora {
                dora_marker: name(*indicator),
            },
            RiichiDeclared { seat } => Self::Reach { actor: id(*seat) },
            RiichiEstablished { seat } => Self::ReachAccepted { actor: id(*seat) },
            Win {
                seat,
                from,
                tile,
                deltas,
                ura,
            } => Self::Hora {
                actor: id(*seat),
                target: id(*from),
                pai: tile.map(name),
                deltas: deltas.map(|d| d.as_slice().to_vec()),
                ura_markers: ura.as_ref().map(|v| v.iter().copied().map(name).collect()),
            },
            DrawnRound {
                declarer,
                reason,
                deltas,
            } => Self::Ryukyoku {
                actor: declarer.map(id),
                reason: reason.clone(),
                deltas: deltas.map(|d| d.as_slice().to_vec()),
            },
            ResponseSubmitted { .. } | FuritenChanged { .. } => Self::None,
            RoundEnded => Self::EndKyoku,
            GameEnded => Self::EndGame,
        }
    }
}

impl Record {
    fn mjai_events(&self, observer: Option<Seat>) -> impl Iterator<Item = Event> + '_ {
        let names = self.players.values().map(|p| p.name.clone()).collect();
        std::iter::once(Event::StartGame { names }).chain(
            self.events
                .iter()
                .map(move |e| Event::from_record(e, observer))
                .filter(|e| !matches!(e, Event::None)),
        )
    }

    fn collect_mjai_events(&self, observer: Option<Seat>) -> Vec<Event> {
        let mut events = Vec::with_capacity(self.events.len() + 1);
        events.extend(self.mjai_events(observer));
        events.shrink_to_fit();
        events
    }

    pub fn to_mjai_events(&self) -> Vec<Event> {
        self.collect_mjai_events(None)
    }

    pub fn seat_mjai_events(&self, observer: Seat) -> Result<Vec<Event>, ReplayError> {
        if self.check_seat(observer).is_err() {
            return Err(ReplayError::InvalidSeat(observer));
        }
        Ok(self.collect_mjai_events(Some(observer)))
    }

    pub fn to_mjai_jsonl(&self) -> Result<String, ReplayError> {
        encode_events(self.mjai_events(None)).map_err(|e| ReplayError::Json(e.to_string()))
    }
}

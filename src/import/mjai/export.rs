use super::{encode_jsonl, filter_for_seat, tile_type_name, Event};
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
        use RecordEvent::*;
        let id = |s: Seat| s.index() as u8;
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
                    .values()
                    .map(|h| h.iter().copied().map(hidden).collect())
                    .collect(),
            },
            Draw { seat, tile } => Self::Tsumo {
                actor: id(*seat),
                pai: hidden(*tile),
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
    pub fn to_mjai_events(&self) -> Vec<Event> {
        let names = self.players.values().map(|p| p.name.clone()).collect();
        let mut events = vec![Event::StartGame { names }];
        events.extend(
            self.events
                .iter()
                .map(Event::from)
                .filter(|e| !matches!(e, Event::None)),
        );
        events
    }
    pub fn seat_mjai_events(&self, observer: Seat) -> Result<Vec<Event>, ReplayError> {
        if self.check_seat(observer).is_err() {
            return Err(ReplayError::InvalidSeat(observer));
        }
        Ok(filter_for_seat(&self.to_mjai_events(), observer))
    }
    pub fn to_mjai_jsonl(&self) -> Result<String, ReplayError> {
        encode_jsonl(&self.to_mjai_events()).map_err(|e| ReplayError::Json(e.to_string()))
    }
}

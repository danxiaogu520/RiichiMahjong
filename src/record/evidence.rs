//! Reconcile partially identified tiles before the tracker assigns local handles.
use super::{Event, RecordSource, ReplaySettlement, RoundRecord, TileFace};
use crate::core::Seat;
use crate::rules::{AkaDora, GameConfig, KanDora};
use std::borrow::Cow;

// Visit a physical tile once, when it enters play. A discard, claim or win
// refers back to one of these observations and must not allocate a new copy.
fn origins(events: &mut [Event], mut visit: impl FnMut(Option<Seat>, &mut TileFace)) {
    for event in events {
        match event {
            Event::RoundStarted {
                hands, indicator, ..
            } => {
                visit(None, indicator);
                for (s, hand) in hands.iter_mut() {
                    for t in hand.iter_mut().flatten() {
                        visit(Some(s), t);
                    }
                }
            }
            Event::Draw {
                seat,
                tile: Some(t),
            } => visit(Some(*seat), t),
            Event::Dora { indicator } => visit(None, indicator),
            _ => {}
        }
    }
}

fn inherit(face: &mut TileFace, reference: TileFace) {
    if face.copy.is_none() && face.kind == reference.kind && face.red == reference.red {
        face.copy = reference.copy;
    }
}

fn link(events: &mut [Event], settlement: &ReplaySettlement) {
    // Work backwards so that a claim can identify a discard, which in turn
    // can identify the immediately preceding draw.
    let mut reference = match settlement {
        ReplaySettlement::Agari { winners, .. } => winners
            .iter()
            .filter_map(|w| w.winning_tile)
            .find(|t| t.copy.is_some()),
        _ => None,
    };
    for event in events.iter_mut().rev() {
        match event {
            Event::Win { tile: Some(t), .. } if t.copy.is_some() => reference = Some(*t),
            Event::Chi { called, .. }
            | Event::Pon { called, .. }
            | Event::OpenKan { called, .. } => reference = Some(*called),
            Event::Discard {
                tile, tsumogiri, ..
            } => {
                if let Some(t) = reference.take() {
                    inherit(tile, t);
                }
                if *tsumogiri == Some(true) {
                    reference = Some(*tile);
                }
            }
            Event::AddedKan { tile, .. } | Event::Kita { tile, .. } => {
                if let Some(t) = reference.take() {
                    inherit(tile, t);
                }
            }
            Event::ConcealedKan { .. } => reference = None,
            Event::Draw { tile, .. } => {
                if let (Some(face), Some(t)) = (tile, reference.take()) {
                    inherit(face, t);
                }
            }
            Event::RoundStarted { dealer, hands, .. } => {
                if let (Some(hand), Some(t)) = (hands.get_mut(*dealer), reference.take()) {
                    if let Some(Some(face)) = hand.get_mut(13) {
                        inherit(face, t);
                    }
                }
            }
            _ => {}
        }
    }
}

fn spent(e: &Event) -> Option<(Seat, &[TileFace])> {
    match e {
        Event::Discard { seat, tile, .. }
        | Event::AddedKan { seat, tile, .. }
        | Event::Kita { seat, tile } => Some((*seat, std::slice::from_ref(tile))),
        Event::Chi { seat, consumed, .. } | Event::Pon { seat, consumed, .. } => {
            Some((*seat, consumed))
        }
        Event::OpenKan { seat, consumed, .. } => Some((*seat, consumed)),
        Event::ConcealedKan { seat, consumed } => Some((*seat, consumed)),
        _ => None,
    }
}

fn reserve(events: &mut [Event], aka: AkaDora) {
    let mut used = [[false; 4]; 34];
    let mut owners = [[None; 4]; 34];
    for (index, e) in events.iter().enumerate() {
        if let Event::Win {
            ura: Some(markers), ..
        } = e
        {
            for t in markers {
                if let Some(id @ 0..=3) = t.copy {
                    used[t.kind.index()][id as usize] = true;
                }
            }
        }
        let Some((seat, tiles)) = spent(e) else {
            continue;
        };
        for t in tiles {
            if let Some(id @ 0..=3) = t.copy {
                owners[t.kind.index()][id as usize] = Some((seat, index));
            }
        }
    }
    origins(events, |_, t| {
        if let Some(id @ 0..=3) = t.copy {
            used[t.kind.index()][id as usize] = true;
        }
    });
    origins(events, |seat, t| {
        if t.copy.is_some() {
            return;
        }
        let k = t.kind.index();
        if !used[k].contains(&true) && owners[k].iter().all(Option::is_none) {
            return;
        }
        // Leave copies explicitly associated with another seat available.
        let candidate = (0..4)
            .filter(|&id| {
                !used[k][id as usize] && aka.is_aka(t.kind.with_copy(id).unwrap()) == t.red
            })
            .min_by_key(|&id| match owners[k][id as usize] {
                Some((owner, first_use)) if Some(owner) == seat => (0, first_use),
                None => (1, 0),
                _ => (2, 0),
            });
        if let Some(id) = candidate {
            used[k][id as usize] = true;
            t.copy = Some(id);
        }
    });
    // An unspecified discard must leave explicitly identified later tiles
    // in the hand. Do not borrow a copy from a future draw.
    let mut available = [[None; 4]; 34];
    let mut drawn = None;
    for event in events {
        let mut add = |s, t: &TileFace| {
            if let Some(id @ 0..=3) = t.copy {
                available[t.kind.index()][id as usize] = Some(s);
            }
        };
        match event {
            Event::RoundStarted { hands, dealer, .. } => {
                for (s, h) in hands.iter() {
                    for t in h.iter().flatten() {
                        add(s, t);
                    }
                    if s == *dealer {
                        drawn = h.get(13).copied().flatten();
                    }
                }
            }
            Event::Draw { seat, tile } => {
                drawn = *tile;
                if let Some(t) = tile {
                    add(*seat, t);
                }
            }
            _ => {
                if let Event::Discard {
                    seat,
                    tile,
                    tsumogiri,
                } = event
                {
                    let k = tile.kind.index();
                    if tile.copy.is_none() {
                        tile.copy = (0..4).find(|&id| {
                            let is_draw =
                                drawn.is_some_and(|d| d.kind == tile.kind && d.copy == Some(id));
                            available[k][id as usize] == Some(*seat)
                                && owners[k][id as usize].is_none()
                                && aka.is_aka(tile.kind.with_copy(id).unwrap()) == tile.red
                                && tsumogiri.is_none_or(|flag| flag == is_draw)
                        });
                    }
                }
                if let Some((_, tiles)) = spent(event) {
                    for t in tiles {
                        if let Some(id @ 0..=3) = t.copy {
                            available[t.kind.index()][id as usize] = None;
                        }
                    }
                    drawn = None;
                }
            }
        }
    }
}

pub(super) fn observations<'a>(
    round: &RoundRecord<'a>,
    source: RecordSource,
    config: &GameConfig,
) -> Cow<'a, [Event]> {
    let mut events = Cow::Borrowed(round.events);
    // Tenhou JSON stores the indicator list separately. Its importer places
    // open-kan reveals at the Tenhou deadline, even for CityLogs exports.
    if source == RecordSource::TenhouJson && config.play.kan_dora == KanDora::BeforeRinshan {
        for i in 2..events.len() {
            if matches!(
                events[i - 2..=i],
                [
                    Event::OpenKan { .. } | Event::AddedKan { .. },
                    Event::Draw { .. },
                    Event::Dora { .. }
                ]
            ) {
                events.to_mut().swap(i - 1, i);
            }
        }
    }
    let sparse = events.iter().any(|e| match e {
        Event::RoundStarted {
            hands, indicator, ..
        } => {
            indicator.copy.is_none() || hands.values().flatten().flatten().any(|t| t.copy.is_none())
        }
        Event::Draw { tile: Some(t), .. } | Event::Dora { indicator: t } => t.copy.is_none(),
        _ => spent(e).is_some_and(|(_, ts)| ts.iter().any(|t| t.copy.is_none())),
    });
    let identified = events.iter().any(|event| match event {
        Event::RoundStarted {
            hands, indicator, ..
        } => {
            indicator.copy.is_some() || hands.values().flatten().flatten().any(|t| t.copy.is_some())
        }
        Event::Win { tile, ura, .. } => {
            tile.is_some_and(|t| t.copy.is_some()) || ura.iter().flatten().any(|t| t.copy.is_some())
        }
        Event::Draw { tile: Some(t), .. }
        | Event::Dora { indicator: t }
        | Event::Discard { tile: t, .. }
        | Event::Kita { tile: t, .. } => t.copy.is_some(),
        Event::Chi {
            called, consumed, ..
        }
        | Event::Pon {
            called, consumed, ..
        } => called.copy.is_some() || consumed.iter().any(|t| t.copy.is_some()),
        Event::AddedKan { tile, consumed, .. }
        | Event::OpenKan {
            called: tile,
            consumed,
            ..
        } => tile.copy.is_some() || consumed.iter().any(|t| t.copy.is_some()),
        Event::ConcealedKan { consumed, .. } => consumed.iter().any(|t| t.copy.is_some()),
        _ => false,
    }) || matches!(round.settlement,ReplaySettlement::Agari{winners,..} if winners.iter().any(|w|w.winning_tile.is_some_and(|t|t.copy.is_some())));
    if sparse && identified {
        link(events.to_mut(), round.settlement);
        reserve(events.to_mut(), config.agari.aka_dora);
    }
    events
}

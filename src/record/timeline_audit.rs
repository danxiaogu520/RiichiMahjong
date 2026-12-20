use super::{Event, Record, RoundRecord};
use crate::core::{Seat, TileType};
use crate::rules::{GameConfig, KanDora, KanRevealPoint};

/// Match boundaries and ordering of recorded facts, independent of scoring.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimelineAudit {
    pub differences: Vec<String>,
    pub unavailable: Vec<String>,
}

impl TimelineAudit {
    pub(super) fn check(record: &Record, rounds: &[RoundRecord], config: &GameConfig) -> Self {
        let mut audit = Self::default();
        if !rounds.first().is_some_and(|r| {
            r.round_wind == TileType::EAST
                && r.kyoku == 1
                && r.dealer == Seat::EAST
                && r.honba == 0
                && r.riichi_sticks.sticks() == 0
                && r.points.values().all(|&p| p == config.starting_points)
        }) {
            audit
                .unavailable
                .push("match opening under the selected rules is missing".into());
        }
        if !matches!(record.events.last(), Some(Event::GameEnded)) {
            audit.unavailable.push("missing GameEnded".into());
        }
        for &index in record.settlements.keys().filter(|&&i| i >= rounds.len()) {
            audit
                .differences
                .push(format!("settlement for absent round {index}"));
        }
        for (index, round) in rounds.iter().enumerate() {
            let mut counts = [[0usize; 2]; 34];
            let mut observe = |face: &super::TileFace| {
                let count = &mut counts[face.kind.index()][usize::from(face.red)];
                *count += 1;
                let possible = (0..4)
                    .filter(|&id| {
                        config
                            .agari
                            .aka_dora
                            .is_aka(face.kind.with_copy(id).unwrap())
                            == face.red
                    })
                    .count();
                if *count > possible {
                    audit.differences.push(format!(
                        "round {index}: impossible tile color or count for {face:?}"
                    ));
                }
            };
            for event in round.events {
                match event {
                    Event::RoundStarted {
                        indicator, hands, ..
                    } => {
                        observe(indicator);
                        for tile in hands.values().flatten().flatten() {
                            observe(tile);
                        }
                    }
                    Event::Draw {
                        tile: Some(tile), ..
                    }
                    | Event::Dora { indicator: tile } => observe(tile),
                    Event::Draw { tile: None, .. } => audit
                        .unavailable
                        .push(format!("round {index}: hidden draw")),
                    _ => {}
                }
            }
            for (seat, hand) in round.initial_hands.iter() {
                if !hand.is_empty()
                    && hand.len() != 13
                    && !(seat == round.dealer && hand.len() == 14)
                {
                    audit.differences.push(format!(
                        "round {index}: invalid opening hand size for {seat:?}"
                    ));
                } else if hand.is_empty() || hand.iter().any(Option::is_none) {
                    audit.unavailable.push(format!(
                        "round {index}: incomplete opening hand for {seat:?}"
                    ));
                }
            }
            audit.check_dora(index, round.events, config.play.kan_dora);
            audit.check_round(index, round);
        }
        audit
    }

    // Count indicators between successive table actions. Private changes and
    // response submissions can be interleaved without changing the deadline.
    fn check_dora(&mut self, index: usize, events: &[Event], rule: KanDora) {
        let mut pending = 0usize;
        let mut after_draw = 0usize;
        let mut revealed = 0usize;
        let mut previous: Option<&Event> = None;
        for (i, event) in events.iter().enumerate() {
            match event {
                Event::Dora { .. } => {
                    revealed += 1;
                    continue;
                }
                Event::ResponseSubmitted { .. }
                | Event::FuritenChanged { .. }
                | Event::RiichiDeclared { .. }
                | Event::RiichiEstablished { .. } => continue,
                _ => {}
            }
            let mut due = std::mem::take(&mut after_draw);
            let kan = matches!(
                previous,
                Some(Event::OpenKan { .. } | Event::ConcealedKan { .. } | Event::AddedKan { .. })
            );
            let kita = matches!(previous, Some(Event::Kita { .. }));
            // A robbed declaration never commits a kan.
            if matches!(event, Event::Draw { .. }) && (kan || kita) {
                match rule {
                    KanDora::Disabled => {}
                    KanDora::BeforeRinshan => due += usize::from(kan),
                    KanDora::AfterRinshan => after_draw = usize::from(kan),
                    KanDora::DelayedOpen {
                        reveal_previous, ..
                    } => {
                        if reveal_previous == KanRevealPoint::BeforeNextRinshan {
                            due += std::mem::take(&mut pending);
                        }
                        if matches!(previous, Some(Event::ConcealedKan { .. })) {
                            due += 1;
                        } else if kan {
                            pending += 1;
                        }
                    }
                }
            } else if let KanDora::DelayedOpen {
                reveal_previous,
                reveal_on_tsumo,
            } = rule
            {
                if matches!(event, Event::Discard { .. })
                    || (matches!(
                        event,
                        Event::AddedKan { .. } | Event::ConcealedKan { .. } | Event::Kita { .. }
                    ) && reveal_previous == KanRevealPoint::BeforeNextDeclaration)
                    || (matches!(event,Event::Win{seat,from,..} if seat==from) && reveal_on_tsumo)
                {
                    due += std::mem::take(&mut pending);
                }
            }
            if revealed > due {
                self.differences
                    .push(format!("round {index} event {i}: unexpected dora reveal"));
            } else if revealed < due {
                self.unavailable.push(format!(
                    "round {index} event {i}: missing kan dora indicator"
                ));
            }
            revealed = 0;
            previous = Some(event);
        }
        if revealed > 0 {
            self.differences.push(format!(
                "round {index}: unexpected dora reveal after last action"
            ));
        }
    }

    fn check_round(&mut self, index: usize, round: &RoundRecord) {
        let mode = round.points.mode();
        let mut expected_draw = Some(round.dealer)
            .filter(|&s| round.initial_hands.get(s).is_some_and(|h| h.len() != 14));
        let mut settled = false;
        let mut ended = false;
        let mut declaration = None;
        let mut awaiting_acceptance = None;
        for (i, event) in round.events.iter().enumerate() {
            let problem = |message: &str| format!("round {index} event {i}: {message}");
            if ended {
                self.differences.push(problem("event after RoundEnded"));
                break;
            }
            if declaration.is_some()
                && !matches!(
                    event,
                    Event::Discard { .. }
                        | Event::Dora { .. }
                        | Event::FuritenChanged { .. }
                        | Event::RoundEnded
                )
            {
                self.differences
                    .push(problem("expected a discard after riichi declaration"));
            }
            // Multiple consecutive wins can belong to one ron settlement.
            if settled
                && !matches!(event, Event::RoundEnded)
                && !(matches!(event, Event::Win { .. })
                    && matches!(round.events[i - 1], Event::Win { .. }))
            {
                self.differences
                    .push(problem("unexpected event after settlement"));
                break;
            }
            if awaiting_acceptance.is_some()
                && !matches!(
                    event,
                    Event::RiichiEstablished { .. }
                        | Event::Dora { .. }
                        | Event::ResponseSubmitted { .. }
                        | Event::FuritenChanged { .. }
                        | Event::Win { .. }
                        | Event::DrawnRound { .. }
                )
            {
                self.unavailable.push(problem("missing riichi acceptance"));
                awaiting_acceptance = None;
            }
            match event {
                Event::Draw { seat, .. } => {
                    if expected_draw.take() != Some(*seat) {
                        self.differences
                            .push(problem("draw outside the expected turn"));
                    }
                }
                Event::RiichiDeclared { seat } => declaration = Some(*seat),
                Event::Discard { seat, .. } => {
                    if declaration.is_some_and(|actor| actor != *seat) {
                        self.differences
                            .push(problem("discard by the wrong riichi declarer"));
                    }
                    if mode.contains_seat(*seat) {
                        expected_draw = Some(seat.next_in(mode));
                    }
                    awaiting_acceptance = declaration.take().filter(|s| s == seat);
                }
                Event::RiichiEstablished { seat } => match awaiting_acceptance.take() {
                    Some(s) if s == *seat => {}
                    Some(_) => self
                        .differences
                        .push(problem("riichi accepted for the wrong seat")),
                    None => self
                        .unavailable
                        .push(problem("riichi acceptance without a declared discard")),
                },
                Event::Chi { .. } | Event::Pon { .. } => expected_draw = None,
                Event::OpenKan { seat, .. }
                | Event::AddedKan { seat, .. }
                | Event::ConcealedKan { seat, .. }
                | Event::Kita { seat, .. } => expected_draw = Some(*seat),
                Event::Win { .. } | Event::DrawnRound { .. } => {
                    settled = true;
                    awaiting_acceptance = None;
                }
                Event::RoundEnded => ended = true,
                _ => {}
            }
        }
        if !ended {
            self.unavailable
                .push(format!("round {index}: missing RoundEnded"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::TileFace;

    fn timing(rule: KanDora, sequence: &str) -> TimelineAudit {
        let tile = TileFace {
            kind: TileType::WEST,
            red: false,
            copy: None,
        };
        let seat = Seat::EAST;
        let events: Vec<_> = sequence
            .split_whitespace()
            .map(|token| match token {
                "kakan" => Event::AddedKan {
                    seat,
                    tile,
                    consumed: [tile; 3],
                },
                "ankan" => Event::ConcealedKan {
                    seat,
                    consumed: [tile; 4],
                },
                "kita" => Event::Kita { seat, tile },
                "draw" => Event::Draw {
                    seat,
                    tile: Some(tile),
                },
                "reveal" => Event::Dora { indicator: tile },
                "discard" => Event::Discard {
                    seat,
                    tile,
                    tsumogiri: None,
                },
                "rob" | "tsumo" => Event::Win {
                    seat: if token == "rob" { Seat::SOUTH } else { seat },
                    from: seat,
                    tile: Some(tile),
                    deltas: None,
                    ura: None,
                },
                _ => unreachable!(),
            })
            .collect();
        let mut audit = TimelineAudit::default();
        audit.check_dora(0, &events, rule);
        audit
    }

    #[test]
    fn kan_timing_respects_replacements_robbery_and_chained_declarations() {
        use KanDora::*;
        let delayed = DelayedOpen {
            reveal_on_tsumo: false,
            reveal_previous: KanRevealPoint::BeforeNextRinshan,
        };
        let early = DelayedOpen {
            reveal_on_tsumo: true,
            reveal_previous: KanRevealPoint::BeforeNextDeclaration,
        };
        for (rule, sequence) in [
            (Disabled, "ankan draw discard"),
            (BeforeRinshan, "kakan reveal draw discard"),
            (AfterRinshan, "ankan draw reveal discard"),
            (AfterRinshan, "kita draw discard"),
            (BeforeRinshan, "kakan rob"),
            (delayed, "ankan reveal draw discard"),
            (delayed, "kakan draw reveal discard"),
            (delayed, "kakan draw tsumo"),
            (early, "kakan draw reveal tsumo"),
            (early, "kakan draw reveal kakan rob"),
            (delayed, "kakan draw kakan rob"),
            (delayed, "kakan draw kita reveal draw discard"),
            (delayed, "kakan draw ankan reveal reveal draw discard"),
            (early, "kakan draw reveal ankan reveal draw discard"),
        ] {
            assert_eq!(
                timing(rule, sequence),
                TimelineAudit::default(),
                "{rule:?} {sequence}"
            );
        }
        assert!(!timing(Disabled, "ankan reveal draw").differences.is_empty());
        assert!(!timing(AfterRinshan, "ankan reveal draw discard")
            .differences
            .is_empty());
        assert!(!timing(early, "kakan draw tsumo").unavailable.is_empty());
        assert!(!timing(delayed, "kakan draw reveal tsumo")
            .differences
            .is_empty());
        assert!(!timing(BeforeRinshan, "kakan reveal rob")
            .differences
            .is_empty());
    }
}

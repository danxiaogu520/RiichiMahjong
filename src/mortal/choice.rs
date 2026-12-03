use crate::core::{Action, Response, Seat, Tile, TileType};
use crate::mjai::{self, Event};
use crate::rules::AkaDora;

use super::MortalError;

type TileSpec = (TileType, bool);

fn spec_of(tile: Tile, aka: AkaDora) -> TileSpec {
    (tile.tile_type(), aka.is_aka(tile))
}

fn parse_spec(name: &str) -> Result<TileSpec, MortalError> {
    mjai::parse_tile(name).ok_or_else(|| MortalError::InvalidTile(name.to_string()))
}

fn check_actor(expected: Seat, actual: u8, event: &Event) -> Result<(), MortalError> {
    if usize::from(actual) == expected.index() {
        Ok(())
    } else {
        Err(MortalError::UnexpectedEvent {
            expected: format!("actor {}", expected.index()),
            got: Box::new(event.clone()),
        })
    }
}

fn pick_tile<F>(
    options: &[Action],
    target: TileSpec,
    aka: AkaDora,
    drawn: Option<Tile>,
    tsumogiri: Option<bool>,
    extract: F,
) -> Option<Action>
where
    F: Fn(&Action) -> Option<Tile>,
{
    let matches: Vec<(Action, Tile)> = options
        .iter()
        .filter_map(|action| {
            let tile = extract(action)?;
            (spec_of(tile, aka) == target).then(|| (action.clone(), tile))
        })
        .collect();
    if matches.is_empty() {
        return None;
    }
    match (tsumogiri, drawn) {
        (Some(true), Some(draw)) => {
            if let Some((action, _)) = matches.iter().find(|(_, tile)| *tile == draw) {
                return Some(action.clone());
            }
        }
        (Some(false), Some(draw)) => {
            if let Some((action, _)) = matches.iter().find(|(_, tile)| *tile != draw) {
                return Some(action.clone());
            }
        }
        _ => {}
    }
    Some(matches[0].0.clone())
}

fn specs_match<const N: usize>(
    tiles: &[Tile; N],
    expected: &[TileSpec; N],
    aka: AkaDora,
) -> bool {
    let mut actual = tiles.map(|t| spec_of(t, aka));
    let mut want = *expected;
    actual.sort_unstable();
    want.sort_unstable();
    actual == want
}

/// Maps a Mortal action event to a legal engine [`Action`] (excluding the first `reach` step of two-step riichi).
pub fn choice_from_mjai_action(
    event: &Event,
    seat: Seat,
    aka: AkaDora,
    drawn: Option<Tile>,
    options: &[Action],
) -> Result<Action, MortalError> {
    match event {
        Event::Dahai { actor, pai, tsumogiri } => {
            check_actor(seat, *actor, event)?;
            let target = parse_spec(pai)?;
            pick_tile(options, target, aka, drawn, *tsumogiri, |action| match action {
                Action::Discard(tile) => Some(*tile),
                _ => None,
            })
            .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) })
        }
        Event::Ankan { actor, consumed } => {
            check_actor(seat, *actor, event)?;
            let (kind, _) = parse_spec(&consumed[0])?;
            for name in &consumed[1..] {
                let (other, _) = parse_spec(name)?;
                if other != kind {
                    return Err(MortalError::IllegalBotAction { event: Box::new(event.clone()) });
                }
            }
            options
                .iter()
                .find(|action| matches!(action, Action::Ankan(k) if *k == kind))
                .cloned()
                .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) })
        }
        Event::Kakan { actor, pai, .. } => {
            check_actor(seat, *actor, event)?;
            let target = parse_spec(pai)?;
            options
                .iter()
                .find(|action| matches!(action, Action::Kakan { tile, .. } if spec_of(*tile, aka) == target))
                .cloned()
                .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) })
        }
        Event::Hora { actor, .. } => {
            check_actor(seat, *actor, event)?;
            options
                .iter()
                .find(|action| matches!(action, Action::Tsumo))
                .cloned()
                .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) })
        }
        Event::Ryukyoku { actor, .. } => {
            if let Some(actual) = actor {
                check_actor(seat, *actual, event)?;
            }
            options
                .iter()
                .find(|action| matches!(action, Action::KyuushuKyuuhai))
                .cloned()
                .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) })
        }
        _ => Err(MortalError::UnexpectedEvent {
            expected: "action event (dahai/ankan/kakan/hora/ryukyoku)".into(),
            got: Box::new(event.clone()),
        }),
    }
}

/// Maps the `dahai` returned by Mortal after `reach` to a legal `Action::Riichi(tile)`.
pub fn choice_from_mjai_riichi_discard(
    event: &Event,
    seat: Seat,
    aka: AkaDora,
    drawn: Option<Tile>,
    options: &[Action],
) -> Result<Action, MortalError> {
    let Event::Dahai { actor, pai, tsumogiri } = event else {
        return Err(MortalError::UnexpectedEvent {
            expected: "dahai after reach".into(),
            got: Box::new(event.clone()),
        });
    };
    check_actor(seat, *actor, event)?;
    let target = parse_spec(pai)?;
    pick_tile(options, target, aka, drawn, *tsumogiri, |action| match action {
        Action::Riichi(tile) => Some(*tile),
        _ => None,
    })
    .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) })
}

/// Maps a Mortal response event to a legal engine [`Response`].
pub fn choice_from_mjai_response(
    event: &Event,
    seat: Seat,
    aka: AkaDora,
    options: &[Response],
) -> Result<Response, MortalError> {
    match event {
        Event::None => options
            .iter()
            .find(|resp| matches!(resp, Response::Pass))
            .cloned()
            .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) }),
        Event::Hora { actor, .. } => {
            check_actor(seat, *actor, event)?;
            options
                .iter()
                .find(|resp| matches!(resp, Response::Ron))
                .cloned()
                .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) })
        }
        Event::Chi { actor, consumed, .. } => {
            check_actor(seat, *actor, event)?;
            let want = [parse_spec(&consumed[0])?, parse_spec(&consumed[1])?];
            options
                .iter()
                .find(|resp| matches!(resp, Response::Chi { tiles } if specs_match(tiles, &want, aka)))
                .cloned()
                .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) })
        }
        Event::Pon { actor, consumed, .. } => {
            check_actor(seat, *actor, event)?;
            let want = [parse_spec(&consumed[0])?, parse_spec(&consumed[1])?];
            options
                .iter()
                .find(|resp| matches!(resp, Response::Pon { tiles } if specs_match(tiles, &want, aka)))
                .cloned()
                .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) })
        }
        Event::Daiminkan { actor, consumed, .. } => {
            check_actor(seat, *actor, event)?;
            let want = [
                parse_spec(&consumed[0])?,
                parse_spec(&consumed[1])?,
                parse_spec(&consumed[2])?,
            ];
            options
                .iter()
                .find(|resp| matches!(resp, Response::Minkan { tiles } if specs_match(tiles, &want, aka)))
                .cloned()
                .ok_or_else(|| MortalError::IllegalBotAction { event: Box::new(event.clone()) })
        }
        _ => Err(MortalError::UnexpectedEvent {
            expected: "response event (none/hora/chi/pon/daiminkan)".into(),
            got: Box::new(event.clone()),
        }),
    }
}

/// Converts an engine [`Action`] into one or two MJAI events (splitting riichi into `reach` + `dahai`).
pub fn action_to_mjai(
    action: &Action,
    seat: Seat,
    aka: AkaDora,
    drawn: Option<Tile>,
    pon_tiles: Option<[String; 3]>,
) -> Vec<Event> {
    let actor = seat.index() as u8;
    match *action {
        Action::Discard(tile) => vec![Event::Dahai {
            actor,
            pai: mjai::tile_name(tile, aka),
            tsumogiri: drawn.map(|d| d == tile),
        }],
        Action::Riichi(tile) => vec![
            Event::Reach { actor },
            Event::Dahai {
                actor,
                pai: mjai::tile_name(tile, aka),
                tsumogiri: drawn.map(|d| d == tile),
            },
        ],
        Action::Tsumo => vec![Event::Hora {
            actor,
            target: actor,
            pai: drawn.map(|tile| mjai::tile_name(tile, aka)),
            deltas: None,
            ura_markers: None,
        }],
        Action::Ankan(kind) => vec![Event::Ankan {
            actor,
            consumed: std::array::from_fn(|i| {
                mjai::tile_name(kind.with_copy(i as u8).expect("four copies"), aka)
            }),
        }],
        Action::Kakan { tile, .. } => {
            let pai = mjai::tile_name(tile, aka);
            let consumed = pon_tiles.unwrap_or_else(|| {
                let kind = tile.tile_type();
                let mut others = (0u8..4)
                    .filter(|&c| c != tile.copy_index())
                    .map(|c| mjai::tile_name(kind.with_copy(c).expect("copy"), aka));
                [
                    others.next().expect("c0"),
                    others.next().expect("c1"),
                    others.next().expect("c2"),
                ]
            });
            vec![Event::Kakan { actor, pai, consumed }]
        }
        Action::Kita(tile) => vec![Event::Kita { actor, pai: mjai::tile_name(tile, aka) }],
        Action::KyuushuKyuuhai => vec![Event::Ryukyoku {
            actor: Some(actor),
            reason: Some("kyuushu_kyuuhai".into()),
            deltas: None,
        }],
    }
}

/// Converts an engine [`Response`] into an MJAI event.
pub fn response_to_mjai(
    response: &Response,
    seat: Seat,
    target: Seat,
    called: Tile,
    aka: AkaDora,
) -> Event {
    let actor = seat.index() as u8;
    let target_id = target.index() as u8;
    let pai = mjai::tile_name(called, aka);
    match *response {
        Response::Pass => Event::None,
        Response::Ron => Event::Hora {
            actor,
            target: target_id,
            pai: Some(pai),
            deltas: None,
            ura_markers: None,
        },
        Response::Chi { tiles } => Event::Chi {
            actor,
            target: target_id,
            pai,
            consumed: tiles.map(|t| mjai::tile_name(t, aka)),
        },
        Response::Pon { tiles } => Event::Pon {
            actor,
            target: target_id,
            pai,
            consumed: tiles.map(|t| mjai::tile_name(t, aka)),
        },
        Response::Minkan { tiles } => Event::Daiminkan {
            actor,
            target: target_id,
            pai,
            consumed: tiles.map(|t| mjai::tile_name(t, aka)),
        },
    }
}

//! Sample once per trial, then replay every candidate on the same table.
use super::{placement, EfficiencyBot, Objective, StrategyConfig};
use crate::algorithm::TileCounts;
use crate::bot::arena::Stream;
use crate::core::{Action, Hand, SeatMap, Tile, Wall};
use crate::engine::{
    retained_waits, ActionPhase, ActionTurn, ActionWindow, Choice, EndReason, Engine, GameChange,
    GameMessage, GameStage, GameState, NextStep, Phase, PlayerState, PlayerView, RoundContinuation,
    RoundPlay, RoundState, SubmitStatus, VisibleTiles, WindowId,
};

/// Fill the consumed prefix and replacement slots with already accounted-for
/// physical tiles. Only the remaining positions can be drawn in this trial.
fn wall(v: &PlayerView, mut free: Vec<Tile>) -> Option<Wall> {
    let r = v.round.as_ref()?;
    let mode = v.config.mode;
    let spent = mode.rinshan_count().checked_sub(r.rinshan_remaining)?;
    let front = mode
        .initial_live_end()
        .checked_sub(r.live_remaining)?
        .checked_sub(spent)?;
    let mut reserved = VisibleTiles::new();
    for &tile in free.iter().chain(&r.dora_indicators) {
        reserved.mark(tile);
    }
    let mut used = Vec::with_capacity(front + spent);
    used.extend(mode.tile_set().tiles().filter(|&t| !reserved.contains(t)));
    if used.len() != front + spent || r.dora_indicators.len() > 5 {
        return None;
    }
    let mut tiles = Vec::with_capacity(mode.wall_len());
    for pos in 0..mode.wall_len() {
        let known = Wall::dora_positions(mode)
            .iter()
            .zip(&r.dora_indicators)
            .find(|(index, _)| **index == pos);
        tiles.push(if let Some((_, &t)) = known {
            t
        } else if pos < front || pos >= mode.wall_len() - spent {
            used.pop()?
        } else {
            free.pop()?
        });
    }
    if !used.is_empty() || !free.is_empty() {
        return None;
    }
    let mut wall = Wall::new(tiles).ok()?;
    for _ in 0..spent {
        wall.draw_rinshan().ok()?;
    }
    for _ in 0..front {
        wall.draw_live().ok()?;
    }
    Some(wall)
}

fn sample(v: &PlayerView, actions: &[Action], rng: &mut Stream) -> Option<Engine> {
    let mode = v.config.mode;
    let r = v.round.as_ref()?;
    if r.players.mode() != mode
        || r.players.values().any(|p| p.riichi.is_active())
        || !r.partial.is_empty()
    {
        return None;
    }
    let mut free = v.unseen_tiles()?;
    rng.shuffle(&mut free);
    let mut players = SeatMap::from_fn(mode, |s| {
        let p = &r.players[s];
        PlayerState {
            hand: Hand::default(),
            melds: p.melds.clone(),
            discards: p.discards.clone(),
            kita: p.kita.clone(),
            riichi: p.riichi,
            furiten: Default::default(),
            suukantsu_pao: None,
        }
    });
    for (seat, p) in players.iter_mut() {
        let count = r.players[seat].concealed_count;
        let own = seat == v.observer;
        if count.checked_add(3 * p.melds.len())? != 13 + usize::from(own) {
            return None;
        }
        if own {
            p.hand = r.hand.clone()?;
            if p.hand.len() + usize::from(r.drawn.is_some()) != count {
                return None;
            }
            p.furiten = r.furiten.unwrap_or_default();
        } else {
            let start = free.len().checked_sub(count)?;
            p.hand = Hand::new(free.split_off(start)).ok()?;
            let waits = retained_waits(
                &TileCounts::from_hand(&p.hand)?,
                &p.melds,
                &p.kita,
                v.config.play.tenpai_tiles,
                mode.tile_set(),
            );
            p.furiten.discard = p
                .discards
                .as_slice()
                .iter()
                .any(|d| waits.contains(d.tile.tile_type()));
        }
    }
    let own = players.get_mut(v.observer)?;
    let turn = if let Some(drawn_tile) = r.drawn {
        ActionTurn::AfterDraw {
            drawn_tile,
            rinshan: false,
            rinshan_pao: None,
        }
    } else if own.melds.is_empty() {
        // The opening dealer draw can be folded into the initial hand.
        let drawn_tile = *own.hand.tiles().last()?;
        own.hand.remove(drawn_tile).ok()?;
        ActionTurn::AfterDraw {
            drawn_tile,
            rinshan: false,
            rinshan_pao: None,
        }
    } else {
        // The original legal window already excludes kuikae.
        ActionTurn::AfterCall { forbidden: vec![] }
    };
    let mut state = GameState::new(v.config.clone()).ok()?;
    state.points = v.points?;
    state.riichi_sticks = v.riichi_sticks;
    state.stage = GameStage::InRound(RoundState {
        round_wind: r.round_wind,
        kyoku: r.kyoku,
        honba: r.honba,
        play: RoundPlay::Playing {
            wall: wall(v, free)?,
            players,
            revealed_indicator_count: r.dora_indicators.len() as u8,
            phase: Phase::Action(ActionPhase {
                turn,
                window: ActionWindow {
                    window_id: WindowId::new(1),
                    seat: v.observer,
                    options: actions.to_vec(),
                },
            }),
        },
    });
    Engine::from_state(state).ok()
}

fn trial(mut game: Engine, v: &PlayerView, action: Action, objective: Objective) -> Option<i64> {
    let mode = v.config.mode;
    let us = v.observer;
    let mut first = Some(Choice::Action(action));
    let mut changes = Vec::new();
    // One round only. The continuation policy is non-recursive.
    for _ in 0..512 {
        let NextStep::Choose { window_id, pending } = game.next() else {
            return None;
        };
        let seat = *mode.seats().iter().find(|&&s| pending[s])?;
        let choice = if let Some(choice) = first.take() {
            choice
        } else {
            EfficiencyBot.choose(&game.view_for(seat).ok()?)?
        };
        let message = GameMessage::Choose {
            window_id,
            seat,
            choice,
        };
        if matches!(
            game.submit_into(message, &mut changes),
            SubmitStatus::Rejected(_)
        ) {
            return None;
        }
        for change in &changes {
            if let GameChange::RoundEnded { reason, result } = change {
                let won = match reason {
                    EndReason::Ron { winners, .. } => winners.contains(&us),
                    EndReason::Tsumo { winner } => *winner == us,
                    _ => false,
                };
                if objective == Objective::WinHand {
                    return Some(i64::from(won));
                }
                let points = &result.points_after;
                let (place, weight) = match &result.continuation {
                    RoundContinuation::Finished(game) => (game.rankings[us].place, 1_000_000),
                    _ => (
                        1 + points
                            .seats()
                            .iter()
                            .filter(|&&s| placement::ahead(v, points, s))
                            .count() as u8,
                        4000,
                    ),
                };
                let rank = match objective {
                    Objective::FirstPlace => i64::from(place == 1),
                    Objective::AveragePlace => -i64::from(place),
                    Objective::AvoidLast => -i64::from(usize::from(place) == mode.player_count()),
                    Objective::WinHand => unreachable!(),
                };
                return Some(i64::from(points[us]) - i64::from(v.points?[us]) + weight * rank);
            }
        }
    }
    None
}

pub(super) fn best(
    v: &PlayerView,
    actions: &[Action],
    base: &Action,
    cfg: StrategyConfig,
) -> Option<Action> {
    let (Action::Riichi(t) | Action::Discard(t)) = base else {
        return None;
    };
    let r = v.round.as_ref()?;
    if cfg.samples == 0 || r.players.values().any(|p| p.riichi.is_active()) {
        return None;
    }
    let d = v.discard_analysis()?;
    let target = d.after_discard(t.tile_type())?.shanten();
    let unseen = v.remaining_invisible()?;
    let mut ranked = Vec::new();
    for option in actions {
        let Action::Discard(cut) = *option else {
            continue;
        };
        let child = d.after_discard(cut.tile_type())?;
        if child.shanten() != target {
            continue;
        }
        ranked.push((
            child.remaining_ukeire_count(&unseen),
            !v.config.agari.is_aka(cut),
            cut,
        ));
    }
    ranked.sort_by_key(|&(width, regular, _)| std::cmp::Reverse((width, regular)));
    let mut candidates = vec![base.clone()];
    let mut seen = [false; 34];
    seen[t.tile_type().index()] = true;
    if matches!(base, Action::Riichi(_)) && actions.contains(&Action::Discard(*t)) {
        candidates.push(Action::Discard(*t));
    }
    for (_, _, cut) in ranked {
        let i = cut.tile_type().index();
        if seen[i] {
            continue;
        }
        seen[i] = true;
        let riichi = Action::Riichi(cut);
        candidates.push(
            if cfg.riichi && matches!(base, Action::Riichi(_)) && actions.contains(&riichi) {
                riichi
            } else {
                Action::Discard(cut)
            },
        );
        if candidates.len() == 3 {
            break;
        }
    }
    if candidates.len() < 2 {
        return None;
    }
    let mut rng = Stream(cfg.seed);
    let mut scores = vec![0i64; candidates.len()];
    for _ in 0..cfg.samples {
        let game = sample(v, actions, &mut rng)?;
        for (score, action) in scores.iter_mut().zip(&candidates) {
            *score += trial(game.clone(), v, action.clone(), cfg.objective)?;
        }
    }
    let best = scores.iter().max()?;
    candidates
        .get(scores.iter().position(|score| score == best)?)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::super::StrategyBot;
    use super::*;
    use crate::core::{GameMode, Seat};
    use crate::engine::LegalOptions;
    use crate::rules::{GameConfig, GameLength};

    fn opening(mode: GameMode) -> PlayerView {
        let mut game = Engine::new(GameConfig::majsoul(mode, GameLength::Tonpuu)).unwrap();
        let mut tiles: Vec<_> = mode.tile_set().tiles().collect();
        Stream(42).shuffle(&mut tiles);
        let step = game.submit(GameMessage::Wall {
            window_id: WindowId::new(1),
            wall: Wall::new(tiles).unwrap(),
        });
        assert_eq!(step.status, SubmitStatus::Accepted);
        game.view_for(Seat::EAST).unwrap()
    }

    #[test]
    fn samples_preserve_observer_and_vary_hidden_tiles() {
        for mode in [GameMode::ThreePlayer, GameMode::FourPlayer] {
            let v = opening(mode);
            let LegalOptions::Actions(a) = &v.options else {
                panic!()
            };
            let mut rng = Stream(45);
            let first = sample(&v, a, &mut rng).unwrap();
            let second = sample(&v, a, &mut rng).unwrap();
            assert_eq!(first.view_for(v.observer).unwrap(), v);
            assert_eq!(second.view_for(v.observer).unwrap(), v);
            assert_ne!(
                first.view_for(Seat::SOUTH).unwrap(),
                second.view_for(Seat::SOUTH).unwrap()
            );
            assert_eq!(first, sample(&v, a, &mut Stream(45)).unwrap());
            let view = first.state().round_view().unwrap();
            let mut held: Vec<_> = view
                .players
                .values()
                .flat_map(|p| p.hand.tiles())
                .copied()
                .collect();
            let Phase::Action(ActionPhase {
                turn: ActionTurn::AfterDraw { drawn_tile, .. },
                ..
            }) = view.phase
            else {
                panic!()
            };
            held.push(*drawn_tile);
            held.sort();
            let mut dealt = view.wall.tiles()[..held.len()].to_vec();
            dealt.sort();
            assert_eq!(held, dealt);
        }
    }

    #[test]
    fn samples_after_calls_and_replacement_draws() {
        let cfg = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Tonpuu);
        let mut with_meld = false;
        let mut with_kita = false;
        let bot = StrategyBot::new(StrategyConfig {
            riichi: false,
            ..Default::default()
        });
        crate::bot::evaluate(&cfg, 42, 1, |_, v| {
            if let LegalOptions::Actions(actions) = &v.options {
                let r = v.round.as_ref().unwrap();
                let meld = r.players.values().any(|p| !p.melds.is_empty());
                let kita = r.players.values().any(|p| !p.kita.is_empty());
                if (!with_meld && meld) || (!with_kita && kita) {
                    let simulated = sample(v, actions, &mut Stream(10)).unwrap();
                    assert_eq!(&simulated.view_for(v.observer).unwrap(), v);
                    with_meld |= meld;
                    with_kita |= kita;
                }
            }
            bot.choose(v)
        })
        .unwrap();
        assert!(with_meld && with_kita);
    }

    #[test]
    fn reproducible_engine_decisions_and_incomplete_view_fallback() {
        let mut v = opening(GameMode::FourPlayer);
        let LegalOptions::Actions(a) = &v.options else {
            panic!()
        };
        let Some(Choice::Action(base)) = StrategyBot::default().choose(&v) else {
            panic!()
        };
        let cfg = StrategyConfig {
            samples: 2,
            seed: 20,
            ..Default::default()
        };
        let game = sample(&v, a, &mut Stream(20)).unwrap();
        assert!(trial(game, &v, base.clone(), cfg.objective).is_some());
        let selected = best(&v, a, &base, cfg).expect("completed paired trials");
        assert!(a.contains(&selected));
        assert_eq!(
            StrategyBot::new(cfg).choose(&v),
            Some(Choice::Action(selected))
        );
        v.points = None;
        assert!(best(&v, a, &base, cfg).is_none());
        assert_eq!(
            StrategyBot::new(cfg).choose(&v),
            StrategyBot::default().choose(&v)
        );
    }
}

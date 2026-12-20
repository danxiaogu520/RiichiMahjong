use crate::engine::{ExactPoints, RoundContinuation};

use super::Record;

/// Comparison against the replay's reported final raw points and placement scores.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GameEndAudit {
    pub points_checked: usize,
    pub scores_checked: usize,
    pub differences: Vec<String>,
    pub unavailable: Vec<String>,
}

impl GameEndAudit {
    /// Returns `true` when at least one end-of-game field was verified for all seats with zero differences.
    pub fn is_verified(&self) -> bool {
        (self.points_checked > 0 || self.scores_checked > 0)
            && self.differences.is_empty()
            && self.unavailable.is_empty()
    }
}

pub(super) fn audit_game_end(
    replay: &Record,
    continuation: Option<&RoundContinuation>,
) -> GameEndAudit {
    let mut audit = GameEndAudit::default();
    if let Some(recorded) = &replay.result {
        match continuation {
            Some(RoundContinuation::Finished(calculated)) if recorded == calculated.as_ref() => {}
            Some(_) => audit
                .differences
                .push("recorded game result differs from calculated result".into()),
            None => audit
                .unavailable
                .push("cannot check recorded game result".into()),
        }
    }
    if replay.result.is_none()
        && !replay
            .players
            .values()
            .any(|p| p.final_points.is_some() || p.final_score.is_some())
    {
        audit
            .unavailable
            .push("recorded game-end points and scores are missing".into());
        return audit;
    }
    let Some(continuation) = continuation else {
        audit
            .unavailable
            .push("last round settlement could not be calculated".into());
        return audit;
    };
    let RoundContinuation::Finished(result) = continuation else {
        audit
            .differences
            .push("replay reports final results but another round is required".into());
        return audit;
    };
    if result.points.mode() != replay.players.mode() {
        audit
            .differences
            .push("recorded final results have the wrong player count".into());
        return audit;
    }

    let exact = replay.result.as_ref() == Some(result.as_ref());
    for (seat, player) in replay.players.iter() {
        // The exact result was compared above. Count each seat once, and
        // still check every redundant representation supplied by the source.
        if exact {
            audit.points_checked += 1;
            audit.scores_checked += 1;
        } else {
            audit.points_checked += usize::from(player.final_points.is_some());
            audit.scores_checked += usize::from(player.final_score.is_some());
        }
        let index = seat.index();
        if player.seat != seat {
            audit
                .differences
                .push(format!("incorrect player identity at seat {index}"));
        }
        if let Some(recorded) = player.final_points {
            let calculated = result.points[seat];
            if recorded != calculated {
                audit.differences.push(format!(
                    "final points for seat {index}: recorded {recorded}, calculated {calculated}"
                ));
            }
        }
        if let Some(recorded) = &player.final_score {
            let calculated = result.rankings[seat].score;
            if !matches_score(recorded, calculated) {
                audit.differences.push(format!(
                    "final placement score for seat {index}: recorded {recorded} (thousand points), calculated {}/{} points",
                    calculated.numerator, calculated.denominator
                ));
            }
        }
    }
    if (1..replay.players.len()).contains(&audit.points_checked) {
        audit
            .unavailable
            .push("recorded final points are missing for some seats".into());
    }
    if (1..replay.players.len()).contains(&audit.scores_checked) {
        audit
            .unavailable
            .push("recorded final placement scores are missing for some seats".into());
    }
    audit
}

fn matches_score(recorded: &str, calculated: ExactPoints) -> bool {
    let Some((numerator, scale)) = parse_decimal(recorded) else {
        return false;
    };
    let recorded_points = numerator.checked_mul(1000 * i128::from(calculated.denominator.get()));
    let calculated_points = i128::from(calculated.numerator).checked_mul(scale);
    matches!((recorded_points, calculated_points), (Some(a), Some(b)) if a == b)
}

fn parse_decimal(text: &str) -> Option<(i128, i128)> {
    let text = text.trim();
    let negative = text.starts_with('-');
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let fraction = fraction.trim_end_matches('0');
    let scale = 10_i128.checked_pow(fraction.len().try_into().ok()?)?;
    let whole: i128 = whole.parse().ok()?;
    let fraction: i128 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().ok()?
    };
    let numerator = whole.checked_mul(scale)?.checked_add(fraction)?;
    Some((if negative { -numerator } else { numerator }, scale))
}

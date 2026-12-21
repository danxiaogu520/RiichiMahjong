use serde::{Deserialize, Serialize};

use crate::core::TileType;
use crate::rules::AgariRules;

use super::shape::WaitKind;
use super::yaku::{AgariContextView, GroupKind, HandFacts};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FuResult {
    Calculated {
        items: Vec<FuItem>,
        raw: u16,
        rounded: u16,
    },
    Fixed {
        reason: FixedFuReason,
        fu: u16,
    },
    NotApplicable,
}

impl FuResult {
    pub fn scoring_fu(&self) -> Option<u16> {
        match self {
            Self::Calculated { rounded, .. } => Some(*rounded),
            Self::Fixed { fu, .. } => Some(*fu),
            Self::NotApplicable => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FuItem {
    pub reason: FuReason,
    pub fu: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FuReason {
    Base,
    ClosedRon,
    Tsumo,
    Triplet {
        tile_type: TileType,
        open: bool,
    },
    Kan {
        tile_type: TileType,
        open: bool,
    },
    ValuePair {
        tile_type: TileType,
        round_wind: bool,
        seat_wind: bool,
    },
    Wait {
        kind: WaitKind,
    },
    MinimumRon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixedFuReason {
    Chiitoitsu,
    PinfuTsumo,
}

#[derive(Clone, Copy)]
enum FuValue {
    Raw(u16),
    Fixed(FixedFuReason, u16),
}

impl FuValue {
    fn scoring(self) -> u16 {
        match self {
            Self::Raw(raw) => raw.div_ceil(10) * 10,
            Self::Fixed(_, fu) => fu,
        }
    }
}

fn visit_fu(
    facts: &HandFacts,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
    mut emit: impl FnMut(FuItem),
) -> FuValue {
    if facts.chiitoitsu {
        return FuValue::Fixed(FixedFuReason::Chiitoitsu, 25);
    }
    let tsumo = context.method.is_tsumo();
    if tsumo && facts.is_pinfu(context, rules) {
        return FuValue::Fixed(FixedFuReason::PinfuTsumo, 20);
    }

    let mut raw = 0;
    let mut add = |reason, fu| {
        raw += fu;
        emit(FuItem { reason, fu });
    };
    add(FuReason::Base, 20);
    if tsumo {
        add(FuReason::Tsumo, 2);
    } else if facts.closed {
        add(FuReason::ClosedRon, 10);
    }
    for group in facts.groups() {
        let tile_type = group.tile_type;
        let open = group.open;
        let (reason, mut fu) = match group.kind {
            GroupKind::Sequence => continue,
            GroupKind::Triplet => (FuReason::Triplet { tile_type, open }, 2),
            GroupKind::Kan => (FuReason::Kan { tile_type, open }, 8),
        };
        if !open {
            fu *= 2;
        }
        if tile_type.is_terminal_or_honor() {
            fu *= 2;
        }
        add(reason, fu);
    }
    if let Some(pair) = facts.pair {
        let fu = facts.pair_fu(context, rules);
        if fu != 0 {
            add(
                FuReason::ValuePair {
                    tile_type: pair,
                    round_wind: pair == context.round_wind,
                    seat_wind: pair == context.seat_wind,
                },
                fu,
            );
        }
    }
    if matches!(
        facts.wait,
        WaitKind::Kanchan | WaitKind::Penchan | WaitKind::Tanki
    ) {
        add(FuReason::Wait { kind: facts.wait }, 2);
    }
    if !tsumo && !facts.closed && raw == 20 {
        emit(FuItem {
            reason: FuReason::MinimumRon,
            fu: 10,
        });
        raw = 30;
    }
    FuValue::Raw(raw)
}

pub(super) fn scalar_fu(
    facts: &HandFacts,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
) -> u16 {
    visit_fu(facts, context, rules, |_| {}).scoring()
}

pub(super) fn calculate_fu(
    facts: &HandFacts,
    context: &AgariContextView<'_>,
    rules: &AgariRules,
) -> FuResult {
    let mut items = Vec::new();
    let value = visit_fu(facts, context, rules, |item| items.push(item));
    match value {
        FuValue::Fixed(reason, fu) => FuResult::Fixed { reason, fu },
        FuValue::Raw(raw) => FuResult::Calculated {
            items,
            raw,
            rounded: value.scoring(),
        },
    }
}

use crate::rules::{AgariRules, KazoeLimit};

use super::fu::FuResult;
use super::yaku::HanResult;

pub(super) fn regular_points(han: u128, fu: u16, rules: &AgariRules) -> u32 {
    match han {
        0 => 0,
        1..=4 => {
            if rules.kiriage_mangan && matches!((han, fu), (4, 30) | (3, 60)) {
                2000
            } else {
                (u32::from(fu) << (2 + han)).min(2000)
            }
        }
        5 => 2000,
        6..=7 => 3000,
        8..=10 => 4000,
        11..=12 => 6000,
        _ => match rules.kazoe_limit {
            KazoeLimit::Sanbaiman => 6000,
            KazoeLimit::Yakuman => 8000,
        },
    }
}

pub(super) fn base_points(han: &HanResult, fu: &FuResult, rules: &AgariRules) -> u32 {
    match han {
        HanResult::Yakuman { items } => {
            8000 * items
                .iter()
                .map(|item| u32::from(item.multiplier))
                .sum::<u32>()
        }
        HanResult::Regular { .. } => match fu.scoring_fu() {
            Some(fu) => regular_points(han.total_han().expect("regular han result"), fu, rules),
            // 独立人和满贯是唯一不计符的普通翻结果。
            None => 2000,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::GameMode;
    use crate::rules::{GameConfig, GameLength};

    #[test]
    fn basic_points_thresholds_and_caps() {
        let mut rules = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan).agari;
        rules.kiriage_mangan = false;
        for (han, fu, points) in [
            (1, 30, 240),
            (2, 25, 400),
            (3, 60, 1920),
            (4, 30, 1920),
            (3, 70, 2000),
            (4, 40, 2000),
            (5, 20, 2000),
            (6, 20, 3000),
            (7, 40, 3000),
            (8, 25, 4000),
            (10, 40, 4000),
            (11, 30, 6000),
            (12, 30, 6000),
        ] {
            assert_eq!(regular_points(han, fu, &rules), points, "{han} han {fu} fu");
        }

        rules.kiriage_mangan = true;
        assert_eq!(regular_points(4, 30, &rules), 2000);
        assert_eq!(regular_points(3, 60, &rules), 2000);
        assert_eq!(regular_points(4, 25, &rules), 1600);
        for han in [13, 26, 50] {
            rules.kazoe_limit = KazoeLimit::Sanbaiman;
            assert_eq!(regular_points(han, 30, &rules), 6000);
            rules.kazoe_limit = KazoeLimit::Yakuman;
            assert_eq!(regular_points(han, 30, &rules), 8000);
        }
    }
}

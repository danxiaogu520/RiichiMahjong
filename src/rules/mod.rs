//! Complete, validated rule configuration and 18 built-in presets for 4-player and 3-player
//! Riichi Mahjong matches.

mod agari;
mod end;
mod play;
mod presets;
mod ranking;
mod settlement;
mod validate;

pub use crate::core::GameMode;
pub use agari::{
    AgariRules, AkaDora, AkaTileSet, DealerOpening, DoubleYakumanRules, KazoeLimit, PairFu, UraDora,
};
pub use end::{
    DealerRepeat, DealerStop, EndRules, FinalRiichiSticks, LastDealerRules, RiichiStickSplit, Tobi,
};
pub use play::{
    AbortiveDrawRules, FuritenEnd, KanDora, KanRevealPoint, KuikaeBan, PlayRules, RiichiAnkan,
    RiichiRules, RiichiWall, RonClaims, TenpaiTiles,
};
pub use presets::{FourPlayerPreset, RulePreset, ThreePlayerPreset};
pub use ranking::{
    FloatingBonus, PlacementBonus, PlacementRow, RankTies, RankingRules, TieRemainder,
};
pub use settlement::{
    HonbaPayers, HonbaRules, MultiRonHonba, MultiRonRiichiSticks, PaoHonba, PaoPriorSets,
    PaoRonPayment, PaoRules, PaoScope, RonHonba, SettlementRules, TsumoHonba,
};
pub use validate::{AbortiveDrawKind, RulesError};

use serde::{Deserialize, Serialize};

/// Complete match configuration frozen at game start. Game records persist all expanded fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameConfig {
    pub mode: GameMode,
    pub length: GameLength,
    /// Initial points dealt to each seat at the start of the match.
    pub starting_points: i32,
    pub agari: AgariRules,
    pub play: PlayRules,
    pub settlement: SettlementRules,
    pub end: EndRules,
    pub ranking: RankingRules,
}

/// Scheduled match length. Unchanged if the match enters sudden-death extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameLength {
    /// Tonpuu / East-only match (one wind round).
    Tonpuu,
    /// Hanchan / East-South match (two wind rounds).
    Hanchan,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn optional_numbers_require_an_explicit_field() {
        let mut config = GameConfig::mu_cup();
        config.length = GameLength::Tonpuu;
        let encoded = serde_json::to_value(&config).expect("serialize config");
        assert_eq!(encoded["mode"], json!("four_player"));
        assert_eq!(encoded["length"], json!("tonpuu"));

        for (parent, field) in [
            ("/play/riichi", "min_points"),
            ("/settlement", "honba"),
            ("/end", "target_points"),
        ] {
            let mut missing = encoded.clone();
            let removed = missing
                .pointer_mut(parent)
                .and_then(Value::as_object_mut)
                .expect("configuration object")
                .remove(field);

            assert_eq!(removed, Some(Value::Null), "{parent}/{field}");
            let error = serde_json::from_value::<GameConfig>(missing)
                .expect_err("missing optional field must fail");
            assert!(error.to_string().contains(field), "{error}");
        }

        let decoded: GameConfig = serde_json::from_value(encoded).expect("explicit null is valid");
        assert_eq!(decoded, config);
        assert_eq!(decoded.validate(), Ok(()));
    }

    #[test]
    fn unknown_fields_are_rejected_at_every_configuration_level() {
        let encoded = serde_json::to_value(GameConfig::majsoul(
            GameMode::FourPlayer,
            GameLength::Hanchan,
        ))
        .expect("serialize config");
        for path in [
            "",
            "/agari",
            "/agari/double_yakuman",
            "/play",
            "/play/riichi",
            "/play/abortive_draw",
            "/play/kan_dora/delayed_open",
            "/settlement",
            "/settlement/honba",
            "/settlement/pao",
            "/settlement/pao/honba",
            "/settlement/pao/honba/single",
            "/settlement/pao/honba/composite",
            "/end",
            "/end/last_dealer",
            "/ranking",
        ] {
            let mut invalid = encoded.clone();
            invalid
                .pointer_mut(path)
                .and_then(Value::as_object_mut)
                .expect("configuration object")
                .insert("unexpected".into(), Value::Null);
            assert!(
                serde_json::from_value::<GameConfig>(invalid).is_err(),
                "unknown field at {path}"
            );
        }

        let mut floating =
            serde_json::to_value(GameConfig::jpml_official()).expect("serialize JPML config");
        floating["ranking"]["placement"]["by_floating_count"]["extra"] = json!(1);
        assert!(serde_json::from_value::<GameConfig>(floating).is_err());
    }

    #[test]
    fn unknown_tags_and_malformed_payloads_are_rejected() {
        assert!(serde_json::from_value::<GameMode>(json!("two_player")).is_err());
        assert!(serde_json::from_value::<GameLength>(json!("four_winds")).is_err());
        assert!(serde_json::from_value::<GameLength>(json!("Hanchan")).is_err());
        assert!(serde_json::from_value::<RonClaims>(json!("first_message")).is_err());
        assert!(serde_json::from_value::<KanDora>(json!({
            "delayed_open": { "reveal_on_tsumo": false }
        }))
        .is_err());
        assert!(serde_json::from_value::<PlacementBonus>(json!({"fixed": [1, 2]})).is_err());
        assert!(
            serde_json::from_value::<PlacementBonus>(json!({"fixed": [1, 2, 3, 4, 5]})).is_err()
        );
        assert!(serde_json::from_value::<PlacementBonus>(json!({
            "by_floating_count": {"threshold": 30000, "by_count": [[0, 0, 0, 0]]}
        }))
        .is_err());
        assert!(serde_json::from_value::<PlacementBonus>(json!({
            "by_floating_count": {
                "threshold": 30000,
                "by_count": [[0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0]]
            }
        }))
        .is_err());
        assert!(serde_json::from_value::<RulePreset>(json!({"three_player": "m_league"})).is_err());

        let mut invalid = serde_json::to_value(GameConfig::ema()).expect("serialize EMA config");
        invalid["settlement"]["honba"]["ron"] = json!(-1);
        assert!(serde_json::from_value::<GameConfig>(invalid).is_err());
    }

    #[test]
    fn wire_tags_preserve_domain_names_and_external_payloads() {
        let config = serde_json::to_value(GameConfig::majsoul(
            GameMode::FourPlayer,
            GameLength::Hanchan,
        ))
        .expect("serialize config");
        assert_eq!(config["mode"], json!("four_player"));
        assert_eq!(config["length"], json!("hanchan"));
        assert_eq!(config["agari"]["kita"], json!(false));
        assert_eq!(config["agari"]["dealer_opening"], json!("fourteen_tiles"));
        assert_eq!(
            config["play"]["kan_dora"],
            json!({
                "delayed_open": {
                    "reveal_on_tsumo": false,
                    "reveal_previous": "before_next_declaration"
                }
            })
        );
        assert_eq!(
            config["play"]["abortive_draw"]["four_wind_discards"],
            json!(true)
        );
        assert_eq!(config["end"]["repeat_on_dealer_agari"], json!(true));
        assert_eq!(
            config["end"]["last_dealer"]["on_agari"],
            json!("first_at_target")
        );
        assert_eq!(
            config["settlement"]["pao"]["scope"],
            json!("triggering_yakuman")
        );
        assert_eq!(
            config["settlement"]["pao"]["ron_payment"],
            json!("split_with_source_seat")
        );
        assert_eq!(
            serde_json::to_value(MultiRonRiichiSticks::SplitWholeSticks).expect("serialize split"),
            json!("split_whole_sticks")
        );
        assert_eq!(
            serde_json::to_value(FinalRiichiSticks::ShareFirst(RiichiStickSplit::ByStick))
                .expect("serialize final riichi sticks"),
            json!({"share_first": "by_stick"})
        );
        assert_eq!(
            serde_json::to_value(RonHonba::SourceSeat).expect("serialize payer"),
            json!("source_seat")
        );

        let three_player = serde_json::to_value(GameConfig::majsoul(
            GameMode::ThreePlayer,
            GameLength::Tonpuu,
        ))
        .expect("serialize 3p config");
        assert_eq!(three_player["mode"], json!("three_player"));
        assert_eq!(three_player["length"], json!("tonpuu"));
        assert_eq!(three_player["agari"]["kita"], json!(true));
        assert_eq!(
            three_player["ranking"]["placement"],
            json!({"fixed": [15000, 0, -15000]})
        );
    }
}

use super::{Tile, TileType};
use serde::{Deserialize, Serialize};

/// An action submitted on the player's own turn. Legality against the active window,
/// hand, and melds is enforced by the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Discard(Tile),
    Riichi(Tile),
    Tsumo,
    Ankan(TileType),
    Kakan { tile: Tile, meld_index: usize },
    Kita(Tile),
    KyuushuKyuuhai,
}

/// A response to another player's discard, kan, or kita declaration.
/// `tiles` contains only the physical tiles contributed from the responder's own hand.
///
/// This type stores the submitted choice itself; legality is adjudicated by the engine
/// so game records can also preserve rejected submissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    Pass,
    Ron,
    Chi { tiles: [Tile; 2] },
    Pon { tiles: [Tile; 2] },
    Minkan { tiles: [Tile; 3] },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::test_support::{assert_round_trip, tile};
    use serde_json::json;

    #[test]
    fn all_actions_use_external_snake_case_tags() {
        let tile = tile(TileType::PIN_5, 0);
        for (action, expected) in [
            (Action::Discard(tile), json!({"discard": 52})),
            (Action::Riichi(tile), json!({"riichi": 52})),
            (Action::Tsumo, json!("tsumo")),
            (Action::Ankan(TileType::EAST), json!({"ankan": 27})),
            (
                Action::Kakan {
                    tile,
                    meld_index: 2,
                },
                json!({"kakan": {"tile": 52, "meld_index": 2}}),
            ),
            (Action::Kita(tile), json!({"kita": 52})),
            (Action::KyuushuKyuuhai, json!("kyuushu_kyuuhai")),
        ] {
            assert_eq!(
                serde_json::to_value(&action).expect("serialize action"),
                expected
            );
            assert_round_trip(&action);
        }
    }

    #[test]
    fn all_responses_keep_exact_physical_tiles() {
        let a = tile(TileType::MAN_1, 0);
        let b = tile(TileType::MAN_1, 1);
        let c = tile(TileType::MAN_1, 2);
        let d = tile(TileType::MAN_2, 0);
        for (response, expected) in [
            (Response::Pass, json!("pass")),
            (Response::Ron, json!("ron")),
            (
                Response::Chi { tiles: [d, a] },
                json!({"chi": {"tiles": [4, 0]}}),
            ),
            (
                Response::Pon { tiles: [b, a] },
                json!({"pon": {"tiles": [1, 0]}}),
            ),
            (
                Response::Minkan { tiles: [c, b, a] },
                json!({"minkan": {"tiles": [2, 1, 0]}}),
            ),
        ] {
            assert_eq!(
                serde_json::to_value(&response).expect("serialize response"),
                expected
            );
            assert_round_trip(&response);
        }
    }

    #[test]
    fn rejects_unknown_tags_fields_bad_ids_and_wrong_array_lengths() {
        for json in [
            r#""Tsumo""#,
            r#"{"discard":136}"#,
            r#"{"ankan":34}"#,
            r#"{"kakan":{"tile":0,"index":0}}"#,
            r#"{"kakan":{"tile":0,"meld_index":0,"extra":true}}"#,
            r#"{"kakan":{"tile":0}}"#,
        ] {
            assert!(serde_json::from_str::<Action>(json).is_err(), "{json}");
        }
        for json in [
            r#""Pass""#,
            r#"{"chi":{"tiles":[0]}}"#,
            r#"{"pon":{"tiles":[0,1,2]}}"#,
            r#"{"minkan":{"tiles":[0,1,256]}}"#,
            r#"{"chi":{"tiles":[0,4],"called":8}}"#,
        ] {
            assert!(serde_json::from_str::<Response>(json).is_err(), "{json}");
        }
    }

    #[test]
    fn a_well_formed_but_illegal_submission_can_be_recorded() {
        let submitted: Response =
            serde_json::from_str(r#"{"pon":{"tiles":[0,0]}}"#).expect("decodable choice");
        assert_round_trip(&submitted);
        let tile = tile(TileType::MAN_1, 0);
        assert_round_trip(&Action::Kakan {
            tile,
            meld_index: 99,
        });
    }
}

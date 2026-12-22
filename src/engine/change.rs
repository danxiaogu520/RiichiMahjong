use serde::{Deserialize, Serialize};

use crate::core::{Discard, Hand, Meld, Response, Seat, SeatMap, Tile, TileType};

use super::state::{
    read_kyoku, read_round_wind, EndReason, EndResult, FuritenState, GameResult, KanProposal,
    RiichiKind, RiichiSticks, WindowId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscardRef {
    pub seat: Seat,
    pub discard_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum GameChange {
    RoundStarted {
        #[serde(deserialize_with = "read_round_wind")]
        round_wind: TileType,
        #[serde(deserialize_with = "read_kyoku")]
        kyoku: u8,
        honba: u16,
        points: SeatMap<i32>,
        riichi_sticks: RiichiSticks,
        initial_hands: SeatMap<Hand>,
        initial_dora_indicator: Tile,
    },
    DoraIndicatorRevealed {
        dora_indicator: Tile,
    },
    TileDrawn {
        seat: Seat,
        tile: Tile,
        rinshan: bool,
    },
    TileDiscarded {
        seat: Seat,
        discard_index: usize,
        discard: Discard,
    },
    ResponseLocked {
        window_id: WindowId,
        seat: Seat,
        response: Response,
    },
    RiichiDeclared {
        seat: Seat,
        declaration: usize,
    },
    RiichiEstablished {
        seat: Seat,
        kind: RiichiKind,
        declaration: usize,
    },
    IppatsuEnded {
        seat: Seat,
    },
    FuritenChanged {
        seat: Seat,
        furiten: FuritenState,
    },
    ChiPonEstablished {
        seat: Seat,
        meld_index: usize,
        meld: Meld,
        called_discard: DiscardRef,
    },
    KanDeclared {
        seat: Seat,
        proposal: KanProposal,
    },
    KanEstablished {
        seat: Seat,
        meld_index: usize,
        meld: Meld,
        #[serde(deserialize_with = "Option::<DiscardRef>::deserialize")]
        called_discard: Option<DiscardRef>,
    },
    KitaDeclared {
        seat: Seat,
        tile: Tile,
    },
    KitaEstablished {
        seat: Seat,
        tile: Tile,
    },
    RoundEnded {
        reason: EndReason,
        result: EndResult,
    },
    RoundReady {
        #[serde(deserialize_with = "read_round_wind")]
        round_wind: TileType,
        #[serde(deserialize_with = "read_kyoku")]
        kyoku: u8,
        honba: u16,
    },
    GameEnded {
        result: GameResult,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::ankan;

    #[test]
    fn established_kan_has_an_explicit_nullable_discard_reference() {
        let change = GameChange::KanEstablished {
            seat: Seat::EAST,
            meld_index: 0,
            meld: ankan(TileType::NORTH),
            called_discard: None,
        };
        let mut value = serde_json::to_value(&change).unwrap();
        assert_eq!(
            serde_json::from_value::<GameChange>(value.clone()).unwrap(),
            change
        );
        value["kan_established"]
            .as_object_mut()
            .unwrap()
            .remove("called_discard");
        assert!(serde_json::from_value::<GameChange>(value).is_err());
    }

    #[test]
    fn round_ready_validates_position() {
        let value = serde_json::to_value(GameChange::RoundReady {
            round_wind: TileType::SOUTH,
            kyoku: 4,
            honba: 1,
        })
        .unwrap();
        let mut invalid = value.clone();
        invalid["round_ready"]["kyoku"] = serde_json::json!(5);
        assert!(serde_json::from_value::<GameChange>(invalid).is_err());
        let mut invalid = value;
        invalid["round_ready"]["round_wind"] = serde_json::to_value(TileType::HAKU).unwrap();
        assert!(serde_json::from_value::<GameChange>(invalid).is_err());
    }
}

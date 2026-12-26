use prost::Message;

use crate::core::GameMode;
use crate::rules::GameLength;

use crate::import::model::{Record, RecordSource, ReplayYaku};
use crate::import::util::decompress_with_limit;
use crate::import::ReplayError;

use super::convert::{
    build_record, format_result_score, MajsoulAction, MajsoulHule, MajsoulMeta, MajsoulPlayerMeta,
};

#[derive(Clone, PartialEq, Message)]
struct Wrapper {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(bytes = "vec", tag = "2")]
    data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
struct ResGameRecord {
    #[prost(message, optional, tag = "3")]
    head: Option<RecordGame>,
    #[prost(bytes = "vec", tag = "4")]
    data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
struct RecordGame {
    #[prost(string, tag = "1")]
    uuid: String,
    #[prost(message, optional, tag = "5")]
    config: Option<ProtoGameConfig>,
    #[prost(message, repeated, tag = "11")]
    accounts: Vec<AccountInfo>,
    #[prost(message, optional, tag = "12")]
    result: Option<GameEndResult>,
}

#[derive(Clone, PartialEq, Message)]
struct ProtoGameConfig {
    #[prost(message, optional, tag = "2")]
    mode: Option<ProtoGameMode>,
    #[prost(message, optional, tag = "3")]
    meta: Option<ProtoGameMetaData>,
}

#[derive(Clone, PartialEq, Message)]
struct ProtoGameMode {
    #[prost(uint32, tag = "1")]
    mode: u32,
}

#[derive(Clone, PartialEq, Message)]
struct ProtoGameMetaData {
    #[prost(uint32, tag = "2")]
    mode_id: u32,
}

#[derive(Clone, PartialEq, Message)]
struct AccountInfo {
    #[prost(uint32, tag = "1")]
    account_id: u32,
    #[prost(uint32, tag = "2")]
    seat: u32,
    #[prost(string, tag = "3")]
    nickname: String,
}

#[derive(Clone, PartialEq, Message)]
struct GameEndResult {
    #[prost(message, repeated, tag = "1")]
    players: Vec<PlayerItem>,
}

#[derive(Clone, PartialEq, Message)]
struct PlayerItem {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(int32, tag = "2")]
    total_point: i32,
    #[prost(int32, tag = "3")]
    part_point_1: i32,
}

#[derive(Clone, PartialEq, Message)]
struct GameDetailRecords {
    #[prost(bytes = "vec", repeated, tag = "1")]
    records: Vec<Vec<u8>>,
    #[prost(uint32, tag = "2")]
    version: u32,
    #[prost(message, repeated, tag = "3")]
    actions: Vec<GameAction>,
}

#[derive(Clone, PartialEq, Message)]
struct GameAction {
    #[prost(uint32, tag = "2")]
    r#type: u32,
    #[prost(bytes = "vec", tag = "3")]
    result: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
struct LiQiSuccess {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(bool, tag = "4")]
    failed: bool,
}

#[derive(Clone, PartialEq, Message)]
struct RecordNewRound {
    #[prost(uint32, tag = "1")]
    chang: u32,
    #[prost(uint32, tag = "2")]
    ju: u32,
    #[prost(uint32, tag = "3")]
    ben: u32,
    #[prost(string, tag = "4")]
    dora: String,
    #[prost(int32, repeated, tag = "5")]
    scores: Vec<i32>,
    #[prost(uint32, tag = "6")]
    liqibang: u32,
    #[prost(string, repeated, tag = "7")]
    tiles0: Vec<String>,
    #[prost(string, repeated, tag = "8")]
    tiles1: Vec<String>,
    #[prost(string, repeated, tag = "9")]
    tiles2: Vec<String>,
    #[prost(string, repeated, tag = "10")]
    tiles3: Vec<String>,
    #[prost(string, tag = "14")]
    paishan: String,
    #[prost(string, repeated, tag = "16")]
    doras: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
struct RecordDealTile {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(string, tag = "2")]
    tile: String,
    #[prost(message, optional, tag = "5")]
    liqi: Option<LiQiSuccess>,
    #[prost(string, repeated, tag = "6")]
    doras: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
struct RecordDiscardTile {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(string, tag = "2")]
    tile: String,
    #[prost(bool, tag = "3")]
    is_liqi: bool,
    #[prost(bool, tag = "5")]
    moqie: bool,
    #[prost(string, repeated, tag = "8")]
    doras: Vec<String>,
    #[prost(bool, tag = "9")]
    is_wliqi: bool,
}

#[derive(Clone, PartialEq, Message)]
struct RecordChiPengGang {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(uint32, tag = "2")]
    r#type: u32,
    #[prost(string, repeated, tag = "3")]
    tiles: Vec<String>,
    #[prost(uint32, repeated, tag = "4")]
    froms: Vec<u32>,
    #[prost(message, optional, tag = "5")]
    liqi: Option<LiQiSuccess>,
}

#[derive(Clone, PartialEq, Message)]
struct RecordAnGangAddGang {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(uint32, tag = "2")]
    r#type: u32,
    #[prost(string, tag = "3")]
    tiles: String,
    #[prost(string, repeated, tag = "6")]
    doras: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
struct RecordBaBei {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(string, repeated, tag = "6")]
    doras: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
struct RecordNewDora {
    #[prost(string, tag = "1")]
    dora: String,
}

#[derive(Clone, PartialEq, Message)]
struct FanInfo {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(uint32, tag = "2")]
    val: u32,
    #[prost(uint32, tag = "3")]
    id: u32,
}

#[derive(Clone, PartialEq, Message)]
struct HuleInfo {
    #[prost(string, tag = "3")]
    hu_tile: String,
    #[prost(uint32, tag = "4")]
    seat: u32,
    #[prost(bool, tag = "5")]
    zimo: bool,
    #[prost(string, repeated, tag = "9")]
    li_doras: Vec<String>,
    #[prost(bool, tag = "10")]
    yiman: bool,
    #[prost(uint32, tag = "11")]
    count: u32,
    #[prost(message, repeated, tag = "12")]
    fans: Vec<FanInfo>,
    #[prost(uint32, tag = "13")]
    fu: u32,
    #[prost(uint32, tag = "15")]
    point_rong: u32,
    #[prost(uint32, tag = "19")]
    point_sum: u32,
}

#[derive(Clone, PartialEq, Message)]
struct RecordHule {
    #[prost(message, repeated, tag = "1")]
    hules: Vec<HuleInfo>,
    #[prost(int32, repeated, tag = "3")]
    delta_scores: Vec<i32>,
    #[prost(string, repeated, tag = "7")]
    doras: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
struct NoTilePlayerInfo {
    #[prost(bool, tag = "3")]
    tingpai: bool,
}

#[derive(Clone, PartialEq, Message)]
struct NoTileScoreInfo {
    #[prost(int32, repeated, tag = "3")]
    delta_scores: Vec<i32>,
}

#[derive(Clone, PartialEq, Message)]
struct RecordNoTile {
    #[prost(bool, tag = "1")]
    liujumanguan: bool,
    #[prost(message, repeated, tag = "2")]
    players: Vec<NoTilePlayerInfo>,
    #[prost(message, repeated, tag = "3")]
    scores: Vec<NoTileScoreInfo>,
}

#[derive(Clone, PartialEq, Message)]
struct RecordLiuJu {
    #[prost(uint32, tag = "1")]
    r#type: u32,
    #[prost(uint32, tag = "3")]
    seat: u32,
    #[prost(message, optional, tag = "5")]
    liqi: Option<LiQiSuccess>,
}

/// Parses native Mahjong Soul Protobuf replay bytes (transparently handles gzip,
/// `Wrapper(.lq.ResGameRecord)`, `ResGameRecord`, `Wrapper(.lq.GameDetailRecords)`, and bare
/// `GameDetailRecords`, across both v0 `records` and v210715 `actions`).
pub fn parse_protobuf(bytes: &[u8]) -> Result<Record, ReplayError> {
    parse_protobuf_with_limit(bytes, None)
}

pub(in crate::import) fn parse_protobuf_with_limit(
    bytes: &[u8],
    limit: Option<usize>,
) -> Result<Record, ReplayError> {
    let raw = decompress_with_limit(bytes, limit)?;
    let (meta, detail) = unwrap_detail_records(&raw)?;

    let mut raw_wrappers: Vec<&[u8]> = Vec::new();
    if !detail.actions.is_empty() {
        for act in &detail.actions {
            if !act.result.is_empty() && (act.r#type == 1 || act.r#type == 0) {
                raw_wrappers.push(&act.result);
            }
        }
    } else {
        for rec in &detail.records {
            if !rec.is_empty() {
                raw_wrappers.push(rec);
            }
        }
    }

    if raw_wrappers.is_empty() {
        return Err(ReplayError::Protobuf(
            "GameDetailRecords has no action wrappers".into(),
        ));
    }

    let mut actions = Vec::with_capacity(raw_wrappers.len());
    for chunk in raw_wrappers {
        let wrapper = Wrapper::decode(chunk)
            .map_err(|e| ReplayError::Protobuf(format!("decode action Wrapper: {e}")))?;
        if let Some(action) = decode_action_wrapper(&wrapper.name, &wrapper.data)? {
            actions.push(action);
        }
    }

    build_record(meta, actions, RecordSource::MajsoulProtobuf)
}

fn unwrap_detail_records(bytes: &[u8]) -> Result<(MajsoulMeta, GameDetailRecords), ReplayError> {
    if let Ok(wrapper) = Wrapper::decode(bytes) {
        let short = short_name(&wrapper.name);
        if short == "ResGameRecord" {
            let res = ResGameRecord::decode(wrapper.data.as_slice())
                .map_err(|e| ReplayError::Protobuf(format!("decode ResGameRecord: {e}")))?;
            return unpack_res_game_record(res);
        }
        if short == "GameDetailRecords" {
            let detail = GameDetailRecords::decode(wrapper.data.as_slice())
                .map_err(|e| ReplayError::Protobuf(format!("decode GameDetailRecords: {e}")))?;
            return Ok((MajsoulMeta::default(), detail));
        }
    }

    if let Ok(res) = ResGameRecord::decode(bytes) {
        if res.head.is_some() || !res.data.is_empty() {
            if let Ok(unpacked) = unpack_res_game_record(res) {
                return Ok(unpacked);
            }
        }
    }

    let detail = GameDetailRecords::decode(bytes)
        .map_err(|e| ReplayError::Protobuf(format!("decode GameDetailRecords: {e}")))?;
    if detail.records.is_empty() && detail.actions.is_empty() {
        return Err(ReplayError::Protobuf(
            "empty GameDetailRecords payload".into(),
        ));
    }
    Ok((MajsoulMeta::default(), detail))
}

fn unpack_res_game_record(
    res: ResGameRecord,
) -> Result<(MajsoulMeta, GameDetailRecords), ReplayError> {
    if res.data.is_empty() {
        return Err(ReplayError::Protobuf(
            "ResGameRecord.data is empty (fetch external data_url bytes first)".into(),
        ));
    }
    let meta = res.head.map(extract_meta).unwrap_or_default();
    let detail = if let Ok(wrapper) = Wrapper::decode(res.data.as_slice()) {
        if short_name(&wrapper.name) == "GameDetailRecords" {
            GameDetailRecords::decode(wrapper.data.as_slice())
                .map_err(|e| ReplayError::Protobuf(format!("decode GameDetailRecords: {e}")))?
        } else {
            GameDetailRecords::decode(res.data.as_slice())
                .map_err(|e| ReplayError::Protobuf(format!("decode GameDetailRecords: {e}")))?
        }
    } else {
        GameDetailRecords::decode(res.data.as_slice())
            .map_err(|e| ReplayError::Protobuf(format!("decode GameDetailRecords: {e}")))?
    };
    Ok((meta, detail))
}

fn extract_meta(head: RecordGame) -> MajsoulMeta {
    let mut meta = MajsoulMeta {
        game_id: (!head.uuid.is_empty()).then_some(head.uuid),
        ..Default::default()
    };
    if let Some(cfg) = head.config {
        if let Some(mode) = cfg.mode {
            match mode.mode {
                1 => {
                    meta.mode_hint = Some(GameMode::FourPlayer);
                    meta.length = Some(GameLength::Tonpuu);
                }
                2 => {
                    meta.mode_hint = Some(GameMode::FourPlayer);
                    meta.length = Some(GameLength::Hanchan);
                }
                11 => {
                    meta.mode_hint = Some(GameMode::ThreePlayer);
                    meta.length = Some(GameLength::Tonpuu);
                }
                12 => {
                    meta.mode_hint = Some(GameMode::ThreePlayer);
                    meta.length = Some(GameLength::Hanchan);
                }
                _ => {}
            }
        }
        if let Some(m) = cfg.meta {
            if m.mode_id != 0 {
                meta.rule_label = Some(format!("mode_id={}", m.mode_id));
            }
        }
    }

    let result_items = head.result.map(|r| r.players).unwrap_or_default();
    for acc in head.accounts {
        let item = result_items.iter().find(|p| p.seat == acc.seat);
        meta.players.push(MajsoulPlayerMeta {
            seat: acc.seat as u8,
            name: acc.nickname,
            account_id: (acc.account_id != 0).then(|| acc.account_id.to_string()),
            final_points: item.map(|p| p.part_point_1),
            final_score: item.map(|p| format_result_score(p.total_point)),
        });
    }
    meta
}

fn decode_action_wrapper(name: &str, data: &[u8]) -> Result<Option<MajsoulAction>, ReplayError> {
    let short = short_name(name);
    let action = match short {
        "RecordNewRound" | "ActionNewRound" | "NewRound" => {
            let msg = RecordNewRound::decode(data)
                .map_err(|e| ReplayError::Protobuf(format!("decode {short}: {e}")))?;
            let doras = if !msg.doras.is_empty() {
                msg.doras
            } else if !msg.dora.is_empty() {
                vec![msg.dora]
            } else {
                Vec::new()
            };
            MajsoulAction::NewRound {
                chang: msg.chang as u8,
                ju: msg.ju as u8,
                ben: msg.ben,
                liqibang: msg.liqibang,
                scores: msg.scores,
                doras,
                tiles: vec![msg.tiles0, msg.tiles1, msg.tiles2, msg.tiles3],
                paishan: (!msg.paishan.is_empty()).then_some(msg.paishan),
            }
        }
        "RecordDealTile" | "ActionDealTile" | "DealTile" => {
            let msg = RecordDealTile::decode(data)
                .map_err(|e| ReplayError::Protobuf(format!("decode {short}: {e}")))?;
            MajsoulAction::DealTile {
                seat: msg.seat as u8,
                tile: msg.tile,
                liqi: msg.liqi.filter(|l| !l.failed).map(|l| l.seat as u8),
                doras: msg.doras,
            }
        }
        "RecordDiscardTile" | "ActionDiscardTile" | "DiscardTile" => {
            let msg = RecordDiscardTile::decode(data)
                .map_err(|e| ReplayError::Protobuf(format!("decode {short}: {e}")))?;
            MajsoulAction::DiscardTile {
                seat: msg.seat as u8,
                tile: msg.tile,
                is_liqi: msg.is_liqi || msg.is_wliqi,
                moqie: Some(msg.moqie),
                doras: msg.doras,
            }
        }
        "RecordChiPengGang" | "ActionChiPengGang" | "ChiPengGang" => {
            let msg = RecordChiPengGang::decode(data)
                .map_err(|e| ReplayError::Protobuf(format!("decode {short}: {e}")))?;
            MajsoulAction::ChiPengGang {
                seat: msg.seat as u8,
                meld_type: msg.r#type,
                tiles: msg.tiles,
                froms: msg.froms.into_iter().map(|v| v as u8).collect(),
                liqi: msg.liqi.filter(|l| !l.failed).map(|l| l.seat as u8),
            }
        }
        "RecordAnGangAddGang" | "ActionAnGangAddGang" | "AnGangAddGang" => {
            let msg = RecordAnGangAddGang::decode(data)
                .map_err(|e| ReplayError::Protobuf(format!("decode {short}: {e}")))?;
            MajsoulAction::AnGangAddGang {
                seat: msg.seat as u8,
                meld_type: msg.r#type,
                tile: msg.tiles,
                doras: msg.doras,
            }
        }
        "RecordBaBei" | "ActionBaBei" | "BaBei" => {
            let msg = RecordBaBei::decode(data)
                .map_err(|e| ReplayError::Protobuf(format!("decode {short}: {e}")))?;
            MajsoulAction::BaBei {
                seat: msg.seat as u8,
                doras: msg.doras,
            }
        }
        "RecordNewDora" | "ActionNewDora" | "NewDora" => {
            let msg = RecordNewDora::decode(data)
                .map_err(|e| ReplayError::Protobuf(format!("decode {short}: {e}")))?;
            MajsoulAction::NewDora { dora: msg.dora }
        }
        "RecordHule" | "ActionHule" | "Hule" => {
            let msg = RecordHule::decode(data)
                .map_err(|e| ReplayError::Protobuf(format!("decode {short}: {e}")))?;
            let hules = msg
                .hules
                .into_iter()
                .map(|h| MajsoulHule {
                    seat: h.seat as u8,
                    hu_tile: h.hu_tile,
                    zimo: h.zimo,
                    li_doras: h.li_doras,
                    yiman: h.yiman,
                    count: (h.count > 0).then_some(h.count),
                    fu: (h.fu > 0).then_some(h.fu),
                    point_rong: (h.point_rong > 0).then_some(h.point_rong as i32),
                    point_sum: (h.point_sum > 0).then_some(h.point_sum as i32),
                    fans: h
                        .fans
                        .into_iter()
                        .filter(|f| f.val > 0)
                        .map(|f| ReplayYaku {
                            name: if !f.name.is_empty() {
                                f.name
                            } else {
                                format!("fan_{}", f.id)
                            },
                            han: Some(f.val),
                        })
                        .collect(),
                })
                .collect();
            MajsoulAction::Hule {
                hules,
                delta_scores: (!msg.delta_scores.is_empty()).then_some(msg.delta_scores),
                doras: msg.doras,
            }
        }
        "RecordNoTile" | "ActionNoTile" | "NoTile" => {
            let msg = RecordNoTile::decode(data)
                .map_err(|e| ReplayError::Protobuf(format!("decode {short}: {e}")))?;
            let mut sum: Option<Vec<i32>> = None;
            for score in msg.scores {
                if !score.delta_scores.is_empty() {
                    match &mut sum {
                        None => sum = Some(score.delta_scores),
                        Some(acc) => {
                            for (a, b) in acc.iter_mut().zip(score.delta_scores.iter()) {
                                *a += *b;
                            }
                        }
                    }
                }
            }
            MajsoulAction::NoTile {
                liujumanguan: msg.liujumanguan,
                tenpai: msg.players.into_iter().map(|p| p.tingpai).collect(),
                delta_scores: sum,
            }
        }
        "RecordLiuJu" | "ActionLiuJu" | "LiuJu" => {
            let msg = RecordLiuJu::decode(data)
                .map_err(|e| ReplayError::Protobuf(format!("decode {short}: {e}")))?;
            MajsoulAction::LiuJu {
                lj_type: msg.r#type,
                seat: msg.seat as u8,
                liqi: msg.liqi.filter(|l| !l.failed).map(|l| l.seat as u8),
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(action))
}

fn short_name(full: &str) -> &str {
    full.rsplit('.').next().unwrap_or(full)
}

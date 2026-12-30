use serde_json::Value;

use crate::core::GameMode;
use crate::rules::GameLength;

use crate::import::model::{Record, RecordSource, ReplayYaku};
use crate::import::util::{decode_utf8, maybe_decompress_gzip};
use crate::import::ReplayError;

use super::convert::{
    build_record, format_result_score, MajsoulAction, MajsoulHule, MajsoulMeta, MajsoulPlayerMeta,
};

/// Parses plain or `.gz`-compressed decoded Mahjong Soul JSON bytes.
///
/// Supported layouts:
/// - Action array: `[{"name": "RecordNewRound" | ".lq.RecordNewRound" | "NewRound", "data": {...}}, ...]`
/// - Wrapper object: `{"actions": [...]}` / `{"records": [...]}`
/// - Full replay envelope: `{"head": {...}, "data": {"actions": [...] | "records": [...]}}`
pub fn parse_json_bytes(bytes: &[u8]) -> Result<Record, ReplayError> {
    let raw = maybe_decompress_gzip(bytes)?;
    let text = decode_utf8(&raw)?;
    parse_json(text)
}

/// Parses a decoded Mahjong Soul JSON string.
pub fn parse_json(input: &str) -> Result<Record, ReplayError> {
    let root: Value = serde_json::from_str(input).map_err(|e| ReplayError::Json(e.to_string()))?;
    parse_value(&root)
}

pub(in crate::import) fn parse_value(root: &Value) -> Result<Record, ReplayError> {
    let meta = extract_json_meta(root);
    let list = locate_action_list(root).ok_or_else(|| {
        ReplayError::Format(
            "expected majsoul JSON action array or object containing `actions`/`records`".into(),
        )
    })?;

    let mut actions = Vec::with_capacity(list.len());
    for item in list {
        if let Some(action) = parse_json_action(item)? {
            actions.push(action);
        }
    }
    build_record(meta, actions, RecordSource::MajsoulJson)
}

fn locate_action_list(root: &Value) -> Option<&[Value]> {
    if let Some(arr) = root.as_array() {
        return Some(arr);
    }
    let obj = root.as_object()?;
    for key in ["actions", "records", "data"] {
        if let Some(val) = obj.get(key) {
            if let Some(arr) = val.as_array() {
                return Some(arr);
            }
            if let Some(inner) = val.as_object() {
                for inner_key in ["actions", "records"] {
                    if let Some(arr) = inner.get(inner_key).and_then(Value::as_array) {
                        return Some(arr);
                    }
                }
            }
        }
    }
    None
}

fn extract_json_meta(root: &Value) -> MajsoulMeta {
    let mut meta = MajsoulMeta::default();
    let Some(head) = root.get("head").and_then(Value::as_object) else {
        return meta;
    };
    if let Some(uuid) = head
        .get("uuid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        meta.game_id = Some(uuid.to_string());
    }
    if let Some(mode_num) = head
        .get("config")
        .and_then(|c| c.get("mode"))
        .and_then(|m| m.get("mode"))
        .and_then(Value::as_u64)
    {
        match mode_num {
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
    if let Some(mode_id) = head
        .get("config")
        .and_then(|c| c.get("meta"))
        .and_then(|m| m.get("mode_id"))
        .and_then(Value::as_u64)
    {
        meta.rule_label = Some(format!("mode_id={mode_id}"));
    }

    let result_players = head
        .get("result")
        .and_then(|r| r.get("players"))
        .and_then(Value::as_array);
    if let Some(accounts) = head.get("accounts").and_then(Value::as_array) {
        for acc in accounts {
            let seat = acc.get("seat").and_then(Value::as_u64).unwrap_or(0) as u8;
            let name = acc
                .get("nickname")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let account_id = acc
                .get("account_id")
                .and_then(Value::as_u64)
                .filter(|&id| id != 0)
                .map(|id| id.to_string());
            let res = result_players.and_then(|list| {
                list.iter()
                    .find(|p| p.get("seat").and_then(Value::as_u64) == Some(u64::from(seat)))
            });
            meta.players.push(MajsoulPlayerMeta {
                seat,
                name,
                account_id,
                final_points: res
                    .and_then(|p| p.get("part_point_1"))
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok()),
                final_score: res
                    .and_then(|p| p.get("total_point"))
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    .map(format_result_score),
            });
        }
    }
    meta
}

fn parse_json_action(item: &Value) -> Result<Option<MajsoulAction>, ReplayError> {
    let Some(obj) = item.as_object() else {
        return Ok(None);
    };
    // 支持 GameAction 形态 `{"type": 1, "result": {"name": "...", "data": {...}}}`
    if let Some(result) = obj.get("result").filter(|v| v.is_object()) {
        return parse_json_action(result);
    }
    let Some(raw_name) = obj.get("name").and_then(Value::as_str) else {
        return Ok(None);
    };
    let short = raw_name.rsplit('.').next().unwrap_or(raw_name);
    let data = obj.get("data").unwrap_or(&Value::Null);

    let action = match short {
        "RecordNewRound" | "ActionNewRound" | "NewRound" => {
            let chang = get_u8(data, "chang").unwrap_or(0);
            let ju = get_u8(data, "ju").unwrap_or(0);
            let ben = get_u32(data, "ben")
                .or_else(|| get_u32(data, "honba"))
                .unwrap_or(0);
            let liqibang = get_u32(data, "liqibang").unwrap_or(0);
            let scores = get_i32_vec(data, "scores");
            let mut doras = get_str_vec(data, "doras");
            if doras.is_empty() {
                doras = get_str_vec(data, "dora_indicators");
            }
            if doras.is_empty() {
                if let Some(d) = get_str(data, "dora").or_else(|| get_str(data, "dora_marker")) {
                    if !d.is_empty() {
                        doras.push(d);
                    }
                }
            }
            let tiles = vec![
                get_str_vec(data, "tiles0"),
                get_str_vec(data, "tiles1"),
                get_str_vec(data, "tiles2"),
                get_str_vec(data, "tiles3"),
            ];
            let paishan = get_str(data, "paishan").filter(|s| !s.is_empty());
            MajsoulAction::NewRound {
                chang,
                ju,
                ben,
                liqibang,
                scores,
                doras,
                tiles,
                paishan,
            }
        }
        "RecordDealTile" | "ActionDealTile" | "DealTile" => {
            let mut doras = get_str_vec(data, "doras");
            if doras.is_empty() {
                if let Some(dm) = get_str(data, "dora_marker").filter(|s| !s.is_empty()) {
                    doras.push(dm);
                }
            }
            MajsoulAction::DealTile {
                seat: get_u8(data, "seat").unwrap_or(0),
                tile: get_str(data, "tile").unwrap_or_default(),
                liqi: parse_liqi_obj(data.get("liqi")),
                doras,
            }
        }
        "RecordDiscardTile" | "ActionDiscardTile" | "DiscardTile" => MajsoulAction::DiscardTile {
            seat: get_u8(data, "seat").unwrap_or(0),
            tile: get_str(data, "tile").unwrap_or_default(),
            is_liqi: get_bool(data, "is_liqi").unwrap_or(false)
                || get_bool(data, "is_wliqi").unwrap_or(false),
            moqie: get_bool(data, "moqie"),
            doras: get_str_vec(data, "doras"),
        },
        "RecordChiPengGang" | "ActionChiPengGang" | "ChiPengGang" => MajsoulAction::ChiPengGang {
            seat: get_u8(data, "seat").unwrap_or(0),
            meld_type: get_u32(data, "type").unwrap_or(0),
            tiles: get_str_vec(data, "tiles"),
            froms: get_u8_vec(data, "froms"),
            liqi: parse_liqi_obj(data.get("liqi")),
        },
        "RecordAnGangAddGang" | "ActionAnGangAddGang" | "AnGangAddGang" => {
            let tile = get_str(data, "tiles")
                .or_else(|| get_str_vec(data, "tiles").into_iter().next())
                .unwrap_or_default();
            MajsoulAction::AnGangAddGang {
                seat: get_u8(data, "seat").unwrap_or(0),
                meld_type: get_u32(data, "type").unwrap_or(3),
                tile,
                doras: get_str_vec(data, "doras"),
            }
        }
        "RecordBaBei" | "ActionBaBei" | "BaBei" => MajsoulAction::BaBei {
            seat: get_u8(data, "seat").unwrap_or(0),
            doras: get_str_vec(data, "doras"),
        },
        "RecordNewDora" | "ActionNewDora" | "NewDora" | "Dora" | "dora" => MajsoulAction::NewDora {
            dora: get_str(data, "dora")
                .or_else(|| get_str(data, "dora_marker"))
                .unwrap_or_default(),
        },
        "RecordHule" | "ActionHule" | "Hule" => {
            let hules_arr = data
                .get("hules")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut hules = Vec::with_capacity(hules_arr.len());
            for h in &hules_arr {
                let mut li_doras = get_str_vec(h, "li_doras");
                if li_doras.is_empty() {
                    li_doras = get_str_vec(h, "ura_dora_indicators");
                }
                let mut fans = Vec::new();
                if let Some(arr) = h.get("fans").and_then(Value::as_array) {
                    for f in arr {
                        let val = get_u32(f, "val").unwrap_or(0);
                        if val == 0 {
                            continue;
                        }
                        let name = get_str(f, "name")
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| format!("fan_{}", get_u32(f, "id").unwrap_or(0)));
                        fans.push(ReplayYaku {
                            name,
                            han: Some(val),
                        });
                    }
                }
                hules.push(MajsoulHule {
                    seat: get_u8(h, "seat").unwrap_or(0),
                    hu_tile: get_str(h, "hu_tile").unwrap_or_default(),
                    zimo: get_bool(h, "zimo").unwrap_or(false),
                    li_doras,
                    yiman: get_bool(h, "yiman").unwrap_or(false),
                    count: get_u32(h, "count").filter(|&v| v > 0),
                    fu: get_u32(h, "fu").filter(|&v| v > 0),
                    point_rong: get_i32(h, "point_rong").filter(|&v| v > 0),
                    point_sum: get_i32(h, "point_sum").filter(|&v| v > 0),
                    fans,
                });
            }
            let delta_scores = data
                .get("delta_scores")
                .and_then(Value::as_array)
                .map(|_| get_i32_vec(data, "delta_scores"));
            MajsoulAction::Hule {
                hules,
                delta_scores,
                doras: get_str_vec(data, "doras"),
            }
        }
        "RecordNoTile" | "ActionNoTile" | "NoTile" => {
            let tenpai = data
                .get("players")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|p| get_bool(p, "tingpai").unwrap_or(false))
                        .collect()
                })
                .unwrap_or_default();
            let mut sum: Option<Vec<i32>> = None;
            if let Some(scores) = data.get("scores").and_then(Value::as_array) {
                for score in scores {
                    let deltas = get_i32_vec(score, "delta_scores");
                    if !deltas.is_empty() {
                        match &mut sum {
                            None => sum = Some(deltas),
                            Some(acc) => {
                                for (a, b) in acc.iter_mut().zip(deltas.iter()) {
                                    *a += *b;
                                }
                            }
                        }
                    }
                }
            }
            MajsoulAction::NoTile {
                liujumanguan: get_bool(data, "liujumanguan").unwrap_or(false),
                tenpai,
                delta_scores: sum,
            }
        }
        "RecordLiuJu" | "ActionLiuJu" | "LiuJu" => MajsoulAction::LiuJu {
            lj_type: get_u32(data, "type").unwrap_or(0),
            seat: get_u8(data, "seat").unwrap_or(0),
            liqi: parse_liqi_obj(data.get("liqi")),
        },
        _ => return Ok(None),
    };
    Ok(Some(action))
}

fn parse_liqi_obj(val: Option<&Value>) -> Option<u8> {
    let obj = val?.as_object()?;
    if obj.get("failed").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    obj.get("seat").and_then(Value::as_u64).map(|s| s as u8)
}

fn get_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn get_bool(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

fn get_u8(v: &Value, key: &str) -> Option<u8> {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u8::try_from(n).ok())
}

fn get_u32(v: &Value, key: &str) -> Option<u32> {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

fn get_i32(v: &Value, key: &str) -> Option<i32> {
    v.get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
}

fn get_str_vec(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn get_u8_vec(v: &Value, key: &str) -> Vec<u8> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_u64)
                .map(|n| n as u8)
                .collect()
        })
        .unwrap_or_default()
}

fn get_i32_vec(v: &Value, key: &str) -> Vec<i32> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_i64)
                .map(|n| n as i32)
                .collect()
        })
        .unwrap_or_default()
}

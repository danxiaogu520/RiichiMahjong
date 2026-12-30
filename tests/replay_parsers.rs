use riichi_mahjong::record::{Record, RecordSource, ReplaySettlement, RoundRecord};
fn exported(round: &RoundRecord<'_>) -> Vec<Event> {
    round.events.iter().map(Event::from).collect()
}
fn indicators(round: &RoundRecord<'_>) -> Vec<String> {
    exported(round)
        .into_iter()
        .filter_map(|e| match e {
            Event::StartKyoku { dora_marker, .. } | Event::Dora { dora_marker } => {
                Some(dora_marker)
            }
            _ => None,
        })
        .collect()
}
fn ura(round: &RoundRecord<'_>) -> Vec<String> {
    exported(round)
        .into_iter()
        .find_map(|e| match e {
            Event::Hora { ura_markers, .. } => ura_markers,
            _ => None,
        })
        .unwrap_or_default()
}
use std::io::Write;

use flate2::write::GzEncoder;
use flate2::Compression;
use prost::Message;

use riichi_mahjong::core::{GameMode, Seat, TileType};
use riichi_mahjong::import::mjai::Event;
use riichi_mahjong::import::{
    majsoul, mjai as replay_mjai, parse, parse_with_limits, riichi_city, tenhou, ParseLimits,
    ReplayError,
};
use riichi_mahjong::rules::GameLength;

#[test]
fn auto_detected_mjai_preserves_line_numbers_and_errors() {
    let input = concat!(
        "\n",
        r#"{"type":"start_game","names":["A","B","C","D"]}"#,
        "\n",
        r#"{"type":"tsumo","pai":"1p"}"#,
    );
    let direct = replay_mjai::parse_jsonl(input).unwrap_err();
    assert!(direct.to_string().contains("line 3"));
    assert!(direct.to_string().contains("actor"));
    assert_eq!(parse(input.as_bytes()).unwrap_err(), direct);
    assert_eq!(parse(&gzip(input.as_bytes())).unwrap_err(), direct);

    let unknown = br#"{"unrelated":true}
{"other":false}"#;
    assert!(matches!(
        parse(unknown),
        Err(ReplayError::UnsupportedFormat(_))
    ));
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

#[test]
fn replay_limits_are_inclusive_and_independent() {
    let plain = include_bytes!("fixtures/replay/tenhou-four-player.json");
    let compressed = gzip(plain);
    let expected = parse(plain).unwrap();
    for input in [plain.as_slice(), compressed.as_slice()] {
        let exact = ParseLimits {
            max_input_bytes: Some(input.len()),
            max_decompressed_bytes: Some(plain.len()),
        };
        assert_eq!(parse_with_limits(input, exact).unwrap(), expected);
        assert_eq!(
            parse_with_limits(input, ParseLimits::default()).unwrap(),
            expected
        );
        let input_limit = input.len() - 1;
        assert_eq!(
            parse_with_limits(
                input,
                ParseLimits {
                    max_input_bytes: Some(input_limit),
                    ..Default::default()
                }
            ),
            Err(ReplayError::InputTooLarge {
                limit: input_limit,
                actual: input.len()
            })
        );
        let limit = plain.len() - 1;
        assert_eq!(
            parse_with_limits(
                input,
                ParseLimits {
                    max_decompressed_bytes: Some(limit),
                    ..Default::default()
                }
            ),
            Err(ReplayError::DecompressedTooLarge { limit })
        );
    }
    assert_eq!(
        parse_with_limits(
            &compressed,
            ParseLimits {
                max_input_bytes: Some(usize::MAX),
                max_decompressed_bytes: Some(usize::MAX),
            }
        )
        .unwrap(),
        expected
    );
}

#[test]
fn replay_limits_stop_gzip_early_and_cover_the_protobuf_fallback() {
    let decoded_limit = |limit| ParseLimits {
        max_decompressed_bytes: Some(limit),
        ..Default::default()
    };
    let plain = vec![b' '; 128 * 1024];
    let mut compressed = gzip(&plain);
    let nested = gzip(&compressed);
    // The outer stream fits, the Protobuf fallback must bound the second pass too.
    let limit = compressed.len();
    assert!(limit < plain.len());
    assert_eq!(
        parse_with_limits(&nested, decoded_limit(limit)),
        Err(ReplayError::DecompressedTooLarge { limit })
    );
    // Missing trailer: a bounded decoder should stop before reaching the corruption.
    compressed.truncate(compressed.len() - 8);
    assert_eq!(
        parse_with_limits(&compressed, decoded_limit(0)),
        Err(ReplayError::DecompressedTooLarge { limit: 0 })
    );
    assert!(matches!(
        parse_with_limits(&compressed, decoded_limit(plain.len())),
        Err(ReplayError::Io(_))
    ));
    assert_eq!(
        parse_with_limits(
            &compressed,
            ParseLimits {
                max_input_bytes: Some(0),
                max_decompressed_bytes: Some(0),
            }
        ),
        Err(ReplayError::InputTooLarge {
            limit: 0,
            actual: compressed.len()
        })
    );
    assert_eq!(parse_with_limits(&[], decoded_limit(0)), parse(&[]));
}

// =========================================================================
// 1. 天凤 .mjlog XML 原生解析（四麻 + 三麻 + 副露位掩码 + 双响 + 流局 + gzip）
// =========================================================================

fn encode_tenhou_chi(suit: u16, start: u16, called_idx: u16, copies: [u16; 3]) -> u16 {
    let pattern = (suit * 7 + start) * 3 + called_idx;
    0x0003 | 0x0004 | (copies[0] << 3) | (copies[1] << 5) | (copies[2] << 7) | (pattern << 10)
}

fn encode_tenhou_pon(from_rel: u16, kind: u16, unused_copy: u16, called_idx: u16) -> u16 {
    let pattern = kind * 3 + called_idx;
    from_rel | (1 << 3) | (unused_copy << 5) | (pattern << 9)
}

fn encode_tenhou_kakan(from_rel: u16, kind: u16, added_copy: u16, called_idx: u16) -> u16 {
    let pattern = kind * 3 + called_idx;
    from_rel | (2 << 3) | (added_copy << 5) | (pattern << 9)
}

fn encode_tenhou_ankan(tile_id: u16) -> u16 {
    tile_id << 8
}

fn encode_tenhou_minkan(from_rel: u16, tile_id: u16) -> u16 {
    from_rel | (tile_id << 8)
}

fn encode_tenhou_kita(tile_id: u16) -> u16 {
    (1 << 5) | (tile_id << 8)
}

#[test]
fn tenhou_xml_four_player_parses_all_melds_riichi_double_ron_and_ryukyoku() {
    // 吃: 4p(copy 0=48), 5pr(copy 0=52), 6p(copy 1=57)，鸣 6p (called_idx=2)
    let m_chi = encode_tenhou_chi(1, 3, 2, [0, 0, 1]);
    // 碰: 5m (kind=4)，未用 copy 3，鸣 copy 0 (5mr, called_idx=0)，上家 from_rel=3
    let m_pon = encode_tenhou_pon(3, 4, 3, 0);
    // 加杠: 上述 5m 碰加杠 copy 3 (5m)
    let m_kakan = encode_tenhou_kakan(3, 4, 3, 0);
    // 暗杠: 白 (kind=31, id=124)
    let m_ankan = encode_tenhou_ankan(124);
    // 大明杠: 5s (kind=22, called=88=5sr)，对家 from_rel=2
    let m_minkan = encode_tenhou_minkan(2, 88);

    let xml = format!(
        concat!(
            r#"<mjloggm ver="2.3">"#,
            r#"<SHUFFLE seed="mt19937ar-sha512-n288-base64,TESTSEED" ref="2026010100gm-00a9-0000-12345678"/>"#,
            r#"<GO type="169" lobby="0"/>"#,
            r#"<UN n0="%E6%9D%B1%E5%AE%B6" n1="South" n2="West" n3="North" dan="16,17,18,19" rate="2000.0,2100.5,1900.0,2050.0" sx="M,F,M,F"/>"#,
            r#"<TAIKYOKU oya="0"/>"#,
            r#"<INIT seed="0,1,2,3,4,16" ten="250,250,250,230" oya="0" hai0="0,4,8,12,17,18,20,24,28,32,36,40,44" hai1="48,52,60,64,68,72,76,80,84,89,90,91,92" hai2="124,125,126,127,100,104,108,112,116,120,128,132,1" hai3="2,3,5,6,7,9,10,11,13,14,15,19,21"/>"#,
            r#"<T57/><D57/>"#,                               // 东摸 6p 并摸切
            r#"<N who="1" m="{m_chi}"/><E16/>"#,             // 南吃 6p，手切 5mr
            r#"<N who="2" m="{m_pon}"/><F100/>"#,            // 西碰 5mr，打牌
            r#"<N who="2" m="{m_kakan}"/><DORA hai="52"/>"#, // 西加杠 5m + 新宝牌 5pr
            r#"<V104/><N who="2" m="{m_ankan}"/><DORA hai="88"/>"#, // 西摸牌后暗杠白 + 新宝牌 5sr
            r#"<F88/><N who="0" m="{m_minkan}"/>"#,          // 西切 5sr，东大明杠
            r#"<T108/><REACH who="0" step="1"/><D108/><REACH who="0" ten="240,250,250,230" step="2"/>"#, // 东立直摸切
            r#"<AGARI ba="1,3" hai="0,4" machi="108" ten="30,3900,0" yaku="1,1,7,1,54,1" doraHai="16,52,88" doraHaiUra="0,4,8" who="1" fromWho="0" sc="240,-42,250,72,250,0,230,0"/>"#,
            r#"<AGARI ba="1,0" hai="100,104" machi="108" ten="40,2600,0" yaku="8,1,52,1" doraHai="16,52,88" who="3" fromWho="0" sc="198,-26,322,0,250,0,230,26"/>"#,
            r#"<INIT seed="4,0,0,1,2,0" ten="172,322,250,256" oya="0" hai0="0,1,2,3,4,5,6,7,8,9,10,11,12" hai1="13,14,15,16,17,18,19,20,21,22,23,24,25" hai2="26,27,28,29,30,31,32,33,34,35,36,37,38" hai3="39,40,41,42,43,44,45,46,47,48,49,50,51"/>"#,
            r#"<T52/><D52/>"#,
            r#"<RYUUKYOKU ba="0,0" sc="172,15,322,-15,250,15,256,-15" hai0="0,1" hai2="26,27" owari="187,-21.3,307,40.7,265,6.5,241,-25.9"/>"#,
            r#"</mjloggm>"#,
        ),
        m_chi = m_chi,
        m_pon = m_pon,
        m_kakan = m_kakan,
        m_ankan = m_ankan,
        m_minkan = m_minkan,
    );

    // 明文与 gzip、parse 全部一致。
    let replay = tenhou::parse_xml(&xml).unwrap();
    // Borrow plain attributes but still decode entities in names, numbers and IDs.
    let escaped = xml
        .replace("South", "S&#111;uth")
        .replace("type=\"169\"", "type=\"1&#54;9\"")
        .replace("ref=\"2026", "ref=\"&#50;026");
    assert_eq!(tenhou::parse_xml(&escaped).unwrap(), replay);
    let invalid = xml.replace("South", "&unknown;");
    assert!(tenhou::parse_xml(&invalid).is_err());
    // Read fields in semantic order even when they occur in a different
    // order on the wire. Unused attributes need no entity decoding.
    let reordered = xml
        .replace(r#"who="0" step="1""#, r#"step="1" who="0""#)
        .replace(r#"type="169""#, r#"ignored="&unknown;" type="169""#);
    assert_eq!(tenhou::parse_xml(&reordered).unwrap(), replay);
    let duplicate = xml.replace(r#"who="0" step="1""#, r#"who="0" who="0" step="1""#);
    assert!(tenhou::parse_xml(&duplicate).is_err());
    let gz = gzip(xml.as_bytes());
    assert_eq!(tenhou::parse_xml_bytes(&gz).unwrap(), replay);
    assert_eq!(parse(&gz).unwrap(), replay);

    assert_eq!(replay.source, RecordSource::TenhouXml);
    assert_eq!(replay.config.mode, GameMode::FourPlayer);
    assert_eq!(replay.config.length, GameLength::Hanchan);
    assert!(replay.config.agari.aka_dora.is_enabled());
    assert_eq!(
        replay.game_id.as_deref(),
        Some("2026010100gm-00a9-0000-12345678")
    );
    assert_eq!(replay.players[Seat::EAST].name, "東家");
    assert_eq!(replay.players[Seat::SOUTH].final_points, Some(30_700));
    assert_eq!(
        replay.players[Seat::SOUTH].final_score.as_deref(),
        Some("40.7")
    );
    assert_eq!(replay.rounds().len(), 2);

    // 核对第 1 局事件与双响
    let r0 = &replay.rounds()[0];
    assert_eq!(r0.round_wind, TileType::EAST);
    assert_eq!(r0.kyoku, 1);
    assert_eq!(r0.honba, 1);
    assert_eq!(r0.riichi_sticks.sticks(), 2);
    assert_eq!(indicators(r0), vec!["5mr", "5pr", "5sr"]);
    assert_eq!(ura(r0), vec!["1m", "2m", "3m"]);
    assert!(exported(r0).contains(&Event::Dahai {
        actor: 0,
        pai: "6p".into(),
        tsumogiri: Some(true)
    }));
    assert!(exported(r0).contains(&Event::Chi {
        actor: 1,
        target: 0,
        pai: "6p".into(),
        consumed: ["4p".into(), "5pr".into()],
    }));
    assert!(exported(r0).contains(&Event::Pon {
        actor: 2,
        target: 1,
        pai: "5mr".into(),
        consumed: ["5m".into(), "5m".into()],
    }));
    assert!(exported(r0).contains(&Event::Kakan {
        actor: 2,
        pai: "5m".into(),
        consumed: ["5mr".into(), "5m".into(), "5m".into()],
    }));
    assert!(exported(r0).contains(&Event::Ankan {
        actor: 2,
        consumed: ["P".into(), "P".into(), "P".into(), "P".into()],
    }));
    assert!(exported(r0).contains(&Event::Daiminkan {
        actor: 0,
        target: 2,
        pai: "5sr".into(),
        consumed: ["5s".into(), "5s".into(), "5s".into()],
    }));
    let ReplaySettlement::Agari { winners, deltas } = &r0.settlement else {
        panic!("expected Agari settlement");
    };
    assert_eq!(winners.len(), 2);
    assert_eq!(winners[0].seat, Seat::SOUTH);
    assert_eq!(winners[0].from, Seat::EAST);
    assert_eq!(winners[1].seat, Seat::NORTH);
    assert_eq!(deltas.unwrap().as_slice(), &[-6_800, 7_200, 0, 2_600]);

    // 核对第 2 局流局听牌
    let r1 = &replay.rounds()[1];
    assert_eq!(r1.round_wind, TileType::SOUTH);
    let ReplaySettlement::Draw {
        reason,
        tenpai,
        deltas,
        ..
    } = &r1.settlement
    else {
        panic!("expected Draw settlement");
    };
    assert_eq!(reason.as_deref(), Some("exhaustive_draw"));
    assert_eq!(tenpai.unwrap().as_slice(), &[true, false, true, false]);
    assert_eq!(deltas.unwrap().as_slice(), &[1_500, -1_500, 1_500, -1_500]);
}

#[test]
fn tenhou_xml_three_player_parses_sanma_and_kita() {
    // GO type = 0x19 (三麻 + 东南 + PVP, 有赤有食断)
    let m_kita = encode_tenhou_kita(120); // 北 copy 0 = 120
    let xml = format!(
        concat!(
            r#"<mjloggm ver="2.3">"#,
            r#"<GO type="25" lobby="0"/>"#,
            r#"<UN n0="A" n1="B" n2="C" n3=""/>"#,
            r#"<TAIKYOKU oya="0"/>"#,
            r#"<INIT seed="0,0,0,1,2,52" ten="350,350,350,0" oya="0" hai0="0,1,2,3,32,33,34,35,36,37,38,39,120" hai1="40,41,42,43,44,45,46,47,48,49,50,51,53" hai2="54,55,56,57,58,59,60,61,62,63,64,65,66" hai3=""/>"#,
            r#"<T72/><N who="0" m="{m_kita}"/><T76/><D76/>"#,
            r#"<RYUUKYOKU type="yao9" ba="0,0" sc="350,0,350,0,350,0,0,0"/>"#,
            r#"</mjloggm>"#,
        ),
        m_kita = m_kita,
    );

    let replay = tenhou::parse_xml(&xml).unwrap();
    assert_eq!(replay.config.mode, GameMode::ThreePlayer);
    assert_eq!(replay.players.len(), 3);
    assert!(exported(&replay.rounds()[0]).contains(&Event::Kita {
        actor: 0,
        pai: "N".into()
    }));
    assert!(replay.seat_mjai_events(Seat::NORTH).is_err());
    assert!(replay.seat_mjai_events(Seat::WEST).is_ok());
}

// =========================================================================
// 2. 天凤 tenhou.net/6 JSON 原生解析（四麻 + URL 前缀 + 三麻 f44 拔北 + 回溯）
// =========================================================================

#[test]
fn direct_mjai_export_matches_per_event_encoding_and_seat_filtering() {
    for bytes in [
        include_bytes!("fixtures/replay/tenhou-four-player-finished.json").as_slice(),
        include_bytes!("fixtures/replay/majsoul-three-player.mjai.jsonl").as_slice(),
    ] {
        let record = parse(bytes).unwrap();
        let events = record.to_mjai_events();
        let mut expected = String::new();
        for event in &events {
            expected.push_str(&event.to_json_line().unwrap());
            expected.push('\n');
        }
        assert_eq!(record.to_mjai_jsonl().unwrap(), expected);
        assert_eq!(replay_mjai::encode_jsonl(&events).unwrap(), expected);
        for &seat in record.config.mode.seats() {
            assert_eq!(
                record.seat_mjai_events(seat).unwrap(),
                replay_mjai::filter_for_seat(&events, seat)
            );
        }
    }
}

#[test]
fn auto_detection_keeps_city_priority_and_tenhou_diagnostics() {
    let log = include_str!("fixtures/replay/tenhou-four-player.json");
    for marker in [
        r#""handRecord":[]"#,
        r#""data":{"hand_record":null}"#,
        r#""data":{"hand\u0052ecord":[]}"#,
    ] {
        let mixed = log.replacen('{', &format!("{{{marker},"), 1);
        let error = riichi_city::parse_json(&mixed).unwrap_err();
        assert_eq!(parse(mixed.as_bytes()).unwrap_err(), error);
    }
    let escaped = log.replacen(r#""log""#, r#""\u006cog""#, 1);
    assert_eq!(
        parse(escaped.as_bytes()).unwrap(),
        tenhou::parse_json(log).unwrap()
    );
    for invalid in [
        r#"{"log":[],"log":[]}"#,
        r#"{"log":[42]}"#,
        r#"{"name":1,"log":[]}"#,
    ] {
        assert_eq!(
            parse(invalid.as_bytes()).unwrap_err(),
            tenhou::parse_json(invalid).unwrap_err()
        );
    }
}

#[test]
fn tenhou_pon_can_refer_to_the_second_identical_discard() {
    // Calling the first 1m would skip South's draw, leaving East's
    // intervening pon of South's discard without a source.
    let input = serde_json::json!({
        "name": ["E", "S", "W"],
        "log": [[
            [0, 0, 0], [35000, 35000, 35000], [47], [],
            [11,11,42,42], [21, "4242p42"], [11, 11],
            [], [42], [60],
            [11,11,43], ["11p1111"], [43],
            ["流局", [0, 0, 0]]
        ]]
    })
    .to_string();
    let record = parse(input.as_bytes()).unwrap();
    assert_eq!(record, tenhou::parse_json(&input).unwrap());
    let calls: Vec<_> = record
        .events
        .iter()
        .filter_map(|event| match event {
            riichi_mahjong::record::Event::Pon {
                seat, from, called, ..
            } => Some((*seat, *from, called.kind)),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls,
        [
            (Seat::EAST, Seat::SOUTH, TileType::SOUTH),
            (Seat::WEST, Seat::EAST, TileType::MAN_1),
        ]
    );
}

#[test]
fn tenhou_json_four_player_and_url_prefix_and_sanma_kita() {
    let json_4p = serde_json::json!({
        "ref": "2026010200gm-00a9-0000-abcdef01",
        "name": ["东", "南", "西", "北"],
        "rule": { "disp": "鳳南喰赤", "aka": 1 },
        "log": [[
            [0, 0, 0],
            [25000, 25000, 25000, 25000],
            [52, 53],
            [11, 21],
            [11,12,13,21,22,23,31,32,33,41,41,42,43], [14, 15], [43, "r60"],
            [11,12,13,21,22,23,31,32,33,41,42,42,44], ["p434343", 16], [44, "42k424242"],
            [11,12,13,21,22,23,31,32,33,45,45,46,47], [17], [47],
            [11,12,13,21,22,23,31,32,33,45,46,46,47], [18], [47],
            ["和了", [-8000, 8000, 0, 0], [1, 0, 1, "満貫8000点", "立直(1飜)"]]
        ]]
    });
    let url = format!("https://tenhou.net/6/#json={json_4p}");
    let replay = parse(url.as_bytes()).unwrap();
    assert_eq!(replay.source, RecordSource::TenhouJson);
    assert_eq!(replay.config.mode, GameMode::FourPlayer);
    assert_eq!(replay.config.length, GameLength::Hanchan);
    assert!(replay.config.agari.aka_dora.is_enabled());
    let evs = &exported(&replay.rounds()[0]);
    assert!(evs.contains(&Event::Pon {
        actor: 1,
        target: 0,
        pai: "W".into(),
        consumed: ["W".into(), "W".into()],
    }));
    assert!(evs.contains(&Event::Kakan {
        actor: 1,
        pai: "S".into(),
        consumed: ["S".into(), "S".into(), "S".into()],
    }));
    assert!(evs.contains(&Event::Reach { actor: 0 }));
    assert!(evs.contains(&Event::Dahai {
        actor: 0,
        pai: "5m".into(),
        tsumogiri: Some(true)
    }));
    assert!(evs.iter().any(|e| matches!(
        e,
        Event::Hora {
            actor: 1,
            target: 0,
            ..
        }
    )));

    // 三麻 tenhou.net/6（14 元素局 + f44 拔北）
    let json_3p = serde_json::json!({
        "name": ["E", "S", "W"],
        "rule": { "disp": "三鳳南喰赤", "aka": 1 },
        "log": [[
            [0, 0, 0],
            [35000, 35000, 35000],
            [52],
            [],
            [11,19,21,22,23,24,25,26,31,32,33,41,44], [27, 28], ["f44", 60],
            [11,19,21,22,23,24,25,26,31,32,33,42,42], [29], [60],
            [11,19,21,22,23,24,25,26,31,32,33,43,43], [34], [60],
            ["流局", [0, 0, 0]]
        ]]
    });
    let r3 = tenhou::parse_json(&json_3p.to_string()).unwrap();
    assert_eq!(r3.config.mode, GameMode::ThreePlayer);
    assert!(exported(&r3.rounds()[0]).contains(&Event::Kita {
        actor: 0,
        pai: "N".into()
    }));
    assert!(exported(&r3.rounds()[0]).contains(&Event::Dahai {
        actor: 0,
        pai: "8p".into(),
        tsumogiri: Some(true),
    }));
}

// =========================================================================
// 3. 雀魂原生 Protobuf（ResGameRecord / Wrapper / GameDetailRecords v0 & v210715）与已解码 JSON
// =========================================================================

// 用独立测试用 prost 结构构造真实字节流以验证 majsoul::parse_protobuf。
#[derive(Clone, PartialEq, Message)]
struct TestWrapper {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(bytes = "vec", tag = "2")]
    data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
struct TestResGameRecord {
    #[prost(message, optional, tag = "3")]
    head: Option<TestRecordGame>,
    #[prost(bytes = "vec", tag = "4")]
    data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
struct TestRecordGame {
    #[prost(string, tag = "1")]
    uuid: String,
    #[prost(message, optional, tag = "5")]
    config: Option<TestGameConfig>,
    #[prost(message, repeated, tag = "11")]
    accounts: Vec<TestAccount>,
    #[prost(message, optional, tag = "12")]
    result: Option<TestEndResult>,
}

#[derive(Clone, PartialEq, Message)]
struct TestGameConfig {
    #[prost(message, optional, tag = "2")]
    mode: Option<TestGameMode>,
}

#[derive(Clone, PartialEq, Message)]
struct TestGameMode {
    #[prost(uint32, tag = "1")]
    mode: u32,
}

#[derive(Clone, PartialEq, Message)]
struct TestAccount {
    #[prost(uint32, tag = "1")]
    account_id: u32,
    #[prost(uint32, tag = "2")]
    seat: u32,
    #[prost(string, tag = "3")]
    nickname: String,
}

#[derive(Clone, PartialEq, Message)]
struct TestEndResult {
    #[prost(message, repeated, tag = "1")]
    players: Vec<TestPlayerItem>,
}

#[derive(Clone, PartialEq, Message)]
struct TestPlayerItem {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(int32, tag = "2")]
    total_point: i32,
    #[prost(int32, tag = "3")]
    part_point_1: i32,
}

#[derive(Clone, PartialEq, Message)]
struct TestDetailRecords {
    #[prost(bytes = "vec", repeated, tag = "1")]
    records: Vec<Vec<u8>>,
    #[prost(uint32, tag = "2")]
    version: u32,
    #[prost(message, repeated, tag = "3")]
    actions: Vec<TestGameAction>,
}

#[derive(Clone, PartialEq, Message)]
struct TestGameAction {
    #[prost(uint32, tag = "2")]
    r#type: u32,
    #[prost(bytes = "vec", tag = "3")]
    result: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
struct TestLiQi {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(bool, tag = "4")]
    failed: bool,
}

#[derive(Clone, PartialEq, Message)]
struct TestNewRound {
    #[prost(uint32, tag = "1")]
    chang: u32,
    #[prost(uint32, tag = "2")]
    ju: u32,
    #[prost(uint32, tag = "3")]
    ben: u32,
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
struct TestDiscard {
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
}

#[derive(Clone, PartialEq, Message)]
struct TestDeal {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(string, tag = "2")]
    tile: String,
    #[prost(message, optional, tag = "5")]
    liqi: Option<TestLiQi>,
    #[prost(string, repeated, tag = "6")]
    doras: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
struct TestChiPengGang {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(uint32, tag = "2")]
    r#type: u32,
    #[prost(string, repeated, tag = "3")]
    tiles: Vec<String>,
    #[prost(uint32, repeated, tag = "4")]
    froms: Vec<u32>,
    #[prost(message, optional, tag = "5")]
    liqi: Option<TestLiQi>,
}

#[derive(Clone, PartialEq, Message)]
struct TestAnGangAddGang {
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
struct TestBaBei {
    #[prost(uint32, tag = "1")]
    seat: u32,
    #[prost(string, repeated, tag = "6")]
    doras: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
struct TestFan {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(uint32, tag = "2")]
    val: u32,
    #[prost(uint32, tag = "3")]
    id: u32,
}

#[derive(Clone, PartialEq, Message)]
struct TestHuleInfo {
    #[prost(string, tag = "3")]
    hu_tile: String,
    #[prost(uint32, tag = "4")]
    seat: u32,
    #[prost(bool, tag = "5")]
    zimo: bool,
    #[prost(string, repeated, tag = "9")]
    li_doras: Vec<String>,
    #[prost(uint32, tag = "11")]
    count: u32,
    #[prost(message, repeated, tag = "12")]
    fans: Vec<TestFan>,
    #[prost(uint32, tag = "13")]
    fu: u32,
    #[prost(uint32, tag = "15")]
    point_rong: u32,
}

#[derive(Clone, PartialEq, Message)]
struct TestRecordHule {
    #[prost(message, repeated, tag = "1")]
    hules: Vec<TestHuleInfo>,
    #[prost(int32, repeated, tag = "3")]
    delta_scores: Vec<i32>,
}

fn wrap(name: &str, msg: &impl Message) -> Vec<u8> {
    TestWrapper {
        name: name.into(),
        data: msg.encode_to_vec(),
    }
    .encode_to_vec()
}

#[test]
fn majsoul_protobuf_v210715_v0_and_json_produce_consistent_events_for_4p_and_3p() {
    // 构造完整四麻局：14 张起手（自动拆出第 14 张首摸）、碰赤五筒、加杠保留赤五、立直与立直成立、和牌。
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let r_new = wrap(
        ".lq.RecordNewRound",
        &TestNewRound {
            chang: 0,
            ju: 0,
            ben: 1,
            scores: vec![25000, 25000, 25000, 25000],
            liqibang: 1,
            tiles0: s(&[
                "1m", "2m", "3m", "4m", "5m", "6m", "7m", "8m", "9m", "1s", "2s", "3s", "5p", "0p",
            ]),
            tiles1: s(&[
                "5p", "5p", "1p", "2p", "3p", "4p", "6p", "7p", "8p", "9p", "1z", "2z", "3z",
            ]),
            tiles2: s(&[
                "1m", "1m", "2m", "2m", "3m", "3m", "4m", "4m", "5m", "5m", "6m", "6m", "7z",
            ]),
            tiles3: s(&[
                "1s", "1s", "2s", "2s", "3s", "3s", "4s", "4s", "5s", "5s", "6s", "6s", "5z",
            ]),
            paishan: "PAISHANHEX".into(),
            doras: s(&["0s"]),
        },
    );
    let r_dis0 = wrap(
        ".lq.RecordDiscardTile",
        &TestDiscard {
            seat: 0,
            tile: "0p".into(),
            is_liqi: true,
            moqie: true,
            doras: vec![],
        },
    );
    let r_pon1 = wrap(
        ".lq.RecordChiPengGang",
        &TestChiPengGang {
            seat: 1,
            r#type: 1,
            tiles: s(&["5p", "5p", "0p"]),
            froms: vec![1, 1, 0],
            liqi: Some(TestLiQi {
                seat: 0,
                failed: false,
            }),
        },
    );
    let r_dis1 = wrap(
        ".lq.RecordDiscardTile",
        &TestDiscard {
            seat: 1,
            tile: "3z".into(),
            is_liqi: false,
            moqie: false,
            doras: vec![],
        },
    );
    let r_deal1 = wrap(
        ".lq.RecordDealTile",
        &TestDeal {
            seat: 1,
            tile: "5p".into(),
            liqi: None,
            doras: vec![],
        },
    );
    let r_kakan1 = wrap(
        ".lq.RecordAnGangAddGang",
        &TestAnGangAddGang {
            seat: 1,
            r#type: 2,
            tiles: "5p".into(),
            doras: s(&["0s", "7z"]),
        },
    );
    let r_hule = wrap(
        ".lq.RecordHule",
        &TestRecordHule {
            hules: vec![TestHuleInfo {
                hu_tile: "5p".into(),
                seat: 0,
                zimo: false,
                li_doras: s(&["1z", "2z"]),
                count: 4,
                fans: vec![TestFan {
                    name: "Riichi".into(),
                    val: 1,
                    id: 1,
                }],
                fu: 30,
                point_rong: 12000,
            }],
            delta_scores: vec![14300, -12300, 0, 0],
        },
    );

    let wrappers = vec![r_new, r_dis0, r_pon1, r_dis1, r_deal1, r_kakan1, r_hule];

    // v210715 格式（actions + type == 1，夹杂 type == 2 用户输入噪声）包在 ResGameRecord 中。
    let mut actions = Vec::new();
    for w in &wrappers {
        actions.push(TestGameAction {
            r#type: 2,
            result: vec![],
        });
        actions.push(TestGameAction {
            r#type: 1,
            result: w.clone(),
        });
    }
    let detail_v21 = TestDetailRecords {
        records: vec![],
        version: 210715,
        actions,
    };
    let res = TestResGameRecord {
        head: Some(TestRecordGame {
            uuid: "260101-test-uuid".into(),
            config: Some(TestGameConfig {
                mode: Some(TestGameMode { mode: 2 }),
            }),
            accounts: vec![
                TestAccount {
                    account_id: 10,
                    seat: 0,
                    nickname: "一姬".into(),
                },
                TestAccount {
                    account_id: 20,
                    seat: 1,
                    nickname: "二阶堂".into(),
                },
                TestAccount {
                    account_id: 30,
                    seat: 2,
                    nickname: "三上".into(),
                },
                TestAccount {
                    account_id: 40,
                    seat: 3,
                    nickname: "四宫".into(),
                },
            ],
            result: Some(TestEndResult {
                players: vec![TestPlayerItem {
                    seat: 0,
                    total_point: 39325,
                    part_point_1: 39300,
                }],
            }),
        }),
        data: wrap(".lq.GameDetailRecords", &detail_v21),
    };
    let res_bytes = res.encode_to_vec();

    // 同时测裸 ResGameRecord、gzip 包装、parse 以及 v0 `records` 裸 GameDetailRecords。
    let replay = majsoul::parse_protobuf(&res_bytes).unwrap();
    assert_eq!(parse(&gzip(&res_bytes)).unwrap(), replay);
    assert_eq!(
        parse_with_limits(
            &gzip(&res_bytes),
            ParseLimits {
                max_decompressed_bytes: Some(res_bytes.len()),
                ..Default::default()
            }
        )
        .unwrap(),
        replay
    );

    let detail_v0 = TestDetailRecords {
        records: wrappers,
        version: 0,
        actions: vec![],
    };
    let replay_v0 = majsoul::parse_protobuf(&detail_v0.encode_to_vec()).unwrap();
    assert_eq!(replay_v0.rounds(), replay.rounds());

    assert_eq!(replay.source, RecordSource::MajsoulProtobuf);
    assert_eq!(replay.config.mode, GameMode::FourPlayer);
    assert_eq!(replay.config.length, GameLength::Hanchan);
    assert_eq!(replay.game_id.as_deref(), Some("260101-test-uuid"));
    assert_eq!(replay.players[Seat::EAST].name, "一姬");
    assert_eq!(replay.players[Seat::EAST].final_points, Some(39_300));
    assert_eq!(
        replay.players[Seat::EAST].final_score.as_deref(),
        Some("39.325")
    );

    let r0 = &replay.rounds()[0];
    assert_eq!(r0.initial_hands[Seat::EAST].len(), 13);
    assert_eq!(
        r0.wall.and_then(|w| w.source_hint.as_deref()),
        Some("PAISHANHEX")
    );
    assert_eq!(indicators(r0), vec!["5sr", "C"]);
    assert_eq!(ura(r0), vec!["E", "S"]);
    // 庄家第 14 张 `0p` 必须成为 StartKyoku 后的第一条 Tsumo
    assert_eq!(
        exported(r0)[1],
        Event::Tsumo {
            actor: 0,
            pai: "5pr".into()
        }
    );
    assert_eq!(exported(r0)[2], Event::Reach { actor: 0 });
    assert_eq!(
        exported(r0)[3],
        Event::Dahai {
            actor: 0,
            pai: "5pr".into(),
            tsumogiri: Some(true)
        }
    );
    assert_eq!(exported(r0)[4], Event::ReachAccepted { actor: 0 });
    assert!(exported(r0).contains(&Event::Kakan {
        actor: 1,
        pai: "5p".into(),
        consumed: ["5pr".into(), "5p".into(), "5p".into()],
    }));
    assert!(exported(r0).contains(&Event::Hora {
        actor: 0,
        target: 1,
        pai: Some("5p".into()),
        deltas: Some(vec![14300, -12300, 0, 0]),
        ura_markers: Some(vec!["E".into(), "S".into()]),
    }));

    // 三麻 Protobuf（含 BaBei 拔北）
    let sanma_detail = TestDetailRecords {
        records: vec![
            wrap(
                ".lq.RecordNewRound",
                &TestNewRound {
                    chang: 0,
                    ju: 0,
                    ben: 0,
                    scores: vec![35000, 35000, 35000],
                    liqibang: 0,
                    tiles0: s(&[
                        "1m", "9m", "1p", "2p", "3p", "4p", "5p", "6p", "1s", "2s", "3s", "1z",
                        "4z", "4z",
                    ]),
                    tiles1: s(&[
                        "1m", "9m", "1p", "2p", "3p", "4p", "5p", "6p", "1s", "2s", "3s", "2z",
                        "2z",
                    ]),
                    tiles2: s(&[
                        "1m", "9m", "1p", "2p", "3p", "4p", "5p", "6p", "1s", "2s", "3s", "3z",
                        "3z",
                    ]),
                    tiles3: vec![],
                    paishan: String::new(),
                    doras: s(&["0p"]),
                },
            ),
            wrap(
                ".lq.RecordBaBei",
                &TestBaBei {
                    seat: 0,
                    doras: vec![],
                },
            ),
        ],
        version: 0,
        actions: vec![],
    };
    let sanma_replay =
        majsoul::parse_protobuf(&wrap(".lq.GameDetailRecords", &sanma_detail)).unwrap();
    assert_eq!(sanma_replay.config.mode, GameMode::ThreePlayer);
    assert!(exported(&sanma_replay.rounds()[0]).contains(&Event::Kita {
        actor: 0,
        pai: "N".into()
    }));

    // 已解码雀魂 JSON（RiichiEnv 形态数组）与 Protobuf 结果一致
    let mjsoul_json = serde_json::json!([
        {
            "name": "NewRound",
            "data": {
                "chang": 0, "ju": 0, "ben": 1, "liqibang": 1,
                "scores": [25000, 25000, 25000, 25000],
                "doras": ["0s"],
                "tiles0": ["1m","2m","3m","4m","5m","6m","7m","8m","9m","1s","2s","3s","5p","0p"],
                "tiles1": ["5p","5p","1p","2p","3p","4p","6p","7p","8p","9p","1z","2z","3z"],
                "tiles2": ["1m","1m","2m","2m","3m","3m","4m","4m","5m","5m","6m","6m","7z"],
                "tiles3": ["1s","1s","2s","2s","3s","3s","4s","4s","5s","5s","6s","6s","5z"],
                "paishan": "PAISHANHEX"
            }
        },
        { "name": "DiscardTile", "data": { "seat": 0, "tile": "0p", "is_liqi": true, "moqie": true } },
        { "name": "ChiPengGang", "data": { "seat": 1, "type": 1, "tiles": ["5p","5p","0p"], "froms": [1,1,0], "liqi": { "seat": 0, "failed": false } } },
        { "name": "DiscardTile", "data": { "seat": 1, "tile": "3z", "is_liqi": false, "moqie": false } },
        { "name": "DealTile", "data": { "seat": 1, "tile": "5p" } },
        { "name": "AnGangAddGang", "data": { "seat": 1, "type": 2, "tiles": "5p", "doras": ["0s", "7z"] } },
        {
            "name": "Hule",
            "data": {
                "hules": [{ "seat": 0, "hu_tile": "5p", "zimo": false, "li_doras": ["1z","2z"], "count": 4, "fu": 30, "point_rong": 12000, "fans": [{ "id": 1, "name": "Riichi", "val": 1 }] }],
                "delta_scores": [14300, -12300, 0, 0]
            }
        }
    ]);
    let json_replay = parse(&gzip(mjsoul_json.to_string().as_bytes())).unwrap();
    assert_eq!(json_replay.source, RecordSource::MajsoulJson);
    assert_eq!(json_replay.rounds(), replay.rounds());
}

// =========================================================================
// 4. 麻雀一番街（Riichi City）原生 JSON 解析（四麻旋转座次/副露/杠宝牌/双响 + 三麻拔北）
// =========================================================================

#[test]
fn riichi_city_native_json_parses_4p_seat_rotation_melds_dora_and_3p_kita() {
    // 构造带 14 张王牌的牌山：倒数 5=0x105(5pr), 6=0x31(E), 7=0x115(5sr), 8=0x41(S)
    let mut paishan = vec![0x21u32; 20];
    let len = paishan.len();
    paishan[len - 5] = 0x105; // 初始表宝牌 5pr
    paishan[len - 6] = 0x31; // 初始里宝牌 E
    paishan[len - 7] = 0x115; // 第二表宝牌 5sr
    paishan[len - 8] = 0x41; // 第二里宝牌 S

    // 注意：东一庄家故意放在 position=2 (userId=300)，测试座次自动旋转到 Seat::EAST。
    let end_data = serde_json::json!({
        "end_type": 0,
        "user_profit": [
            { "user_id": 300, "point_profit": 8700 },
            { "user_id": 400, "point_profit": 0 },
            { "user_id": 100, "point_profit": -11600 },
            { "user_id": 200, "point_profit": 3900 }
        ],
        "win_info": [
            { "user_id": 300, "all_fu": 30, "all_fang_num": 4, "all_point": 7700, "fang_info": [{ "fang_type": 0, "fang_num": 1 }] },
            { "user_id": 200, "all_fu": 30, "all_fang_num": 3, "all_point": 3900, "fang_info": [{ "fang_type": 14, "fang_num": 1 }] }
        ]
    })
    .to_string();
    let game_end_data = serde_json::json!({
        "user_data": [
            { "user_id": 300, "point_num": 33700 },
            { "user_id": 400, "point_num": 25000 },
            { "user_id": 100, "point_num": 13400 },
            { "user_id": 200, "point_num": 28900 }
        ]
    })
    .to_string();
    let rc_4p = serde_json::json!({
        "code": 0,
        "data": {
            "keyValue": "rc-test-log-001",
            "roomName": "炎阳半庄",
            "handRecord": [{
                "quanFeng": 0x31,
                "changCi": 1,
                "benChangNum": 0,
                "paiShan": paishan,
                "players": [
                    { "userId": 100, "nickname": "WestPlayer",  "position": 0, "points": 25000 },
                    { "userId": 200, "nickname": "NorthPlayer", "position": 1, "points": 25000 },
                    { "userId": 300, "nickname": "EastDealer",  "position": 2, "points": 25000 },
                    { "userId": 400, "nickname": "SouthPlayer", "position": 3, "points": 25000 }
                ],
                "handEventRecord": [
                    // 起手：EastDealer(300) 有 14 张，最后一张 0x125 (5mr)
                    { "eventType": 1, "userId": 300, "data": serde_json::json!({ "hand_cards": [0x21,0x22,0x23,0x24,0x25,0x26,0x27,0x28,0x29,0x01,0x02,0x03,0x31,0x125] }).to_string() },
                    { "eventType": 1, "userId": 400, "data": serde_json::json!({ "hand_cards": [0x25,0x25,0x01,0x02,0x03,0x04,0x05,0x06,0x11,0x12,0x13,0x41,0x51] }).to_string() },
                    { "eventType": 1, "userId": 100, "data": serde_json::json!({ "hand_cards": [0x71,0x71,0x71,0x71,0x01,0x02,0x03,0x11,0x12,0x13,0x21,0x22,0x23] }).to_string() },
                    { "eventType": 1, "userId": 200, "data": serde_json::json!({ "hand_cards": [0x81,0x81,0x91,0x91,0x04,0x05,0x06,0x14,0x15,0x16,0x24,0x25,0x26] }).to_string() },
                    // 庄家首巡空摸牌 eventType=2 in_card=0（须忽略）
                    { "eventType": 2, "userId": 300, "data": r#"{"in_card":0}"# },
                    // 庄家立直摸切 5mr (move_cards_pos=[14] == hand_len(13)+1)
                    { "eventType": 4, "userId": 300, "data": serde_json::json!({ "action": 11, "card": 0x125, "is_li_zhi": true, "move_cards_pos": [14] }).to_string() },
                    // 鸣牌等待事件（忽略）
                    { "eventType": 3, "userId": 400, "data": "{}" },
                    // 南家(400) 碰 5mr
                    { "eventType": 4, "userId": 400, "data": serde_json::json!({ "action": 5, "card": 0x125, "group_cards": [0x25, 0x25] }).to_string() },
                    // 南家手切 1p
                    { "eventType": 4, "userId": 400, "data": serde_json::json!({ "action": 11, "card": 0x01, "is_li_zhi": false, "move_cards_pos": [1] }).to_string() },
                    // 西家(100) 摸牌后暗杠白 (0x71)
                    { "eventType": 2, "userId": 100, "data": serde_json::json!({ "in_card": 0x09 }).to_string() },
                    { "eventType": 4, "userId": 100, "data": serde_json::json!({ "action": 8, "card": 0x71, "group_cards": [0x71, 0x71, 0x71] }).to_string() },
                    // 翻杠宝牌（从 paiShan 取第 2 张 5sr）
                    { "eventType": 7, "userId": 100, "data": "{}" },
                    // 西家放铳给东家与北家（一炮双响）
                    { "eventType": 4, "userId": 100, "data": serde_json::json!({ "action": 11, "card": 0x09, "is_li_zhi": false, "move_cards_pos": [11] }).to_string() },
                    { "eventType": 5, "userId": 0, "data": end_data },
                    { "eventType": 6, "userId": 0, "data": game_end_data }
                ]
            }]
        }
    });

    let replay = parse(&gzip(rc_4p.to_string().as_bytes())).unwrap();
    assert_eq!(replay, riichi_city::parse_json(&rc_4p.to_string()).unwrap());
    let mut objects = rc_4p.clone();
    for event in objects["data"]["handRecord"][0]["handEventRecord"]
        .as_array_mut()
        .unwrap()
    {
        if let Some(text) = event["data"].as_str() {
            event["data"] = serde_json::from_str(text).unwrap();
        }
    }
    assert_eq!(replay, parse(objects.to_string().as_bytes()).unwrap());
    assert_eq!(replay.source, RecordSource::RiichiCityJson);
    assert_eq!(replay.config.mode, GameMode::FourPlayer);
    assert_eq!(replay.game_id.as_deref(), Some("rc-test-log-001"));
    assert_eq!(replay.players[Seat::EAST].name, "EastDealer");
    assert_eq!(replay.players[Seat::SOUTH].name, "SouthPlayer");
    assert_eq!(replay.players[Seat::WEST].name, "WestPlayer");
    assert_eq!(replay.players[Seat::NORTH].name, "NorthPlayer");
    assert_eq!(replay.players[Seat::EAST].final_points, Some(33_700));

    let r0 = &replay.rounds()[0];
    assert_eq!(indicators(r0), vec!["5pr", "5sr"]);
    assert_eq!(ura(r0), vec!["E", "S"]);
    assert_eq!(
        exported(r0)[1],
        Event::Tsumo {
            actor: 0,
            pai: "5mr".into()
        }
    );
    assert_eq!(exported(r0)[2], Event::Reach { actor: 0 });
    assert_eq!(
        exported(r0)[3],
        Event::Dahai {
            actor: 0,
            pai: "5mr".into(),
            tsumogiri: Some(true)
        }
    );
    assert_eq!(exported(r0)[4], Event::ReachAccepted { actor: 0 });
    assert!(exported(r0).contains(&Event::Pon {
        actor: 1,
        target: 0,
        pai: "5mr".into(),
        consumed: ["5m".into(), "5m".into()],
    }));
    assert!(exported(r0).contains(&Event::Ankan {
        actor: 2,
        consumed: ["P".into(), "P".into(), "P".into(), "P".into()],
    }));
    assert!(exported(r0).contains(&Event::Dora {
        dora_marker: "5sr".into()
    }));

    let ReplaySettlement::Agari { winners, deltas } = &r0.settlement else {
        panic!("expected Agari settlement");
    };
    assert_eq!(winners.len(), 2);
    assert_eq!(winners[0].seat, Seat::EAST);
    assert_eq!(winners[0].from, Seat::WEST);
    assert_eq!(winners[0].yaku[0].name, "Riichi");
    assert_eq!(winners[1].seat, Seat::NORTH);
    assert_eq!(deltas.unwrap().as_slice(), &[8_700, 0, -11_600, 3_900]);

    // 三麻一番街（含 action=13 拔北与流局）
    let rc_3p = serde_json::json!({
        "handRecord": [{
            "quanFeng": 0x31,
            "changCi": 1,
            "benChangNum": 0,
            "baoPaiCard": 0x105,
            "players": [
                { "userId": 1, "nickname": "A", "position": 0, "points": 35000 },
                { "userId": 2, "nickname": "B", "position": 1, "points": 35000 },
                { "userId": 3, "nickname": "C", "position": 2, "points": 35000 }
            ],
            "handEventRecord": [
                { "eventType": 1, "userId": 1, "data": { "hand_cards": [0x21,0x29,0x01,0x02,0x03,0x04,0x05,0x06,0x11,0x12,0x13,0x31,0x61,0x61] } },
                { "eventType": 1, "userId": 2, "data": { "hand_cards": [0x21,0x29,0x01,0x02,0x03,0x04,0x05,0x06,0x11,0x12,0x13,0x41,0x41] } },
                { "eventType": 1, "userId": 3, "data": { "hand_cards": [0x21,0x29,0x01,0x02,0x03,0x04,0x05,0x06,0x11,0x12,0x13,0x51,0x51] } },
                { "eventType": 4, "userId": 1, "data": { "action": 13, "card": 0x61 } },
                { "eventType": 2, "userId": 1, "data": { "in_card": 0x71 } },
                { "eventType": 4, "userId": 1, "data": { "action": 11, "card": 0x71, "is_li_zhi": false, "move_cards_pos": [14] } },
                { "eventType": 5, "userId": 0, "data": { "end_type": 7, "user_profit": [
                    { "user_id": 1, "point_profit": 2000 },
                    { "user_id": 2, "point_profit": -1000 },
                    { "user_id": 3, "point_profit": -1000 }
                ] } }
            ]
        }]
    });
    let r3 = riichi_city::parse_json(&rc_3p.to_string()).unwrap();
    assert_eq!(r3.config.mode, GameMode::ThreePlayer);
    assert!(exported(&r3.rounds()[0]).contains(&Event::Kita {
        actor: 0,
        pai: "N".into()
    }));

    // 导出 MJAI JSONL 再重新解析往返一致
    let jsonl = replay.to_mjai_jsonl().unwrap();
    let roundtrip = replay_mjai::parse_jsonl(&jsonl).unwrap();
    assert_eq!(roundtrip.to_mjai_events(), replay.to_mjai_events());
    assert_eq!(
        parse(jsonl.as_bytes()).unwrap().to_mjai_events(),
        replay.to_mjai_events()
    );
}

#[test]
fn majsoul_notile_liuju_ankan_and_riichi_city_kakan_tsumo_and_suggested_configs() {
    // 1) 雀魂 RecordAnGangAddGang (暗杠保留赤五) + RecordNoTile (荒牌流局听牌) + RecordLiuJu (四家立直)
    let mjsoul_json = serde_json::json!({
        "head": {
            "uuid": "ms-draw-test",
            "config": { "mode": { "mode": 1 } },
            "accounts": [
                { "account_id": 1, "seat": 0, "nickname": "P0" },
                { "account_id": 2, "seat": 1, "nickname": "P1" },
                { "account_id": 3, "seat": 2, "nickname": "P2" },
                { "account_id": 4, "seat": 3, "nickname": "P3" }
            ]
        },
        "data": {
            "actions": [
                {
                    "name": ".lq.RecordNewRound",
                    "data": {
                        "chang": 0, "ju": 0, "ben": 0, "liqibang": 0,
                        "scores": [25000, 25000, 25000, 25000],
                        "dora": "1m",
                        "tiles0": ["0m","5m","5m","5m","1p","2p","3p","4p","5p","6p","7p","8p","9p","1z"],
                        "tiles1": ["1s","2s","3s","4s","5s","6s","7s","8s","9s","1z","2z","3z","4z"],
                        "tiles2": ["1s","2s","3s","4s","5s","6s","7s","8s","9s","1z","2z","3z","4z"],
                        "tiles3": ["1s","2s","3s","4s","5s","6s","7s","8s","9s","1z","2z","3z","4z"]
                    }
                },
                { "name": ".lq.RecordAnGangAddGang", "data": { "seat": 0, "type": 3, "tiles": "5m", "doras": ["1m", "2m"] } },
                {
                    "name": ".lq.RecordNoTile",
                    "data": {
                        "liujumanguan": false,
                        "players": [{ "tingpai": true }, { "tingpai": false }, { "tingpai": true }, { "tingpai": false }],
                        "scores": [{ "delta_scores": [1500, -1500, 1500, -1500] }]
                    }
                },
                {
                    "name": ".lq.RecordNewRound",
                    "data": {
                        "chang": 0, "ju": 1, "ben": 1, "liqibang": 0,
                        "scores": [26500, 23500, 26500, 23500],
                        "dora": "3p",
                        "tiles0": ["1m","2m","3m","4m","5m","6m","7m","8m","9m","1p","2p","3p","4p"],
                        "tiles1": ["1m","2m","3m","4m","5m","6m","7m","8m","9m","1p","2p","3p","4p","5p"],
                        "tiles2": ["1m","2m","3m","4m","5m","6m","7m","8m","9m","1p","2p","3p","4p"],
                        "tiles3": ["1m","2m","3m","4m","5m","6m","7m","8m","9m","1p","2p","3p","4p"]
                    }
                },
                { "name": ".lq.RecordDiscardTile", "data": { "seat": 1, "tile": "5p", "is_liqi": true, "moqie": true } },
                { "name": ".lq.RecordLiuJu", "data": { "type": 3, "seat": 1, "liqi": { "seat": 1, "failed": false } } }
            ]
        }
    });
    let ms = majsoul::parse_json(&mjsoul_json.to_string()).unwrap();
    assert_eq!(ms, parse(mjsoul_json.to_string().as_bytes()).unwrap());
    assert_eq!(ms.config.length, GameLength::Tonpuu);
    assert_eq!(ms.rounds().len(), 2);
    assert!(exported(&ms.rounds()[0]).contains(&Event::Ankan {
        actor: 0,
        consumed: ["5mr".into(), "5m".into(), "5m".into(), "5m".into()],
    }));
    let ReplaySettlement::Draw {
        reason,
        tenpai,
        deltas,
        ..
    } = &ms.rounds()[0].settlement
    else {
        panic!("expected draw");
    };
    assert_eq!(reason.as_deref(), Some("exhaustive_draw"));
    assert_eq!(tenpai.unwrap().as_slice(), &[true, false, true, false]);
    assert_eq!(deltas.unwrap().as_slice(), &[1500, -1500, 1500, -1500]);

    assert!(exported(&ms.rounds()[1]).contains(&Event::ReachAccepted { actor: 1 }));
    let ReplaySettlement::Draw { reason, .. } = &ms.rounds()[1].settlement else {
        panic!("expected four_riichi draw");
    };
    assert_eq!(reason.as_deref(), Some("four_riichi"));
    assert!(ms.config.clone().validate().is_ok());

    // 2) 一番街：吃 + 碰赤五 + 加杠保留赤五 + 显式 eventType=7 宝牌 + 自摸结算
    let rc_tsumo = serde_json::json!({
        "handRecord": [{
            "quanFeng": 0x31,
            "changCi": 1,
            "benChangNum": 0,
            "baoPaiCard": 0x21,
            "players": [
                { "userId": 1, "nickname": "E", "position": 0, "points": 25000 },
                { "userId": 2, "nickname": "S", "position": 1, "points": 25000 },
                { "userId": 3, "nickname": "W", "position": 2, "points": 25000 },
                { "userId": 4, "nickname": "N", "position": 3, "points": 25000 }
            ],
            "handEventRecord": [
                { "eventType": 1, "userId": 1, "data": { "hand_cards": [0x21,0x22,0x23,0x24,0x25,0x26,0x27,0x28,0x29,0x01,0x02,0x03,0x05,0x105] } },
                { "eventType": 1, "userId": 2, "data": { "hand_cards": [0x05,0x05,0x01,0x02,0x03,0x11,0x12,0x13,0x21,0x22,0x23,0x31,0x41] } },
                { "eventType": 1, "userId": 3, "data": { "hand_cards": [0x01,0x02,0x03,0x04,0x05,0x06,0x07,0x08,0x09,0x11,0x12,0x13,0x51] } },
                { "eventType": 1, "userId": 4, "data": { "hand_cards": [0x11,0x12,0x13,0x14,0x15,0x16,0x17,0x18,0x19,0x21,0x22,0x23,0x61] } },
                { "eventType": 4, "userId": 1, "data": { "action": 11, "card": 0x105, "is_li_zhi": false, "move_cards_pos": [14] } },
                { "eventType": 4, "userId": 2, "data": { "action": 5, "card": 0x105, "group_cards": [0x05, 0x05] } },
                { "eventType": 4, "userId": 2, "data": { "action": 11, "card": 0x41, "is_li_zhi": false, "move_cards_pos": [10] } },
                { "eventType": 2, "userId": 2, "data": { "in_card": 0x05 } },
                { "eventType": 4, "userId": 2, "data": { "action": 9, "card": 0x05 } },
                { "eventType": 7, "userId": 2, "data": { "cards": [0x21, 0x91] } },
                { "eventType": 2, "userId": 2, "data": { "in_card": 0x31 } },
                {
                    "eventType": 5,
                    "userId": 0,
                    "data": {
                        "end_type": 1,
                        "user_profit": [
                            { "user_id": 1, "point_profit": -4000 },
                            { "user_id": 2, "point_profit": 8000 },
                            { "user_id": 3, "point_profit": -2000 },
                            { "user_id": 4, "point_profit": -2000 }
                        ],
                        "win_info": [
                            { "user_id": 2, "all_fu": 40, "all_fang_num": 4, "all_point": 8000, "fang_info": [{ "fang_type": 3, "fang_num": 1 }] }
                        ]
                    }
                }
            ]
        }]
    });
    let rc = riichi_city::parse_json(&rc_tsumo.to_string()).unwrap();
    assert!(exported(&rc.rounds()[0]).contains(&Event::Kakan {
        actor: 1,
        pai: "5p".into(),
        consumed: ["5pr".into(), "5p".into(), "5p".into()],
    }));
    assert!(exported(&rc.rounds()[0]).contains(&Event::Dora {
        dora_marker: "C".into()
    }));
    assert!(exported(&rc.rounds()[0]).contains(&Event::Hora {
        actor: 1,
        target: 1,
        pai: Some("E".into()),
        deltas: Some(vec![-4000, 8000, -2000, -2000]),
        ura_markers: None,
    }));
    assert!(rc.config.clone().validate().is_ok());

    // 3) 视角过滤：观察西家时只能看到西家起手和摸牌，其余三家隐藏为 `?`。
    let west_view = rc.seat_mjai_events(Seat::WEST).unwrap();
    let Event::StartKyoku { tehais, .. } = &west_view[1] else {
        unreachable!()
    };
    assert!(tehais[0].iter().all(|t| t == "?"));
    assert!(tehais[1].iter().all(|t| t == "?"));
    assert!(tehais[2].iter().all(|t| t != "?"));
    assert!(tehais[3].iter().all(|t| t == "?"));
}

#[test]
fn native_replay_retains_rules_and_allows_explicit_overrides() {
    use riichi_mahjong::trace::EngineLog;

    use riichi_mahjong::rules::GameConfig;

    let mut config = GameConfig::tenhou(GameMode::ThreePlayer, GameLength::Tonpuu);
    config.starting_points = 40_000;
    let record = EngineLog::new(config.clone());
    let replay = record.to_record().unwrap();
    assert_eq!(replay.config.clone(), config);
    assert_eq!(replay.audit(None).unwrap().config, config);

    let fallback = GameConfig::majsoul(config.mode, config.length);
    assert_eq!(
        replay.audit(Some(fallback.clone())).unwrap().config,
        fallback
    );

    let json = serde_json::to_string(&replay).unwrap();
    assert_eq!(serde_json::from_str::<Record>(&json).unwrap(), replay);
}

#[test]
fn external_and_native_replays_audit_through_event_tracker() {
    use riichi_mahjong::core::{Action, Response, SeatMap, Tile, TileType, Wall};
    use riichi_mahjong::engine::{
        Choice, ChoiceOptions, Engine, EventTracker, GameMessage, NextStep, SubmitStatus,
    };
    use riichi_mahjong::trace::{
        decode_archived_json, encode_archived_json, ArchivedLog, EngineLog, LogEntry, LogMetadata,
        MessageId,
    };

    use riichi_mahjong::rules::{GameConfig, GameLength, Tobi};

    // 1) 原生引擎跑出一局含立直与荣和的完整对局 -> ArchivedLog 信封 -> Replay -> audit_strict。
    let mut config = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Tonpuu);
    config.starting_points = 1_000;
    config.end.tobi = Tobi::BelowZero;

    let mut engine = Engine::new(config.clone()).unwrap();
    let mut record = EngineLog::new(config.clone());
    let mut next_msg = 1u64;
    let mut submit = |engine: &mut Engine, record: &mut EngineLog, msg: GameMessage| {
        let id = MessageId::new(next_msg);
        next_msg += 1;
        record.events.push(LogEntry::MessageReceived {
            message_id: id,
            message: msg.clone(),
        });
        let res = engine.submit(msg);
        assert_eq!(res.status, SubmitStatus::Accepted);
        record.events.push(LogEntry::MessageProcessed {
            message_id: id,
            status: res.status,
            changes: res.changes,
            next: res.next,
        });
    };

    // 构造合法牌山：南家起手听 5p，东家摸切 5p#3 放铳（确保无重复物理牌）。
    let mut used = [false; 136];
    let mut slots: [Option<Tile>; 136] = [None; 136];
    let p5_3 = TileType::PIN_5.with_copy(3).unwrap();
    slots[52] = Some(p5_3);
    used[usize::from(p5_3.id())] = true;
    let south_specs = [
        (TileType::MAN_1, 0),
        (TileType::MAN_2, 0),
        (TileType::MAN_3, 0),
        (TileType::MAN_4, 0),
        (TileType::MAN_5, 1),
        (TileType::MAN_6, 0),
        (TileType::MAN_7, 0),
        (TileType::MAN_8, 0),
        (TileType::MAN_9, 0),
        (TileType::PIN_4, 0),
        (TileType::PIN_6, 0),
        (TileType::SOUTH, 0),
        (TileType::SOUTH, 1),
    ];
    let south_positions: Vec<usize> = (0..3)
        .flat_map(|b| (16 * b + 4)..(16 * b + 8))
        .chain(std::iter::once(49))
        .collect();
    for (pos, (kind, copy)) in south_positions.into_iter().zip(south_specs) {
        let t = kind.with_copy(copy).unwrap();
        slots[pos] = Some(t);
        used[usize::from(t.id())] = true;
    }
    let mut rest = (0u8..136).filter(|&id| !used[usize::from(id)]);
    let tiles: Vec<Tile> = slots
        .into_iter()
        .map(|s| s.unwrap_or_else(|| Tile::from_id(rest.next().unwrap()).unwrap()))
        .collect();
    let wall = Wall::new(tiles).unwrap();

    let NextStep::AwaitWall { window_id } = engine.next() else {
        unreachable!()
    };
    submit(
        &mut engine,
        &mut record,
        GameMessage::Wall { window_id, wall },
    );
    let NextStep::Choose { window_id, .. } = engine.next() else {
        unreachable!()
    };
    submit(
        &mut engine,
        &mut record,
        GameMessage::Choose {
            window_id,
            seat: Seat::EAST,
            choice: Choice::Action(Action::Discard(p5_3)),
        },
    );
    let NextStep::Choose { window_id, .. } = engine.next() else {
        unreachable!()
    };
    let south_opts = engine.options(window_id, Seat::SOUTH).unwrap();
    assert!(matches!(south_opts, ChoiceOptions::Responses(r) if r.contains(&Response::Ron)));
    submit(
        &mut engine,
        &mut record,
        GameMessage::Choose {
            window_id,
            seat: Seat::SOUTH,
            choice: Choice::Response(Response::Ron),
        },
    );
    assert_eq!(engine.next(), NextStep::Finished);

    let archived = ArchivedLog::new(
        record,
        LogMetadata {
            game_id: Some("audit-1".into()),
            title: Some("Native Audit".into()),
            player_names: Some(SeatMap::new_four([
                "E".into(),
                "S".into(),
                "W".into(),
                "N".into(),
            ])),
            ..LogMetadata::default()
        },
    );
    let restored = decode_archived_json(encode_archived_json(&archived).unwrap()).unwrap();
    let replay = restored.to_record().unwrap();
    assert_eq!(replay.game_id.as_deref(), Some("audit-1"));
    assert_eq!(replay.rule_label.as_deref(), Some("Native Audit"));
    assert_eq!(replay.player_names(), vec!["E", "S", "W", "N"]);

    let json = serde_json::to_string(&replay).unwrap();
    let replay: Record = serde_json::from_str(&json).unwrap();
    let audit = replay.audit_strict(None).unwrap();
    assert_eq!(audit.config, config);
    assert_eq!(audit, replay.audit_strict(Some(config.clone())).unwrap());
    assert!(audit.is_strictly_legal());
    assert!(audit.game_end.is_verified());
    assert_eq!(audit.game_end.points_checked, 4);
    assert_eq!(audit.game_end.scores_checked, 4);
    assert!(audit.is_fully_verified());
    let mut exact_only = replay.clone();
    for player in exact_only.players.values_mut() {
        player.final_points = None;
        player.final_score = None;
    }
    exact_only.audit_verified(None).unwrap();
    let mut duplicate = replay.clone();
    for (seat, player) in duplicate.players.iter_mut() {
        let score = duplicate.result.as_ref().unwrap().rankings[seat].score;
        assert_eq!(score.denominator.get(), 1);
        player.final_score = Some((score.numerator as f64 / 1000.0).to_string());
    }
    duplicate.audit_verified(None).unwrap();
    duplicate.players[Seat::EAST].final_score = Some("-99999".into());
    assert!(duplicate.audit_strict(None).is_err());
    assert_eq!(audit.rounds.len(), 1);
    assert_eq!(audit.rounds[0].discards_checked, 1);
    assert_eq!(audit.rounds[0].tenpai_at_end[Seat::SOUTH], Some(true));

    // 2) 单座位局部视角 EventTracker 消费 `seat_mjai_events(Seat::SOUTH)`，同样可精确计算向听/听牌。
    let south_events = replay.seat_mjai_events(Seat::SOUTH).unwrap();
    let mut tracker = EventTracker::for_seat(config, Seat::SOUTH).unwrap();
    for ev in &south_events {
        tracker.apply_mjai_event(ev).unwrap();
    }
    assert_eq!(tracker.is_tenpai(Seat::SOUTH), Some(true));
    assert_eq!(tracker.is_tenpai(Seat::EAST), None);
}

use serde::Serialize;

use crate::rules::GameConfig;

use super::{ArchivedRecord, GameEvent, GameRecord, RecordError, RecordLine};

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum BorrowedLine<'a> {
    Header { config: &'a GameConfig },
    Event(&'a GameEvent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredJsonl {
    pub record: GameRecord,
    /// Byte length of the valid prefix to retain from the original input.
    pub valid_bytes: usize,
    pub discarded_bytes: usize,
}

fn json_error(e: serde_json::Error) -> RecordError {
    RecordError::Json { detail: e.to_string() }
}

pub fn encode_json(record: &GameRecord) -> Result<String, RecordError> {
    record.validate()?;
    serde_json::to_string(record).map_err(json_error)
}

pub fn decode_json(bytes: impl AsRef<[u8]>) -> Result<GameRecord, RecordError> {
    let record: GameRecord = serde_json::from_slice(bytes.as_ref()).map_err(json_error)?;
    record.validate()?;
    Ok(record)
}

pub fn encode_archived_json(archived: &ArchivedRecord) -> Result<String, RecordError> {
    archived.validate()?;
    serde_json::to_string(archived).map_err(json_error)
}

pub fn decode_archived_json(bytes: impl AsRef<[u8]>) -> Result<ArchivedRecord, RecordError> {
    let archived: ArchivedRecord = serde_json::from_slice(bytes.as_ref()).map_err(json_error)?;
    archived.validate()?;
    Ok(archived)
}

/// Encodes a single record line with a trailing LF, ready for append-only durable storage.
pub fn encode_line(line: &RecordLine) -> Result<String, RecordError> {
    let mut encoded = serde_json::to_string(line).map_err(json_error)?;
    encoded.push('\n');
    Ok(encoded)
}

fn decode_at(bytes: &[u8], line: usize) -> Result<RecordLine, RecordError> {
    let err = |e: serde_json::Error| RecordError::Jsonl { line, detail: e.to_string() };
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if bytes.contains(&b'\n') {
        return Err(RecordError::Jsonl { line, detail: "expected exactly one line".into() });
    }
    serde_json::from_slice(bytes).map_err(err)
}

pub fn decode_line(bytes: impl AsRef<[u8]>) -> Result<RecordLine, RecordError> {
    decode_at(bytes.as_ref(), 1)
}

pub fn encode_jsonl(record: &GameRecord) -> Result<String, RecordError> {
    record.validate()?;
    let mut bytes = Vec::new();
    serde_json::to_writer(&mut bytes, &BorrowedLine::Header { config: &record.config })
        .map_err(json_error)?;
    bytes.push(b'\n');
    for event in &record.events {
        serde_json::to_writer(&mut bytes, &BorrowedLine::Event(event)).map_err(json_error)?;
        bytes.push(b'\n');
    }
    Ok(String::from_utf8(bytes).expect("serde_json emits UTF-8"))
}

pub fn decode_jsonl(bytes: impl AsRef<[u8]>) -> Result<GameRecord, RecordError> {
    read_lines(bytes.as_ref(), false).map(|r| r.record)
}

/// Strips only a truncated final line lacking LF after a complete header line when parsing hits EOF.
/// Complete lines with unknown tags or missing fields always return an error.
pub fn decode_jsonl_recovering_tail(bytes: impl AsRef<[u8]>) -> Result<RecoveredJsonl, RecordError> {
    read_lines(bytes.as_ref(), true)
}

fn skip_space(mut bytes: &[u8]) -> &[u8] {
    while matches!(bytes.first(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        bytes = &bytes[1..];
    }
    bytes
}

/// Recognizes encoder-emitted tags for tail repair only; complete lines take the standard serde path.
fn event_envelope_prefix(bytes: &[u8]) -> bool {
    let bytes = skip_space(bytes);
    if !bytes.starts_with(b"{") { return false; }
    [b"\"message_received\"".as_slice(), b"\"message_processed\""].into_iter().any(|kind| {
        let mut rest = bytes;
        for token in [b"{".as_slice(), b"\"event\"", b":", b"{", kind, b":", b"{"] {
            rest = skip_space(rest);
            if rest.len() < token.len() { return token.starts_with(rest); }
            let Some(tail) = rest.strip_prefix(token) else { return false };
            rest = tail;
        }
        true
    })
}

fn torn_json(bytes: &[u8]) -> bool {
    if !event_envelope_prefix(bytes) { return false; }
    let prefix = match std::str::from_utf8(bytes) {
        Ok(_) => bytes,
        Err(e) if e.error_len().is_none() => {
            let prefix = &bytes[..e.valid_up_to()];
            // 原字符只能出现在可接受普通字符的字符串位置。补齐测试字符串；
            // 在字符串外、反斜线之后、未完成的 Unicode 转义中均会得到语法错误。
            let mut probe = prefix.to_vec();
            probe.extend_from_slice(b"xxxx\"");
            if !serde_json::from_slice::<serde_json::Value>(&probe).is_err_and(|e| e.is_eof()) {
                return false;
            }
            prefix
        }
        Err(_) => return false,
    };
    match serde_json::from_slice::<RecordLine>(prefix) {
        Err(e) if e.is_eof() => true,
        Err(e) if e.is_data() && prefix.len() == bytes.len() => unfinished_wire_integer(prefix),
        _ => false,
    }
}

/// EOF can cause serde to commit a partial integer early (for example reading `2` from seat `29`).
/// Truncation recovery is allowed only if appending digits and whitespace advances strict decoding to the new EOF.
fn unfinished_wire_integer(prefix: &[u8]) -> bool {
    let digits_len = prefix.iter().rev().take_while(|b| b.is_ascii_digit()).count();
    // 需要补位才能通过领域校验的牌、风及座位编码均在 u8 范围内。
    // 其余普通整数的合法十进制前缀由上面的 EOF 分支直接处理。
    if !(1..=2).contains(&digits_len) { return false; }
    let (head, digits) = prefix.split_at(prefix.len() - digits_len);
    if digits[0] == b'0' || !matches!(head.trim_ascii_end().last(), Some(b':' | b'[' | b',')) {
        return false;
    }

    let stem = digits.iter().fold(0u16, |n, &b| 10 * n + u16::from(b - b'0'));
    let mut probe = prefix.to_vec();
    for scale in [10, 100] {
        let first = stem * scale;
        let last = (first + scale - 1).min(u16::from(u8::MAX));
        for value in first..=last {
            probe.truncate(head.len());
            probe.extend_from_slice(value.to_string().as_bytes());
            probe.push(b' ');
            if serde_json::from_slice::<RecordLine>(&probe).is_err_and(|e| e.is_eof()) {
                return true;
            }
        }
    }
    false
}

fn read_lines(bytes: &[u8], recover: bool) -> Result<RecoveredJsonl, RecordError> {
    let mut record: Option<GameRecord> = None;
    let mut valid_bytes = 0;
    for (i, raw) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
        let line = i + 1;
        let last = valid_bytes + raw.len() == bytes.len();
        let decoded = match decode_at(raw, line) {
            Ok(value) => value,
            Err(RecordError::Jsonl { .. })
                if recover && record.is_some() && last && !raw.ends_with(b"\n") && torn_json(raw) =>
            {
                break;
            }
            Err(RecordError::Jsonl { detail, .. }) if !last => {
                return Err(RecordError::CorruptMiddle { line, detail });
            }
            Err(error) => return Err(error),
        };
        match decoded {
            RecordLine::Header { config } if record.is_none() => record = Some(GameRecord::new(config)),
            RecordLine::Header { .. } => return Err(RecordError::DuplicateHeader { line }),
            RecordLine::Event(event) => {
                record.as_mut().ok_or(RecordError::MissingHeader)?.events.push(event);
            }
        }
        valid_bytes += raw.len();
    }
    let record = record.ok_or(RecordError::MissingHeader)?;
    record.validate()?;
    Ok(RecoveredJsonl { record, valid_bytes, discarded_bytes: bytes.len() - valid_bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::test_support::{complete, rules};

    #[test]
    fn whole_game_round_trips_both_encodings() {
        let record = complete(false, true, true);
        let json = encode_json(&record).unwrap();
        let lines = encode_jsonl(&record).unwrap();
        assert_eq!(decode_json(&json).unwrap(), record);
        assert_eq!(decode_jsonl(&lines).unwrap(), record);
        assert_eq!(decode_jsonl(lines.replace('\n', "\r\n")).unwrap(), record);
        assert_eq!(decode_jsonl(lines.trim_end_matches('\n')).unwrap(), record);
        assert_eq!(lines.lines().count(), record.events.len() + 1);
        for line in lines.lines() {
            let typed = decode_line(line).unwrap();
            assert_eq!(encode_line(&typed).unwrap(), format!("{line}\n"));
        }
    }

    #[test]
    fn record_and_header_reject_unknown_and_duplicate_fields() {
        let record = GameRecord::new(rules());
        let mut value = serde_json::to_value(&record).unwrap();
        value["unexpected"] = serde_json::json!(1);
        assert!(matches!(decode_json(value.to_string()), Err(RecordError::Json { .. })));
        let encoded = encode_json(&record).unwrap().replacen(
            "\"events\":[]", "\"events\":[],\"events\":[]", 1,
        );
        assert!(decode_json(encoded).is_err());
        let header = encode_jsonl(&record).unwrap();
        let malformed_header = header.replacen("\"header\":{", "\"header\":{\"unexpected\":1,", 1);
        assert!(matches!(decode_jsonl_recovering_tail(malformed_header), Err(RecordError::Jsonl { line: 1, .. })));
        assert_eq!(decode_jsonl(format!("{header}{header}")).unwrap_err(), RecordError::DuplicateHeader { line: 2 });
        assert_eq!(decode_jsonl("").unwrap_err(), RecordError::MissingHeader);
    }

    #[test]
    fn every_unterminated_cut_of_an_encoded_event_is_recoverable() {
        use crate::core::{Response, Seat};
        use crate::engine::{Choice, GameMessage, WindowId};
        use crate::record::MessageId;

        let record = GameRecord::new(rules());
        let header = encode_jsonl(&record).unwrap();
        let line = encode_line(&RecordLine::Event(GameEvent::MessageReceived {
            message_id: MessageId::new(1),
            message: GameMessage::Choose {
                window_id: WindowId::new(12), seat: Seat::WEST, choice: Choice::Response(Response::Pass),
            },
        })).unwrap();
        let object = line.trim_end_matches('\n').as_bytes();
        for cut in 1..object.len() {
            let input = [header.as_bytes(), &object[..cut]].concat();
            let got = decode_jsonl_recovering_tail(input).unwrap_or_else(|e| panic!("cut {cut}: {e}"));
            assert_eq!((got.valid_bytes, got.discarded_bytes), (header.len(), cut));
            assert_eq!(got.record, record);
        }
        let got = decode_jsonl_recovering_tail([header.as_bytes(), object].concat()).unwrap();
        assert_eq!(got.discarded_bytes, 0);
        assert_eq!(got.record.events.len(), 1);
    }

    #[test]
    fn only_an_unterminated_seat_number_with_a_valid_completion_is_recoverable() {
        let head = br#"{"event":{"message_received":{"message_id":1,"message":{"choose":{"window_id":12,"seat":"#;
        for (suffix, recoverable) in [
            (b"2".as_slice(), true),   // 27、28、29
            (b"3".as_slice(), true),   // 30
            (b"0".as_slice(), false),  // JSON 整数不能续写前导零
            (b"9".as_slice(), false),  // 没有以 9 开头的座位
            (b"31".as_slice(), false),
            (b"2 ".as_slice(), false), // 空格或逗号已结束整数
            (b"2,".as_slice(), false),
            (br#"2,"choice":2"#.as_slice(), false), // 补最后的数字无法修复前面的座位
        ] {
            assert_eq!(torn_json(&[head.as_slice(), suffix].concat()), recoverable, "{suffix:?}");
        }
    }

    #[test]
    fn cuts_inside_three_digit_wall_tiles_and_cursor_preserve_the_header() {
        use crate::engine::{GameMessage, WindowId};
        use crate::record::MessageId;

        let record = GameRecord::new(rules());
        let header = encode_jsonl(&record).unwrap();
        let event = GameEvent::MessageReceived {
            message_id: MessageId::new(1),
            message: GameMessage::Wall {
                window_id: WindowId::new(1),
                wall: crate::record::test_support::wall(),
            },
        };
        let line = encode_line(&RecordLine::Event(event)).unwrap();
        for marker in [",135", "\"back\":135"] {
            let number_start = line.find(marker).expect("fixture contains the three-digit value")
                + marker.len() - 3;
            for digits in [1, 2] {
                let cut = number_start + digits;
                let input = [header.as_bytes(), &line.as_bytes()[..cut]].concat();
                let recovered = decode_jsonl_recovering_tail(input).unwrap();
                assert_eq!((recovered.valid_bytes, recovered.discarded_bytes), (header.len(), cut));
                assert_eq!(recovered.record, record);
            }
        }
    }

    #[test]
    fn impossible_prefixes_and_duplicate_headers_are_never_repaired() {
        let header = encode_jsonl(&GameRecord::new(rules())).unwrap();
        for suffix in [
            b" ".as_slice(), b"\r", b"[1,2", b"\"abc", b"\xc3", b"{\"wrong",
            b"{\"event\":\xc3", b"{\"header\":", b"{\"event\":{\"wrong",
            b"{\"event\":{\"message_received\":{\xc3",
            b"{\"event\":{\"message_received\":{\"message_id\":\xc3",
            b"{\"event\":{\"message_received\":{\"\\\xc3",
            b"{\"event\":{\"message_received\":{\"\\u0\xc3",
            b"{\"event\":{\"message_received\":{},",
            b"{\"header\":{\"unexpected\":1}}",
        ] {
            let input = [header.as_bytes(), suffix].concat();
            assert!(decode_jsonl_recovering_tail(input).is_err(), "{suffix:?}");
        }
        for ending in [b"".as_slice(), b"\n", b"\n{}"] {
            let duplicate = header.trim_end_matches('\n').as_bytes();
            let input = [header.as_bytes(), duplicate, ending].concat();
            assert_eq!(decode_jsonl_recovering_tail(input), Err(RecordError::DuplicateHeader { line: 2 }));
        }
    }

    #[test]
    fn recovery_discards_only_an_unterminated_torn_final_line() {
        let mut record = complete(false, false, false);
        let last = record.events.pop().unwrap();
        let prefix = encode_jsonl(&record).unwrap();
        let line = encode_line(&RecordLine::Event(last)).unwrap();
        let mut torn = prefix.as_bytes().to_vec();
        torn.extend_from_slice(&line.as_bytes()[..line.len() / 2]);

        assert!(decode_jsonl(&torn).is_err());
        let recovered = decode_jsonl_recovering_tail(&torn).unwrap();
        assert_eq!(recovered.valid_bytes, prefix.len());
        assert_eq!(recovered.discarded_bytes, torn.len() - prefix.len());
        assert_eq!(recovered.record, record);
        assert!(recovered.record.verify_replay().unwrap().trailing_received.is_some());

        torn.push(b'\n');
        assert!(decode_jsonl_recovering_tail(&torn).is_err());
        torn.extend_from_slice(line.as_bytes());
        assert!(matches!(decode_jsonl_recovering_tail(&torn), Err(RecordError::CorruptMiddle { .. })));
        assert!(decode_jsonl_recovering_tail(format!("{prefix}{{\"event\":{{\"unknown\":0}}}}")).is_err());
        assert!(decode_jsonl_recovering_tail(b"{\"header\":").is_err());

        let mut utf8 = prefix.as_bytes().to_vec();
        utf8.extend_from_slice(b"{\"event\":{\"message_received\":{\"");
        utf8.push(0xe7);
        assert_eq!(decode_jsonl_recovering_tail(utf8).unwrap().valid_bytes, prefix.len());
    }

    #[test]
    fn archived_record_envelope_preserves_metadata_without_altering_fingerprint() {
        use crate::core::SeatMap;
        use crate::record::RecordMetadata;

        let record = complete(false, true, false);
        let fp = record.fingerprint().unwrap();
        let meta = RecordMetadata {
            game_id: Some("match-42".into()),
            source: Some("local-server".into()),
            title: Some("雀魂玉之间半庄".into()),
            started_at: Some("2026-12-03T04:00:00Z".into()),
            player_names: Some(SeatMap::new_four([
                "Alice".into(),
                "Bob".into(),
                "Carol".into(),
                "Dave".into(),
            ])),
            tags: [("tier".into(), "jade".into())].into_iter().collect(),
        };
        let archived = ArchivedRecord::new(record, meta);
        assert_eq!(archived.fingerprint().unwrap(), fp);

        let encoded = encode_archived_json(&archived).unwrap();
        let decoded = decode_archived_json(&encoded).unwrap();
        assert_eq!(decoded, archived);
        assert_eq!(decoded.fingerprint().unwrap(), fp);

        // 三人名字塞进四人牌谱必须在校验时报错。
        let mut bad = archived;
        bad.metadata.player_names = Some(SeatMap::new_three(["A".into(), "B".into(), "C".into()]));
        assert!(bad.validate().is_err());
        assert!(encode_archived_json(&bad).is_err());
    }
}

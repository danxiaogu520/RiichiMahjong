use serde::{Deserialize, Serialize, Serializer};

use crate::rules::GameConfig;

use super::{ArchivedLog, EngineLog, LogEntry, LogError, LogLine};

/// Wire format shared by JSON records, archived records and JSONL headers.
pub const LOG_FORMAT_VERSION: u32 = 1;

fn check_version(version: u32) -> Result<(), LogError> {
    match version {
        LOG_FORMAT_VERSION => Ok(()),
        _ => Err(LogError::UnsupportedFormatVersion { version }),
    }
}

// Borrow on write and own on read. The version belongs to the encoding only.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WireLog<C, E> {
    format_version: u32,
    config: C,
    events: E,
}

impl Serialize for EngineLog {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        WireLog {
            format_version: LOG_FORMAT_VERSION,
            config: &self.config,
            events: &self.events,
        }
        .serialize(serializer)
    }
}

impl TryFrom<WireLog<GameConfig, Vec<LogEntry>>> for EngineLog {
    type Error = LogError;

    fn try_from(raw: WireLog<GameConfig, Vec<LogEntry>>) -> Result<Self, Self::Error> {
        check_version(raw.format_version)?;
        Ok(Self {
            config: raw.config,
            events: raw.events,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum WireLine<C, E> {
    Header { format_version: u32, config: C },
    Event(E),
}

type BorrowedLine<'a> = WireLine<&'a GameConfig, &'a LogEntry>;

impl Serialize for LogLine {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Header { config } => BorrowedLine::Header {
                format_version: LOG_FORMAT_VERSION,
                config,
            },
            Self::Event(event) => BorrowedLine::Event(event),
        }
        .serialize(serializer)
    }
}

impl TryFrom<WireLine<GameConfig, LogEntry>> for LogLine {
    type Error = LogError;

    fn try_from(raw: WireLine<GameConfig, LogEntry>) -> Result<Self, Self::Error> {
        match raw {
            WireLine::Header {
                format_version,
                config,
            } => {
                check_version(format_version)?;
                Ok(Self::Header { config })
            }
            WireLine::Event(event) => Ok(Self::Event(event)),
        }
    }
}

// On failure, check only the envelope so a future schema with different
// fields still gets a typed version error. Successful reads stay single-pass.
#[derive(Deserialize)]
struct Version {
    format_version: u32,
}
#[derive(Deserialize)]
struct ArchivedVersion {
    log: Version,
}
#[derive(Deserialize)]
struct HeaderVersion {
    header: Version,
}

fn version_error(version: Option<Version>, fallback: LogError) -> LogError {
    version
        .and_then(|v| check_version(v.format_version).err())
        .unwrap_or(fallback)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredJsonl {
    pub log: EngineLog,
    /// Byte length of the valid prefix to retain from the original input.
    pub valid_bytes: usize,
    pub discarded_bytes: usize,
}

fn json_error(e: serde_json::Error) -> LogError {
    LogError::Json {
        detail: e.to_string(),
    }
}

pub fn encode_json(record: &EngineLog) -> Result<String, LogError> {
    record.validate()?;
    serde_json::to_string(record).map_err(json_error)
}

pub fn decode_json(bytes: impl AsRef<[u8]>) -> Result<EngineLog, LogError> {
    let bytes = bytes.as_ref();
    let record: EngineLog = serde_json::from_slice(bytes)
        .map_err(|e| version_error(serde_json::from_slice(bytes).ok(), json_error(e)))?;
    record.validate()?;
    Ok(record)
}

pub fn encode_archived_json(archived: &ArchivedLog) -> Result<String, LogError> {
    archived.validate()?;
    serde_json::to_string(archived).map_err(json_error)
}

pub fn decode_archived_json(bytes: impl AsRef<[u8]>) -> Result<ArchivedLog, LogError> {
    let bytes = bytes.as_ref();
    let archived: ArchivedLog = serde_json::from_slice(bytes).map_err(|e| {
        let version = serde_json::from_slice::<ArchivedVersion>(bytes)
            .ok()
            .map(|v| v.log);
        version_error(version, json_error(e))
    })?;
    archived.validate()?;
    Ok(archived)
}

/// Encodes a single record line with a trailing LF, ready for append-only durable storage.
pub fn encode_line(line: &LogLine) -> Result<String, LogError> {
    let mut encoded = serde_json::to_string(line).map_err(json_error)?;
    encoded.push('\n');
    Ok(encoded)
}

#[cfg(feature = "runner")]
pub(crate) fn encode_line_into(line: &LogLine, bytes: &mut Vec<u8>) -> Result<(), LogError> {
    bytes.clear();
    serde_json::to_writer(&mut *bytes, line).map_err(json_error)?;
    bytes.push(b'\n');
    Ok(())
}

fn line_error(bytes: &[u8], line: usize, error: serde_json::Error) -> LogError {
    let version = serde_json::from_slice::<HeaderVersion>(bytes)
        .ok()
        .map(|v| v.header);
    version_error(
        version,
        LogError::Jsonl {
            line,
            detail: error.to_string(),
        },
    )
}

pub fn decode_line(bytes: impl AsRef<[u8]>) -> Result<LogLine, LogError> {
    let bytes = bytes.as_ref();
    let line = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if line.contains(&b'\n') {
        return Err(LogError::Jsonl {
            line: 1,
            detail: "expected exactly one line".into(),
        });
    }
    serde_json::from_slice(line).map_err(|e| line_error(line, 1, e))
}

pub fn encode_jsonl(record: &EngineLog) -> Result<String, LogError> {
    record.validate()?;
    // Allow about 256 bytes per receipt or result without reserving
    // the entire output up front for exceptionally long games.
    let mut bytes = Vec::with_capacity(record.events.len().min(4096) * 256);
    let header = BorrowedLine::Header {
        format_version: LOG_FORMAT_VERSION,
        config: &record.config,
    };
    serde_json::to_writer(&mut bytes, &header).map_err(json_error)?;
    bytes.push(b'\n');
    for event in &record.events {
        serde_json::to_writer(&mut bytes, &BorrowedLine::Event(event)).map_err(json_error)?;
        bytes.push(b'\n');
    }
    Ok(String::from_utf8(bytes).expect("serde_json emits UTF-8"))
}

pub fn decode_jsonl(bytes: impl AsRef<[u8]>) -> Result<EngineLog, LogError> {
    read_lines(bytes.as_ref(), false).map(|r| r.log)
}

/// Strips only a truncated final line lacking LF after a complete header line when parsing hits EOF.
/// Complete lines with unknown tags or missing fields always return an error.
pub fn decode_jsonl_recovering_tail(bytes: impl AsRef<[u8]>) -> Result<RecoveredJsonl, LogError> {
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
    if !bytes.starts_with(b"{") {
        return false;
    }
    [b"\"message_received\"".as_slice(), b"\"message_processed\""]
        .into_iter()
        .any(|kind| {
            let mut rest = bytes;
            for token in [b"{".as_slice(), b"\"event\"", b":", b"{", kind, b":", b"{"] {
                rest = skip_space(rest);
                if rest.len() < token.len() {
                    return token.starts_with(rest);
                }
                let Some(tail) = rest.strip_prefix(token) else {
                    return false;
                };
                rest = tail;
            }
            true
        })
}

fn torn_json(bytes: &[u8]) -> bool {
    if !event_envelope_prefix(bytes) {
        return false;
    }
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
    match serde_json::from_slice::<LogLine>(prefix) {
        Err(e) if e.is_eof() => true,
        Err(e) if e.is_data() && prefix.len() == bytes.len() => unfinished_wire_integer(prefix),
        _ => false,
    }
}

/// EOF can cause serde to commit a partial integer early (for example reading `2` from seat `29`).
/// Truncation recovery is allowed only if appending digits and whitespace advances strict decoding to the new EOF.
fn unfinished_wire_integer(prefix: &[u8]) -> bool {
    let digits_len = prefix
        .iter()
        .rev()
        .take_while(|b| b.is_ascii_digit())
        .count();
    // 需要补位才能通过领域校验的牌、风及座位编码均在 u8 范围内。
    // 其余普通整数的合法十进制前缀由上面的 EOF 分支直接处理。
    if !(1..=2).contains(&digits_len) {
        return false;
    }
    let (head, digits) = prefix.split_at(prefix.len() - digits_len);
    if digits[0] == b'0' || !matches!(head.trim_ascii_end().last(), Some(b':' | b'[' | b',')) {
        return false;
    }

    let stem = digits
        .iter()
        .fold(0u16, |n, &b| 10 * n + u16::from(b - b'0'));
    let mut probe = prefix.to_vec();
    for scale in [10, 100] {
        let first = stem * scale;
        let last = (first + scale - 1).min(u16::from(u8::MAX));
        for value in first..=last {
            probe.truncate(head.len());
            probe.extend_from_slice(value.to_string().as_bytes());
            probe.push(b' ');
            if serde_json::from_slice::<LogLine>(&probe).is_err_and(|e| e.is_eof()) {
                return true;
            }
        }
    }
    false
}

fn read_lines(bytes: &[u8], recover: bool) -> Result<RecoveredJsonl, LogError> {
    let decoded = parse_lines(bytes, recover)?;
    decoded.log.validate()?;
    Ok(decoded)
}

#[cfg(feature = "runner")]
pub(crate) fn decode_and_replay(
    bytes: &[u8],
    recover: bool,
) -> Result<(RecoveredJsonl, super::ReplayOutcome), LogError> {
    let decoded = parse_lines(bytes, recover)?;
    // verify_replay audits the same batches as validate. On a mismatch
    // keep the original precedence of structural errors over replay errors.
    let replay = decoded.log.verify_replay().or_else(|error| {
        decoded.log.validate()?;
        Err(error)
    })?;
    Ok((decoded, replay))
}

fn parse_lines(bytes: &[u8], recover: bool) -> Result<RecoveredJsonl, LogError> {
    // Validate all field names and string values once. If a byte sequence is
    // damaged, let serde diagnose its line and the recovery code inspect it.
    if let Ok(text) = std::str::from_utf8(bytes) {
        let lines = text.split_inclusive('\n').map(|raw| {
            let line = raw.strip_suffix('\n').unwrap_or(raw);
            (raw.as_bytes(), serde_json::from_str(line))
        });
        collect_lines(bytes.len(), recover, lines)
    } else {
        let lines = bytes.split_inclusive(|&b| b == b'\n').map(|raw| {
            let line = raw.strip_suffix(b"\n").unwrap_or(raw);
            (raw, serde_json::from_slice(line))
        });
        collect_lines(bytes.len(), recover, lines)
    }
}

fn collect_lines<'a>(
    size: usize,
    recover: bool,
    lines: impl Iterator<Item = (&'a [u8], serde_json::Result<LogLine>)>,
) -> Result<RecoveredJsonl, LogError> {
    let mut record: Option<EngineLog> = None;
    let mut valid_bytes = 0;
    for (i, (raw, parsed)) in lines.enumerate() {
        let line = i + 1;
        let last = valid_bytes + raw.len() == size;
        let decoded = match parsed.map_err(|e| line_error(raw, line, e)) {
            Ok(value) => value,
            Err(LogError::Jsonl { .. })
                if recover
                    && record.is_some()
                    && last
                    && !raw.ends_with(b"\n")
                    && torn_json(raw) =>
            {
                break;
            }
            Err(LogError::Jsonl { detail, .. }) if !last => {
                return Err(LogError::CorruptMiddle { line, detail });
            }
            Err(error) => return Err(error),
        };
        match decoded {
            LogLine::Header { config } if record.is_none() => {
                let mut log = EngineLog::new(config);
                let remaining = size - raw.len();
                log.events.reserve((remaining / 192).min(4096));
                record = Some(log);
            }
            LogLine::Header { .. } => return Err(LogError::DuplicateHeader { line }),
            LogLine::Event(event) => {
                record
                    .as_mut()
                    .ok_or(LogError::MissingHeader)?
                    .events
                    .push(event);
            }
        }
        valid_bytes += raw.len();
    }
    let record = record.ok_or(LogError::MissingHeader)?;
    Ok(RecoveredJsonl {
        log: record,
        valid_bytes,
        discarded_bytes: size - valid_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::test_support::{complete, rules};

    #[test]
    fn log_envelopes_require_an_explicit_version() {
        let record = complete(false, true, true);
        let json = encode_json(&record).unwrap();
        let lines = encode_jsonl(&record).unwrap();
        let archive = ArchivedLog::new(record.clone(), Default::default());
        let archived = encode_archived_json(&archive).unwrap();
        let marker = "\"format_version\":1,";
        for encoded in [&json, &lines, &archived] {
            assert_eq!(encoded.matches(marker).count(), 1);
        }
        let header = lines.lines().next().unwrap();
        assert!(header.contains(marker));
        assert!(decode_json(json.replace(marker, "")).is_err());
        assert!(decode_archived_json(archived.replace(marker, "")).is_err());
        assert!(decode_line(header.replace(marker, "")).is_err());
        assert!(decode_jsonl_recovering_tail(lines.replace(marker, "")).is_err());
    }

    #[test]
    fn unsupported_versions_are_distinct_from_schema_and_tail_errors() {
        let future = r#"{"new_field":true,"format_version":2}"#;
        let error = LogError::UnsupportedFormatVersion { version: 2 };
        assert_eq!(decode_json(future).unwrap_err(), error);
        assert_eq!(
            decode_archived_json(format!(r#"{{"log":{future}}}"#)).unwrap_err(),
            error
        );
        let header = format!(r#"{{"header":{future}}}"#);
        assert_eq!(decode_line(&header).unwrap_err(), error);
        assert_eq!(decode_jsonl(&header).unwrap_err(), error);
        assert_eq!(
            decode_jsonl_recovering_tail(format!("{header}\n{{")).unwrap_err(),
            error
        );

        let json = encode_json(&EngineLog::new(rules())).unwrap();
        let marker = "\"format_version\":1";
        let zero = json.replace(marker, "\"format_version\":0");
        assert_eq!(
            decode_json(&zero).unwrap_err(),
            LogError::UnsupportedFormatVersion { version: 0 }
        );
        assert!(serde_json::from_str::<EngineLog>(&zero).is_err());
        for bad in ["null", "-1", "\"1\"", "1,\"format_version\":1"] {
            assert!(
                decode_json(json.replace(marker, &format!("\"format_version\":{bad}"))).is_err()
            );
        }
    }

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

    #[cfg(feature = "runner")]
    #[test]
    fn runner_replay_preserves_tail_recovery_and_error_precedence() {
        let mut record = complete(false, true, true);
        let valid = encode_jsonl(&record).unwrap();
        let torn = format!("{valid}{{\"event\":{{");
        for input in [&valid, &torn] {
            for recover in [false, true] {
                let expected = read_lines(input.as_bytes(), recover).and_then(|decoded| {
                    let replay = decoded.log.verify_replay()?;
                    Ok((decoded, replay))
                });
                assert_eq!(decode_and_replay(input.as_bytes(), recover), expected);
            }
        }

        // An accepted wall with no changes fails both checks. The normal
        // decoder reports the structural error before comparing the replay.
        let LogEntry::MessageProcessed { changes, .. } = &mut record.events[1] else {
            unreachable!()
        };
        changes.clear();
        let structural = record.validate().unwrap_err();
        assert!(matches!(
            record.verify_replay(),
            Err(LogError::ReplayMismatch { .. })
        ));
        let mut invalid = encode_jsonl(&EngineLog::new(record.config)).unwrap();
        for event in record.events {
            invalid.push_str(&encode_line(&LogLine::Event(event)).unwrap());
        }
        for recover in [false, true] {
            assert_eq!(
                decode_and_replay(invalid.as_bytes(), recover).unwrap_err(),
                structural
            );
        }
    }

    #[test]
    fn single_line_decoder_rejects_extra_lines_even_when_they_are_empty() {
        let header = encode_jsonl(&EngineLog::new(rules())).unwrap();
        assert!(decode_line(&header).is_ok());
        for input in [
            format!("{header}\n"),
            format!("\n{header}"),
            format!("{header}{header}"),
        ] {
            assert_eq!(
                decode_line(input),
                Err(LogError::Jsonl {
                    line: 1,
                    detail: "expected exactly one line".into(),
                })
            );
        }
    }

    #[test]
    fn record_and_header_reject_unknown_and_duplicate_fields() {
        let record = EngineLog::new(rules());
        let mut value = serde_json::to_value(&record).unwrap();
        value["unexpected"] = serde_json::json!(1);
        assert!(matches!(
            decode_json(value.to_string()),
            Err(LogError::Json { .. })
        ));
        let encoded = encode_json(&record).unwrap().replacen(
            "\"events\":[]",
            "\"events\":[],\"events\":[]",
            1,
        );
        assert!(decode_json(encoded).is_err());
        let header = encode_jsonl(&record).unwrap();
        let malformed_header = header.replacen("\"header\":{", "\"header\":{\"unexpected\":1,", 1);
        assert!(matches!(
            decode_jsonl_recovering_tail(malformed_header),
            Err(LogError::Jsonl { line: 1, .. })
        ));
        assert_eq!(
            decode_jsonl(format!("{header}{header}")).unwrap_err(),
            LogError::DuplicateHeader { line: 2 }
        );
        assert_eq!(decode_jsonl("").unwrap_err(), LogError::MissingHeader);
    }

    #[test]
    fn every_unterminated_cut_of_an_encoded_event_is_recoverable() {
        use crate::core::{Response, Seat};
        use crate::engine::{Choice, GameMessage, WindowId};
        use crate::trace::MessageId;

        let record = EngineLog::new(rules());
        let header = encode_jsonl(&record).unwrap();
        let line = encode_line(&LogLine::Event(LogEntry::MessageReceived {
            message_id: MessageId::new(1),
            message: GameMessage::Choose {
                window_id: WindowId::new(12),
                seat: Seat::WEST,
                choice: Choice::Response(Response::Pass),
            },
        }))
        .unwrap();
        let object = line.trim_end_matches('\n').as_bytes();
        for cut in 1..object.len() {
            let input = [header.as_bytes(), &object[..cut]].concat();
            let got =
                decode_jsonl_recovering_tail(input).unwrap_or_else(|e| panic!("cut {cut}: {e}"));
            assert_eq!((got.valid_bytes, got.discarded_bytes), (header.len(), cut));
            assert_eq!(got.log, record);
        }
        let got = decode_jsonl_recovering_tail([header.as_bytes(), object].concat()).unwrap();
        assert_eq!(got.discarded_bytes, 0);
        assert_eq!(got.log.events.len(), 1);
    }

    #[test]
    fn only_an_unterminated_seat_number_with_a_valid_completion_is_recoverable() {
        let head = br#"{"event":{"message_received":{"message_id":1,"message":{"choose":{"window_id":12,"seat":"#;
        for (suffix, recoverable) in [
            (b"2".as_slice(), true),  // 27、28、29
            (b"3".as_slice(), true),  // 30
            (b"0".as_slice(), false), // JSON 整数不能续写前导零
            (b"9".as_slice(), false), // 没有以 9 开头的座位
            (b"31".as_slice(), false),
            (b"2 ".as_slice(), false), // 空格或逗号已结束整数
            (b"2,".as_slice(), false),
            (br#"2,"choice":2"#.as_slice(), false), // 补最后的数字无法修复前面的座位
        ] {
            assert_eq!(
                torn_json(&[head.as_slice(), suffix].concat()),
                recoverable,
                "{suffix:?}"
            );
        }
    }

    #[test]
    fn cuts_inside_three_digit_wall_tiles_and_cursor_preserve_the_header() {
        use crate::engine::{GameMessage, WindowId};
        use crate::trace::MessageId;

        let record = EngineLog::new(rules());
        let header = encode_jsonl(&record).unwrap();
        let event = LogEntry::MessageReceived {
            message_id: MessageId::new(1),
            message: GameMessage::Wall {
                window_id: WindowId::new(1),
                wall: crate::trace::test_support::wall(),
            },
        };
        let line = encode_line(&LogLine::Event(event)).unwrap();
        for marker in [",135", "\"back\":135"] {
            let number_start = line
                .find(marker)
                .expect("fixture contains the three-digit value")
                + marker.len()
                - 3;
            for digits in [1, 2] {
                let cut = number_start + digits;
                let input = [header.as_bytes(), &line.as_bytes()[..cut]].concat();
                let recovered = decode_jsonl_recovering_tail(input).unwrap();
                assert_eq!(
                    (recovered.valid_bytes, recovered.discarded_bytes),
                    (header.len(), cut)
                );
                assert_eq!(recovered.log, record);
            }
        }
    }

    #[test]
    fn impossible_prefixes_and_duplicate_headers_are_never_repaired() {
        let header = encode_jsonl(&EngineLog::new(rules())).unwrap();
        for suffix in [
            b" ".as_slice(),
            b"\r",
            b"[1,2",
            b"\"abc",
            b"\xc3",
            b"{\"wrong",
            b"{\"event\":\xc3",
            b"{\"header\":",
            b"{\"event\":{\"wrong",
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
            assert_eq!(
                decode_jsonl_recovering_tail(input),
                Err(LogError::DuplicateHeader { line: 2 })
            );
        }
    }

    #[test]
    fn recovery_discards_only_an_unterminated_torn_final_line() {
        let mut record = complete(false, false, false);
        let last = record.events.pop().unwrap();
        let prefix = encode_jsonl(&record).unwrap();
        let line = encode_line(&LogLine::Event(last)).unwrap();
        let mut torn = prefix.as_bytes().to_vec();
        torn.extend_from_slice(&line.as_bytes()[..line.len() / 2]);

        assert!(decode_jsonl(&torn).is_err());
        let recovered = decode_jsonl_recovering_tail(&torn).unwrap();
        assert_eq!(recovered.valid_bytes, prefix.len());
        assert_eq!(recovered.discarded_bytes, torn.len() - prefix.len());
        assert_eq!(recovered.log, record);
        assert!(recovered
            .log
            .verify_replay()
            .unwrap()
            .trailing_received
            .is_some());

        torn.push(b'\n');
        assert!(decode_jsonl_recovering_tail(&torn).is_err());
        torn.extend_from_slice(line.as_bytes());
        assert!(matches!(
            decode_jsonl_recovering_tail(&torn),
            Err(LogError::CorruptMiddle { .. })
        ));
        assert!(
            decode_jsonl_recovering_tail(format!("{prefix}{{\"event\":{{\"unknown\":0}}}}"))
                .is_err()
        );
        assert!(decode_jsonl_recovering_tail(b"{\"header\":").is_err());

        let mut utf8 = prefix.as_bytes().to_vec();
        utf8.extend_from_slice(b"{\"event\":{\"message_received\":{\"");
        utf8.push(0xe7);
        assert_eq!(
            decode_jsonl_recovering_tail(utf8).unwrap().valid_bytes,
            prefix.len()
        );
    }

    #[test]
    fn archived_record_envelope_preserves_metadata_without_altering_fingerprint() {
        use crate::core::SeatMap;
        use crate::trace::LogMetadata;

        let record = complete(false, true, false);
        let fp = record.fingerprint().unwrap();
        let meta = LogMetadata {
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
        let archived = ArchivedLog::new(record, meta);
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

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::engine::{GameChange, GameMessage, NextStep, SubmitStatus};

use super::{EngineLog, LogError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LogFingerprint([u8; 32]);

impl LogFingerprint {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for LogFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

fn length(hash: &mut Sha256, n: usize) {
    hash.update((n as u64).to_be_bytes());
}

fn bytes(hash: &mut Sha256, data: &[u8]) {
    length(hash, data.len());
    hash.update(data);
}

// 规范编码：值类型各有单字节标签，长度均为大端 u64；对象键按 UTF-8
// 字节序排序。规则和牌谱内的数值均为整数，不依赖 JSON 排版或 Map 的迭代顺序。
fn canonical(hash: &mut Sha256, value: &Value) {
    match value {
        Value::Null => hash.update([0]),
        Value::Bool(false) => hash.update([1]),
        Value::Bool(true) => hash.update([2]),
        Value::Number(n) => {
            hash.update([3]);
            bytes(hash, n.to_string().as_bytes());
        }
        Value::String(s) => {
            hash.update([4]);
            bytes(hash, s.as_bytes());
        }
        Value::Array(values) => {
            hash.update([5]);
            length(hash, values.len());
            for v in values {
                canonical(hash, v);
            }
        }
        Value::Object(map) => {
            hash.update([6]);
            length(hash, map.len());
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            for (key, v) in entries {
                bytes(hash, key.as_bytes());
                canonical(hash, v);
            }
        }
    }
}

fn field(hash: &mut Sha256, value: &impl Serialize) -> Result<(), LogError> {
    let value = serde_json::to_value(value).map_err(|e| LogError::Json {
        detail: e.to_string(),
    })?;
    canonical(hash, &value);
    Ok(())
}

impl EngineLog {
    /// Computes the SHA-256 semantic fingerprint of a validated complete archive.
    /// Transport IDs are ignored while choices and their committed order distinguish matches.
    pub fn fingerprint(&self) -> Result<LogFingerprint, LogError> {
        self.validate_complete()?;
        let mut hash = Sha256::new();
        hash.update(b"riichi-mahjong/engine-log/semantic\0");
        field(&mut hash, &self.config)?;
        self.walk(|batch| {
            if matches!(batch.status, SubmitStatus::Rejected(_)) {
                return Ok(());
            }
            hash.update([0x10]);
            match batch.message {
                GameMessage::Wall { wall, .. } => field(&mut hash, &("wall", wall))?,
                GameMessage::Choose { seat, choice, .. } => {
                    field(&mut hash, &("choose", seat, choice))?
                }
            }
            field(&mut hash, batch.status)?;
            length(&mut hash, batch.changes.len());
            for change in batch.changes {
                match change {
                    GameChange::ResponseLocked { seat, response, .. } => {
                        field(&mut hash, &("response_locked", seat, response))?;
                    }
                    _ => field(&mut hash, change)?,
                }
            }
            match batch.next {
                NextStep::Finished => field(&mut hash, &"finished")?,
                NextStep::AwaitWall { .. } => field(&mut hash, &"await_wall")?,
                NextStep::Choose { pending, .. } => field(&mut hash, &("choose", pending))?,
            }
            Ok(())
        })?;
        Ok(LogFingerprint(hash.finalize().into()))
    }
}

#[cfg(test)]
mod tests {
    use crate::engine_log::decode_json;
    use crate::engine_log::test_support::*;

    #[test]
    fn digest_ignores_transport_noise_but_keeps_choices_and_lock_order() {
        let first = complete(false, true, false);
        let fingerprint = first.fingerprint().unwrap();
        assert_eq!(
            fingerprint,
            complete(false, true, true).fingerprint().unwrap()
        );
        assert_ne!(
            fingerprint,
            complete(false, false, false).fingerprint().unwrap()
        );
        assert_ne!(
            fingerprint,
            complete(true, true, false).fingerprint().unwrap()
        );
        let pretty = serde_json::to_string_pretty(&first).unwrap();
        assert_eq!(
            fingerprint,
            decode_json(pretty).unwrap().fingerprint().unwrap()
        );
        let hex = fingerprint.to_string();
        assert_eq!(hex.len(), 64);
        assert!(hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    }
}

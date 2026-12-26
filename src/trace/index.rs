use serde::{Deserialize, Serialize};

use crate::core::TileType;
use crate::engine::GameChange;

use super::{EngineLog, LogEntry, LogError, MessageId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeLocation {
    pub message_id: MessageId,
    pub change_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoundIndexEntry {
    pub round_index: usize,
    #[serde(deserialize_with = "crate::engine::read_round_wind")]
    pub round_wind: TileType,
    #[serde(deserialize_with = "crate::engine::read_kyoku")]
    pub kyoku: u8,
    pub honba: u16,
    pub wall_message_id: MessageId,
    pub started: ChangeLocation,
    #[serde(deserialize_with = "Option::<ChangeLocation>::deserialize")]
    pub ended: Option<ChangeLocation>,
}

/// Borrows the indexed record so batch indices cannot accidentally slice a different record.
#[derive(Debug)]
pub struct RoundIndex<'a> {
    record: &'a EngineLog,
    entries: Vec<RoundIndexEntry>,
}

impl<'a> RoundIndex<'a> {
    pub fn build(record: &'a EngineLog) -> Result<Self, LogError> {
        record.validate()?;
        let mut entries: Vec<RoundIndexEntry> = Vec::new();
        record.walk(|batch| {
            for (change_index, change) in batch.changes.iter().enumerate() {
                let location = ChangeLocation {
                    message_id: batch.id,
                    change_index,
                };
                match change {
                    GameChange::RoundStarted {
                        round_wind,
                        kyoku,
                        honba,
                        ..
                    } => {
                        entries.push(RoundIndexEntry {
                            round_index: entries.len(),
                            round_wind: *round_wind,
                            kyoku: *kyoku,
                            honba: *honba,
                            wall_message_id: batch.id,
                            started: location,
                            ended: None,
                        });
                    }
                    GameChange::RoundEnded { .. } => {
                        entries.last_mut().expect("validated open round").ended = Some(location);
                    }
                    _ => {}
                }
            }
            Ok(())
        })?;
        Ok(Self { record, entries })
    }

    pub fn entries(&self) -> &[RoundIndexEntry] {
        &self.entries
    }

    pub fn get(&self, round_index: usize) -> Option<&RoundIndexEntry> {
        self.entries.get(round_index)
    }

    /// Slice from `RoundStarted` through `RoundEnded` inclusive (or up to the latest committed change in progress).
    pub fn changes(&self, round_index: usize) -> Option<Vec<&'a GameChange>> {
        let entry = self.get(round_index)?;
        let first = usize::try_from(entry.started.message_id.raw() - 1).ok()?;
        let end = entry.ended.map_or(self.record.events.len() / 2, |p| {
            p.message_id.raw() as usize
        });
        let mut result = Vec::new();
        for batch in first..end {
            let LogEntry::MessageProcessed { changes, .. } = &self.record.events[batch * 2 + 1]
            else {
                unreachable!("validated message pair")
            };
            let lo = if batch == first {
                entry.started.change_index
            } else {
                0
            };
            let hi = match entry.ended {
                Some(loc) if batch + 1 == end => loc.change_index + 1,
                _ => changes.len(),
            };
            result.extend(&changes[lo..hi]);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::GameMessage;
    use crate::trace::test_support::*;

    #[test]
    fn adjacent_boundaries_in_one_batch_and_an_open_round() {
        let mut config = rules();
        config.starting_points = 40_000;
        let (mut record, mut engine) = opened(config);
        resolve_first(&mut record, &mut engine, false, true, false);
        let window_id = id(&engine);
        send_accepted(
            &mut record,
            &mut engine,
            GameMessage::Wall {
                window_id,
                wall: wall(),
            },
        );
        let index = RoundIndex::build(&record).unwrap();
        assert_eq!(index.entries().len(), 2);
        assert_eq!(index.get(0).unwrap().wall_message_id, MessageId::new(1));
        assert_eq!(index.get(1).unwrap().round_index, 1);
        assert_eq!(index.get(1).unwrap().ended, None);
        let first = index.changes(0).unwrap();
        assert!(matches!(
            first.first(),
            Some(GameChange::RoundStarted { .. })
        ));
        assert!(matches!(first.last(), Some(GameChange::RoundEnded { .. })));
        assert!(!first
            .iter()
            .any(|c| matches!(c, GameChange::RoundReady { .. })));
        assert!(matches!(
            index.changes(1).unwrap().last(),
            Some(GameChange::TileDrawn { .. })
        ));
        assert!(index.changes(2).is_none());
    }
}

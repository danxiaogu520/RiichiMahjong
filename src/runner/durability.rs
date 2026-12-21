use super::{CommittedLog, LogWriter, StoreError, StorePosition};

pub(super) fn conflict(detail: &str) -> StoreError {
    StoreError::Conflict(detail.into())
}

pub(super) async fn read<W: LogWriter>(
    writer: &W,
    attempts: usize,
) -> Result<CommittedLog, StoreError> {
    for attempt in 1..=attempts {
        match writer.read_committed().await {
            Ok(record) if record.position.byte_len() == record.bytes.len() => return Ok(record),
            Ok(_) => return Err(conflict("read position differs from byte length")),
            Err(StoreError::Unavailable(_)) if attempt < attempts => tokio::task::yield_now().await,
            Err(error) => return Err(error),
        }
    }
    unreachable!("validated retry count")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tail {
    Missing,
    Present,
}

pub(super) fn inspect_append(
    actual: &CommittedLog,
    expected: StorePosition,
    bytes: &[u8],
) -> Result<Tail, StoreError> {
    if actual.position == expected {
        return Ok(Tail::Missing);
    }
    if actual.position == expected.after_append(bytes.len())?
        && actual.bytes.get(expected.byte_len()..) == Some(bytes)
    {
        return Ok(Tail::Present);
    }
    Err(conflict(
        "unexpected revision, length, or bytes at append position",
    ))
}

pub(super) struct Journal<W> {
    pub writer: W,
    pub position: StorePosition,
    pub attempts: usize,
}

impl<W: LogWriter> Journal<W> {
    pub async fn append(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
        let expected = self.position;
        let next = expected.after_append(bytes.len())?;
        for attempt in 1..=self.attempts {
            match self.writer.append_at(expected, bytes).await {
                Ok(actual) if actual == next => {
                    self.position = next;
                    return Ok(());
                }
                Ok(_) => return Err(conflict("append returned an invalid position")),
                Err(error @ (StoreError::Unavailable(_) | StoreError::PositionMismatch { .. })) => {
                    let actual = read(&self.writer, self.attempts).await?;
                    if inspect_append(&actual, expected, bytes)? == Tail::Present {
                        self.position = next;
                        return Ok(());
                    }
                    if matches!(error, StoreError::PositionMismatch { .. }) {
                        return Err(conflict(
                            "compare-and-append reported a mismatch at the unchanged position",
                        ));
                    }
                    if attempt == self.attempts {
                        return Err(error);
                    }
                    tokio::task::yield_now().await;
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("validated retry count")
    }

    /// Runs only after acquiring a new writer generation and verifying a recoverable prefix;
    /// succeeds idempotently even if a prior truncation receipt was lost.
    pub async fn repair_tail(
        &mut self,
        original: &CommittedLog,
        valid_bytes: usize,
    ) -> Result<(), StoreError> {
        let expected = original.position;
        let prefix = original
            .bytes
            .get(..valid_bytes)
            .ok_or_else(|| conflict("invalid recovery boundary"))?;
        if valid_bytes < expected.byte_len() {
            let next = expected.at_new_length(valid_bytes)?;
            for attempt in 1..=self.attempts {
                match self.writer.truncate_at(expected, valid_bytes).await {
                    Ok(actual) if actual == next => {
                        self.position = next;
                        break;
                    }
                    Ok(_) => return Err(conflict("truncate returned an invalid position")),
                    Err(
                        error @ (StoreError::Unavailable(_) | StoreError::PositionMismatch { .. }),
                    ) => {
                        let actual = read(&self.writer, self.attempts).await?;
                        if actual.position == next && actual.bytes == prefix {
                            self.position = next;
                            break;
                        }
                        if &actual != original {
                            return Err(conflict("record changed during tail repair"));
                        }
                        if matches!(error, StoreError::PositionMismatch { .. }) {
                            return Err(conflict("compare-and-truncate reported a mismatch at the unchanged position"));
                        }
                        if attempt == self.attempts {
                            return Err(error);
                        }
                        tokio::task::yield_now().await;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        // 完整 JSON 对象可以在缺少最后一个 LF 时恢复。先补充分隔符再接下一行。
        if !prefix.ends_with(b"\n") {
            self.append(b"\n").await?;
        }
        Ok(())
    }
}

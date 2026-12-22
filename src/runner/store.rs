use std::error::Error;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

/// Durable tail position. Every append or truncation bumps `revision` so reusing a byte offset cannot alias old state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StorePosition {
    byte_len: usize,
    revision: u64,
}

impl StorePosition {
    pub const fn new(byte_len: usize, revision: u64) -> Self {
        Self { byte_len, revision }
    }
    pub const fn byte_len(self) -> usize {
        self.byte_len
    }
    pub const fn revision(self) -> u64 {
        self.revision
    }

    pub fn at_new_length(self, byte_len: usize) -> Result<Self, StoreError> {
        let revision = self.revision.checked_add(1).ok_or(StoreError::Capacity)?;
        Ok(Self::new(byte_len, revision))
    }

    pub fn after_append(self, count: usize) -> Result<Self, StoreError> {
        self.at_new_length(
            self.byte_len
                .checked_add(count)
                .ok_or(StoreError::Capacity)?,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedLog {
    pub position: StorePosition,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StoreError {
    AlreadyExists,
    NotFound,
    Fenced,
    PositionMismatch {
        expected: StorePosition,
        actual: StorePosition,
    },
    Conflict(String),
    /// Transient failure whose write outcome is unknown (such as timeout or broken connection).
    Unavailable(String),
    Capacity,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyExists => f.write_str("record already exists"),
            Self::NotFound => f.write_str("record does not exist"),
            Self::Fenced => f.write_str("writer has been superseded"),
            Self::PositionMismatch { expected, actual } => {
                write!(f, "expected store position {expected:?}, found {actual:?}")
            }
            Self::Conflict(detail) => write!(f, "conflicting committed record: {detail}"),
            Self::Unavailable(detail) => write!(f, "storage unavailable: {detail}"),
            Self::Capacity => f.write_str("store position or generation exhausted"),
        }
    }
}

impl Error for StoreError {}

/// Storage handle for a single match record selected by the caller.
/// Creation atomically persists the complete header line; `takeover` fences any prior writer
/// before returning the new writer. Backends are responsible for I/O timeouts.
pub trait LogStore: Send + Sync {
    type Writer: LogWriter;

    fn create_exclusive(
        &self,
        header: &[u8],
    ) -> impl Future<Output = Result<(Self::Writer, StorePosition), StoreError>> + Send;

    fn takeover(&self) -> impl Future<Output = Result<Self::Writer, StoreError>> + Send;
}

impl<S: LogStore + ?Sized> LogStore for &S {
    type Writer = S::Writer;

    async fn create_exclusive(
        &self,
        header: &[u8],
    ) -> Result<(Self::Writer, StorePosition), StoreError> {
        S::create_exclusive(*self, header).await
    }

    async fn takeover(&self) -> Result<Self::Writer, StoreError> {
        S::takeover(*self).await
    }
}

/// Fenced append/truncate writer for a single match record.
///
/// Every operation verifies the writer generation. Reads return consistent bytes and position.
/// Successful `append_at` returns `expected.after_append(bytes.len())?` and `truncate_at` returns
/// `expected.at_new_length(keep_bytes)?`, incrementing `revision` by 1 atomically with the data change.
/// Reconciling a timed-out write that actually committed must not bump `revision` a second time.
pub trait LogWriter: Send + Sync + 'static {
    fn read_committed(&self) -> impl Future<Output = Result<CommittedLog, StoreError>> + Send;

    fn append_at(
        &self,
        expected: StorePosition,
        bytes: &[u8],
    ) -> impl Future<Output = Result<StorePosition, StoreError>> + Send;

    fn truncate_at(
        &self,
        expected: StorePosition,
        keep_bytes: usize,
    ) -> impl Future<Output = Result<StorePosition, StoreError>> + Send;
}

#[derive(Debug, Default)]
struct MemoryState {
    generation: u64,
    record: Option<CommittedLog>,
}

/// In-memory [`LogStore`] backend. Clones share the same match state for testing or in-process takeover.
#[derive(Debug, Default, Clone)]
pub struct MemoryLogStore {
    inner: Arc<Mutex<MemoryState>>,
}

impl MemoryLogStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let position = StorePosition::new(bytes.len(), 1);
        Self {
            inner: Arc::new(Mutex::new(MemoryState {
                generation: 0,
                record: Some(CommittedLog { position, bytes }),
            })),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, MemoryState>, StoreError> {
        self.inner
            .lock()
            .map_err(|_| StoreError::Conflict("memory store mutex poisoned".into()))
    }

    /// Inspects committed bytes without taking over writer ownership.
    pub fn snapshot(&self) -> Result<CommittedLog, StoreError> {
        self.lock()?.record.clone().ok_or(StoreError::NotFound)
    }
}

#[derive(Debug)]
pub struct MemoryLogWriter {
    store: MemoryLogStore,
    generation: u64,
}

impl MemoryLogWriter {
    fn access<T>(
        &self,
        run: impl FnOnce(&mut CommittedLog) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut state = self.store.lock()?;
        if state.generation != self.generation {
            return Err(StoreError::Fenced);
        }
        run(state.record.as_mut().ok_or(StoreError::NotFound)?)
    }

    fn compare(record: &CommittedLog, expected: StorePosition) -> Result<(), StoreError> {
        if record.position == expected {
            Ok(())
        } else {
            Err(StoreError::PositionMismatch {
                expected,
                actual: record.position,
            })
        }
    }
}

impl LogStore for MemoryLogStore {
    type Writer = MemoryLogWriter;

    async fn create_exclusive(
        &self,
        header: &[u8],
    ) -> Result<(Self::Writer, StorePosition), StoreError> {
        let mut state = self.lock()?;
        if state.record.is_some() {
            return Err(StoreError::AlreadyExists);
        }
        let position = StorePosition::new(header.len(), 1);
        state.generation = 1;
        state.record = Some(CommittedLog {
            position,
            bytes: header.to_vec(),
        });
        Ok((
            MemoryLogWriter {
                store: self.clone(),
                generation: 1,
            },
            position,
        ))
    }

    async fn takeover(&self) -> Result<Self::Writer, StoreError> {
        let mut state = self.lock()?;
        if state.record.is_none() {
            return Err(StoreError::NotFound);
        }
        state.generation = state
            .generation
            .checked_add(1)
            .ok_or(StoreError::Capacity)?;
        Ok(MemoryLogWriter {
            store: self.clone(),
            generation: state.generation,
        })
    }
}

impl LogWriter for MemoryLogWriter {
    async fn read_committed(&self) -> Result<CommittedLog, StoreError> {
        self.access(|record| Ok(record.clone()))
    }

    async fn append_at(
        &self,
        expected: StorePosition,
        bytes: &[u8],
    ) -> Result<StorePosition, StoreError> {
        self.access(|record| {
            Self::compare(record, expected)?;
            let next = expected.after_append(bytes.len())?;
            record.bytes.extend_from_slice(bytes);
            record.position = next;
            Ok(next)
        })
    }

    async fn truncate_at(
        &self,
        expected: StorePosition,
        keep: usize,
    ) -> Result<StorePosition, StoreError> {
        self.access(|record| {
            Self::compare(record, expected)?;
            if keep > record.bytes.len() {
                return Err(StoreError::Conflict(
                    "truncate would extend the record".into(),
                ));
            }
            let next = expected.at_new_length(keep)?;
            record.bytes.truncate(keep);
            record.position = next;
            Ok(next)
        })
    }
}

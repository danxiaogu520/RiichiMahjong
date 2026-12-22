//! Asynchronous Tokio game runner with durable engine log persistence and per-seat update streams.
//!
//! Each accepted submission is durably persisted upon receipt, executed synchronously through
//! [`crate::engine::Engine`], and committed upon completion. Higher layers handle network
//! deduplication, seat authorization, turn timers, wall shuffling, and concrete storage backends.
//! `MessageId` identifies a received submission; `WindowId` identifies the prompt it answers.

mod actor;
mod durability;
mod store;
mod types;

pub use store::{
    CommittedLog, LogStore, LogWriter, MemoryLogStore, MemoryLogWriter, StoreError, StorePosition,
};
pub use types::{
    RunnerConfig, RunnerError, SeatOptions, SeatPrompt, SeatStreamError, SeatUpdate,
    SeatUpdateStream, SeatWatch, ServerRequestView, SubmitReceipt,
};

use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::core::Seat;
use crate::engine::GameMessage;
use crate::rules::GameConfig;

use actor::{Actor, Command};

/// Lifecycle handle for a single match task. Dropping the last [`RunnerHandle`] drains queued commands and exits.
#[derive(Debug)]
pub struct Runner {
    handle: RunnerHandle,
    task: JoinHandle<Result<(), RunnerError>>,
}

impl Runner {
    pub async fn start<S: LogStore>(
        game_config: GameConfig,
        store: S,
    ) -> Result<Self, RunnerError> {
        Self::start_with_config(game_config, store, RunnerConfig::default()).await
    }

    pub async fn start_with_config<S: LogStore>(
        game_config: GameConfig,
        store: S,
        config: RunnerConfig,
    ) -> Result<Self, RunnerError> {
        config.validate()?;
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| RunnerError::NoRuntime)?;
        let actor = Actor::start(game_config, &store, config).await?;
        Ok(Self::spawn(runtime, actor, config))
    }

    pub async fn recover<S: LogStore>(store: S) -> Result<Self, RunnerError> {
        Self::recover_with_config(store, RunnerConfig::default()).await
    }

    pub async fn recover_with_config<S: LogStore>(
        store: S,
        config: RunnerConfig,
    ) -> Result<Self, RunnerError> {
        config.validate()?;
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| RunnerError::NoRuntime)?;
        let actor = Actor::recover(&store, config).await?;
        Ok(Self::spawn(runtime, actor, config))
    }

    fn spawn<W: LogWriter>(
        runtime: tokio::runtime::Handle,
        actor: Actor<W>,
        config: RunnerConfig,
    ) -> Self {
        let (tx, rx) = mpsc::channel(config.command_capacity);
        let (finished, completion) = watch::channel(None);
        let task = runtime.spawn(async move {
            let result = actor.run(rx).await;
            finished.send_replace(Some(result.clone()));
            result
        });
        Self {
            handle: RunnerHandle { tx, completion },
            task,
        }
    }

    pub fn handle(&self) -> RunnerHandle {
        self.handle.clone()
    }

    /// Requests graceful shutdown: submissions queued beforehand finish normally; later submissions receive `Closed`.
    pub async fn shutdown(self) -> Result<(), RunnerError> {
        let requested = self.handle.shutdown().await;
        self.join().await?;
        match requested {
            Ok(()) | Err(RunnerError::Closed) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Waits for the runner task to exit. While other handles remain alive, any handle may call [`RunnerHandle::shutdown`].
    pub async fn join(self) -> Result<(), RunnerError> {
        let Self { handle, task } = self;
        drop(handle);
        task.await.map_err(|e| RunnerError::Task(e.to_string()))?
    }
}

#[derive(Debug, Clone)]
pub struct RunnerHandle {
    tx: mpsc::Sender<Command>,
    completion: watch::Receiver<Option<Result<(), RunnerError>>>,
}

impl RunnerHandle {
    async fn request<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<Result<T, RunnerError>>) -> Command,
    ) -> Result<T, RunnerError> {
        let (reply, receive) = oneshot::channel();
        self.tx
            .send(build(reply))
            .await
            .map_err(|_| RunnerError::Closed)?;
        receive.await.map_err(|_| RunnerError::ReplyLost)?
    }

    /// Submits a message to the match. Once enqueued, processing completes even if the caller cancels the future.
    pub async fn submit(&self, message: GameMessage) -> Result<SubmitReceipt, RunnerError> {
        self.request(|reply| Command::Submit { message, reply })
            .await
    }

    pub async fn current_request(&self) -> Result<ServerRequestView, RunnerError> {
        self.request(Command::Current).await
    }

    pub async fn watch(&self, seat: Seat) -> Result<SeatWatch, RunnerError> {
        self.request(|reply| Command::Watch { seat, reply }).await
    }

    /// Initiates shutdown and waits for the shared completion point, even if the queue is already closed.
    /// On completion, the writer and subscriber senders are dropped and remaining queued requests receive `Closed`.
    pub async fn shutdown(&self) -> Result<(), RunnerError> {
        let mut completion = self.completion.clone();
        let _ = self.tx.send(Command::Shutdown).await;
        let finished = completion
            .wait_for(Option::is_some)
            .await
            .map_err(|_| RunnerError::ReplyLost)?;
        finished.as_ref().expect("completion predicate").clone()
    }
}

#[cfg(test)]
mod tests;

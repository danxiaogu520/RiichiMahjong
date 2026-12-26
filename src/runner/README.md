# `riichi_mahjong::runner` Design

> **Cargo feature:** Requires the `runner` feature (enables `record` and `tokio` with `rt` + `sync`).

`runner` drives a single match. One running instance exclusively owns an `Engine` and submits `GameMessage`s serially in actual receipt order. Both the input and its processing outcome are durably persisted before the submission is confirmed and per-seat visible updates are published.

## 1. Responsibility Boundaries

| Component | Responsibility |
|---|---|
| Upper-layer server | Rooms, connections, authentication and seat authorization, turn timers and timeout policies, bots, wall shuffling, settlement display pauses, and concrete file or database backends. Timeouts and bot decisions are translated into explicit `GameMessage`s. |
| `runner` | Per-match message queue, two-phase durability, submission receipts, startup and recovery, trusted control plane, and single-seat queries and subscriptions. |
| `engine` | Legal options, first-legal-response locking, early window closing, multi-seat arbitration, phase transitions, and settlement. |
| `trace` | Engine log types for messages and changes, codecs, validation, replay verification, round indexing, and single-seat projection. |

Internally, the single-match queue is driven by bounded Tokio channels. Externally, `runner` exposes ordinary `async` methods; match data, storage traits (`LogStore` / `LogWriter`), and public handles do not expose Tokio channel types.

## 2. Public API

Call `RunnerConfig::validate()` before starting Tokio to check both queue
capacities and the storage attempt count. Each capacity must be between
1 and `tokio::sync::Semaphore::MAX_PERMITS` inclusive. Storage requires
at least one attempt. Both `Runner::start_with_config` and
`Runner::recover_with_config` repeat this check before accessing the store.

```rust
impl RunnerHandle {
    pub async fn submit(&self, message: GameMessage)
        -> Result<SubmitReceipt, RunnerError>;

    pub async fn current_request(&self)
        -> Result<ServerRequestView, RunnerError>;

    pub async fn watch(&self, seat: Seat)
        -> Result<SeatWatch, RunnerError>;
}

pub struct SubmitReceipt {
    pub message_id: MessageId,
    pub status: SubmitStatus,
    pub next: NextStep,
}

pub struct SeatWatch {
    pub observation: SeatObservation,
    pub prompt: Option<SeatPrompt>,
    pub cursor: SeatCursor,
    pub round_history: Vec<SeatHistoryUpdate>,
    pub updates: SeatUpdateStream,
}

pub struct SeatPrompt {
    pub window_id: WindowId,
    pub options: SeatOptions,
}
```

`RunnerHandle` is `Clone`. Multiple callers may submit concurrently while the match has a single serial processor. Once a message enters the in-memory queue, the caller still waits for the durable commit receipt.

- `submit` returns a `SubmitReceipt` for the message. `Rejected(RejectReason)`, `Locked`, and `Accepted` are all normal, persistable processing outcomes. `RunnerError` reports runner shutdown, storage failure, an invalid seat (for example, watching `Seat::NORTH` in 3-player mode returns `RunnerError::InvalidSeat`), recovery validation failure, or an unconfirmed submission outcome.
- `current_request` returns the trusted server-side `ServerRequestView`, containing the committed `NextStep` and pending legal options keyed by active mode in `SeatMap<Option<SeatOptions>>` — used to prepare walls, manage timers, and schedule bots.
- `watch` serves a server-authorized active seat (seats outside the active mode return `RunnerError::InvalidSeat`). `SeatOptions` owns its data so it can be sent across async boundaries, and provides `deduplicated()` to collapse semantically equivalent physical copies. Player-facing paths expose only that seat's snapshot, active-round visible history, prompt, cursor, and visible update stream.

## 3. Submission and Persistence Order

Each message submitted to a match goes through five steps in order:

1. **Allocate ID.** Assign the next contiguous `MessageId` based on the committed tail of the engine log.
2. **Persist receipt.** Durably append `MessageReceived { message_id, message }`; hand the message to the engine only after persistence succeeds.
3. **Execute.** Call normal `engine.submit(message)` to obtain `StepResult { status, changes, next }`. Each input is consumed once, and a single submission may advance through multiple internal phases automatically.
4. **Persist outcome.** Durably append the complete `MessageProcessed { message_id, status, changes, next }` with the same `message_id`. The entire batch of changes forms one commit boundary.
5. **Confirm and publish.** After durable persistence succeeds, return `SubmitReceipt`, expose the committed state to the control plane and seat subscriptions, and only then process the next message.

Between steps 3 and 4, the in-memory engine has already executed, but the outcome is not yet durably confirmed. Queries, receipts, and subscriptions must never observe that uncommitted state early. `Locked` responses and round-end settlements follow the exact same sequence: once a player receives a `Locked` receipt, that legal answer must survive a service restart.

## 4. Storage Contract and Failure Handling

Storage backends (`LogStore` / `LogWriter`) provide exclusive creation or fenced takeover (`create_exclusive` / `takeover`), reading committed bytes (`read_committed`), and durable compare-and-append / truncation at an expected tail position (`append_at` / `truncate_at`). Successful appends return the new `StorePosition`. After takeover, writes from any superseded instance must fail (`StoreError::Fenced`). The storage tail position is independent of `MessageId` and `SeatCursor`.

| Failure Point | Handling |
|---|---|
| `MessageReceived` write failure or timeout | Do not execute the engine yet. On timeout, the write outcome is unknown, so inspect the committed tail first: retry with the same `message_id` only if the entry is missing, or proceed if the identical entry is already present at that position. |
| Engine executed, `MessageProcessed` not yet confirmed | Pause subsequent submissions, state queries, and broadcasts. Inspect the committed tail and retry appending the same outcome batch if needed without re-driving the already-advanced engine. If it is unsafe to continue, discard the transient engine, rebuild from the committed log, and complete the trailing receipt. If conflicting content appears at that position, halt writes for the match and report a conflict. |
| Outcome persisted, receipt or push delivery fails | Keep the committed choice and resolution. The server can re-query `current_request`, and players can re-subscribe with `watch`. Delivery failure never rolls back a committed choice or triggers re-execution. |
| Channel closed or service shutdown | On graceful shutdown (`Runner::shutdown` / `RunnerHandle::shutdown`), stop accepting new requests and finish already-enqueued work or return an explicit runner error. After an unexpected crash, recover from the durable boundary. Shutdown itself never emits `GameEnded`. |

## 5. Startup and Recovery

**Fresh start.** `Runner::start(game_config, store)` validates `game_config`, creates the engine, exclusively creates the engine log, persists the `header` line containing the complete `GameConfig`, and reports the initial `NextStep::AwaitWall { window_id }`. The server generates a wall of the length matching `game_config.mode` (`136` tiles for `GameMode::FourPlayer` or `108` tiles for `GameMode::ThreePlayer`, via `Wall::new`, `Wall::new_for_mode`, or `Wall::from_tile_sequence`) and submits it with `GameMessage::Wall`.

**Recovery.** `Runner::recover(store)` first takes exclusive write ownership via `takeover`, reads the committed log, and runs structural validation. It then constructs an `Engine` from `log.config`, replays all processed messages, and verifies every batch's `status`, `changes`, and `next`. If a single complete `MessageReceived` remains at the tail, the runner processes it once from the preceding completed state and appends the missing `MessageProcessed` using the original `message_id`. Only after verification and tail repair succeed are submissions, queries, and subscriptions opened. Previously committed events are used solely for verification during replay; any mismatch reports the first divergent message.

For example, suppose in window `42` South has already locked a pon while West has not yet answered. After recovery, `current_request()` lists only West and West's options; South's `SeatObservation` shows its locked response with `prompt: None`, and recovery never asks South to declare pon a second time.

## 6. Reconnection and Subscriptions

`watch(seat)` enters the same per-match queue and atomically performs the following between two committed batches:

1. Captures the seat's `SeatObservation`.
2. Captures `Some(SeatPrompt)` if the seat is still pending in the current window, or `None` otherwise.
3. Captures all visible delta batches for this seat in the active round up through `cursor` as `round_history: Vec<SeatHistoryUpdate>` (reset on `RoundStarted`, cleared after round end, and reconstructed automatically during `Runner::recover`), allowing stateful clients or frontends to catch up losslessly mid-round on reconnect, takeover, or recovery without replaying the entire match.
4. Captures the `SeatCursor` at that exact commit point and registers a bounded `SeatUpdateStream` starting strictly after that cursor.

Snapshot, prompt, and subscription starting point are mutually consistent. `SeatUpdateStream` delivers each `SeatVisibleChange` the seat is allowed to see and tracks the appearance, change, or closure of that seat's prompt. Each seat advances its own cursor independently. Players never see omniscient `message_id`s, the full pending list, or opponents' private locks, and a commit involving only another seat's private information never sends an empty batch to this seat.

If a slow consumer falls behind and overflows its buffer, its contiguous stream ends explicitly (`SeatStreamError::Lagged`), and calling `watch` again returns a fresh atomic snapshot. A single slow connection never blocks match progress.

## 7. Three Kinds of Identifiers

| Identifier | Layer | Meaning |
|---|---|---|
| Client idempotency key | Server | Identifies network retransmissions of the same client request. The server may deduplicate or reuse the original receipt before the message reaches `runner`. |
| `MessageId` | Record (assigned by `runner`) | Sequential receipt number for messages delivered to the match entry point. Two separately delivered identical messages get distinct IDs; internal storage retries reuse the original ID. |
| `WindowId` | Engine | Identifies which prompt a message answers. One window may receive responses from multiple seats, duplicate submissions, and late arrivals. |

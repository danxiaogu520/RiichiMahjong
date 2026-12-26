# `riichi_mahjong::trace`

The `record` feature enables this module. Use `EngineLog::to_record()` or `ArchivedLog::to_record()` to derive a [game timeline](../record/README.md).

`EngineLog` supports match recovery and historical review. Recovery reconstructs a runnable `Engine` in actual message receipt order, while historical review reads the saved changes and settlement ledger recorded at the time. Every message delivered to the game entry point is recorded, including resends of already-locked answers, stale-window messages, and other rejected choices.

## 1. Match Record and Configuration

```rust
pub struct EngineLog {
    pub config: GameConfig,
    pub events: Vec<LogEntry>,
}

pub struct LogMetadata {
    pub game_id: Option<String>,
    pub source: Option<String>,
    pub title: Option<String>,
    pub started_at: Option<String>,
    pub player_names: Option<SeatMap<String>>,
    pub tags: BTreeMap<String, String>,
}

pub struct ArchivedLog {
    pub metadata: LogMetadata,
    pub log: EngineLog,
}
```

- `EngineLog` keeps a purely deterministic engine core: `log.config` stores the complete `GameConfig` actually used by the match (`mode`, `length`, `starting_points`, winning-hand, play, settlement, end-of-game, and ranking rules).
- `ArchivedLog` / `LogMetadata` provides an optional archival display envelope (game ID, source, match title, start timestamp, player names, and arbitrary tags), serialized and deserialized via `encode_archived_json` / `decode_archived_json`. `ArchivedLog::fingerprint()` validates metadata (such as matching `player_names` mode) and delegates entirely to `log.fingerprint()`, so edits to display metadata never affect the deterministic semantic fingerprint.
- Match-level state is `GameStage`, and the final outcome is `GameResult` (including `unallocated_riichi_sticks: RiichiSticks`). Within a round, `Phase` has five nodes: `Start`, `Draw`, `Action`, `Response`, and `End`.

## 2. Messages, Identifiers, and Record Events

```rust
// Defined in `riichi_mahjong::engine`, used directly by `trace`
pub struct WindowId(u64);

pub enum GameMessage {
    Wall { window_id: WindowId, wall: Wall },
    Choose { window_id: WindowId, seat: Seat, choice: Choice },
}

// Defined in `riichi_mahjong::trace`
pub struct MessageId(u64);

pub enum LogEntry {
    MessageReceived {
        message_id: MessageId,
        message: GameMessage,
    },
    MessageProcessed {
        message_id: MessageId,
        status: SubmitStatus,
        changes: Vec<GameChange>,
        next: NextStep,
    },
}
```

`WindowId` and `MessageId` are two distinct newtypes. The engine allocates `window_id` to identify a single request awaiting a wall, an action, or responses. `runner` assigns `message_id` in the actual receipt order of the match. A single window may receive multiple messages: two separately delivered identical choices receive distinct `MessageId`s, whereas internal storage retries of the same receipt reuse the original `MessageId`.

`MessageProcessed` stores `StepResult.status`, `StepResult.changes`, and `StepResult.next` verbatim.

| Status | Meaning |
|---|---|
| `Rejected(RejectReason)` | The message was processed but not adopted; the existing window and any already-locked legal answers remain intact. |
| `Locked` | This seat's first legal response is locked; the window continues waiting for other seats that may still affect resolution. |
| `Accepted` | The current request is complete; the engine has advanced to the next waiting point or match end. |

A `LogEntry` is a historical receipt or processing log entry; a `GameChange` is a confirmed state transition emitted by the engine. A rejected resend still records a received/processed pair whose `changes` vector is empty. The final legal vote also emits `ResponseLocked`; if it suffices to advance the window, that submission's status is `Accepted`.

## 3. Engine Changes

`GameChange` belongs to `riichi_mahjong::engine` (`engine::change`), and `trace` stores that exact type. Every `Tile` retains its `0..=135` physical identity, and each round's `GameMessage::Wall` stores the complete wall sequence actually used (136 tiles for `GameMode::FourPlayer` / `TileSet::FourPlayer`, or 108 tiles for `GameMode::ThreePlayer` / `TileSet::ThreePlayer`; walls can also be converted to and from 2-character tile sequences via `Wall::from_tile_sequence` and `Wall::to_tile_sequence`).

```rust
pub enum GameChange {
    RoundStarted {
        round_wind: TileType,
        kyoku: u8,
        honba: u16,
        points: SeatMap<i32>,
        riichi_sticks: RiichiSticks,
        initial_hands: SeatMap<Hand>,
        initial_dora_indicator: Tile,
    },
    DoraIndicatorRevealed { dora_indicator: Tile },
    TileDrawn { seat: Seat, tile: Tile, rinshan: bool },
    TileDiscarded { seat: Seat, discard_index: usize, discard: Discard },

    ResponseLocked {
        window_id: WindowId,
        seat: Seat,
        response: Response,
    },
    RiichiDeclared { seat: Seat, declaration: usize },
    RiichiEstablished {
        seat: Seat,
        kind: RiichiKind,
        declaration: usize,
    },
    IppatsuEnded { seat: Seat },
    FuritenChanged { seat: Seat, furiten: FuritenState },

    ChiPonEstablished {
        seat: Seat,
        meld_index: usize,
        meld: Meld,
        called_discard: DiscardRef,
    },
    KanDeclared { seat: Seat, proposal: KanProposal },
    KanEstablished {
        seat: Seat,
        meld_index: usize,
        meld: Meld,
        called_discard: Option<DiscardRef>,
    },
    KitaDeclared { seat: Seat, tile: Tile },
    KitaEstablished { seat: Seat, tile: Tile },

    RoundEnded { reason: EndReason, result: EndResult },
    RoundReady { round_wind: TileType, kyoku: u8, honba: u16 },
    GameEnded { result: GameResult },
}

pub struct DiscardRef {
    pub seat: Seat,
    pub discard_index: usize,
}
```

**Opening snapshot.** `RoundReady` indicates that the next round's parameters are determined and the engine is waiting for a wall. `RoundStarted` occurs once each active seat (`GameMode::player_count(self)`) has been dealt 13 tiles and the first omote dora indicator has been flipped, before the dealer draws the 14th tile (`revealed_indicator_count == 1`). The initial hands and first indicator are embedded directly in this snapshot. Immediately afterward, the dealer emits a normal `TileDrawn`, and additional physical indicators revealed by kans emit `DoraIndicatorRevealed`.

**Declaration, locking, and establishment.** On a discard, the engine emits changes in fixed order: any due `DoraIndicatorRevealed`, then `RiichiDeclared`, and finally `TileDiscarded`. `RiichiDeclared` and `RiichiEstablished` identify the same discard via `(seat, declaration)`. If the declaration discard is claimed by ron, only `RiichiDeclared` is emitted — riichi is never established and no riichi stick is deducted. `IppatsuEnded` is emitted only when active ippatsu transitions to inactive; games with ippatsu disabled never emit it.

`ResponseLocked` can record an already-declared pon that is still awaiting resolution. `ChiPonEstablished` is emitted only when chi or pon actually takes effect. All three kan kinds emit `KanEstablished` once established: daiminkan's `called_discard` references the called discard, while ankan and kakan set `called_discard` to `None`, with kakan upgrading an existing pon in place via `meld_index`. When an ankan or kakan is robbed, both the declaration and actual resolution are preserved.

**Round-end details.** `RoundEnded` stores both `EndReason` and `EndResult`. `EndReason::Ron { source_seat, .. }` identifies the source of the winning tile. On a win, `EndResult.agari` stores `AgariDetails`, including the physical winning tile, source, each winner's `AgariInfo`, pao liability, and the actually revealed `ura_indicators: Vec<Tile>`. `ura_indicators` is empty when no one flips ura dora, and is still stored when revealed even if none hit. Multiple ron winners share the revealed indicator list while evaluating eligibility individually. `PointTransfer` (using `PointAccount::Seat` / `PointAccount::RiichiSticks` and `TransferReason::RiichiSticks`, among other reasons), post-settlement balances (`points_after` and `riichi_sticks_after: RiichiSticks`), and `RoundContinuation` are each recorded once in the ledger.

`AgariDetails.winning_tile` preserves the original physical winning tile. `WinnerDetails.info.scoring_tile` stores the alternate tile type selected for Tenhou under `DealerOpening::FourteenTiles`, or `null` when scoring on the original winning tile.

## 4. Codecs and Persistence Contract

```rust
pub enum LogLine {
    Header { config: GameConfig },
    Event(LogEntry),
}
```

Writers emit the integer `format_version` (`LOG_FORMAT_VERSION`, currently `1`) once per match at `header.format_version` in JSONL, `format_version` in JSON, or `log.format_version` in an archive. The codecs require this field and reject unsupported versions with `LogError::UnsupportedFormatVersion` before tail repair. Upgrade older readers that reject unknown fields before deploying new writers. The version is independent of the crate version and excluded from the semantic fingerprint.

In-progress matches use tagged UTF-8 JSONL (`encode_jsonl` / `decode_jsonl` / `encode_line` / `decode_line`). The first line is the sole `header` containing the complete `config`, followed by one `event` per line. Once decoded, the configuration lives in `EngineLog.config`.

`MessageReceived` and `MessageProcessed` occupy separate lines, while the entire batch of `changes`, `status`, and `next` lives inside a single `MessageProcessed`. Completed archives can also be exported as equivalent single-file JSON (`encode_json` / `decode_json`, or `encode_archived_json` / `decode_archived_json` with `LogMetadata`), and either JSON or JSONL may be wrapped in outer `.gz` compression.

Engine logs are strictly decoded directly as `EngineLog` or `LogLine`. Fields and enum payloads affecting reproduction use explicit tags and `deny_unknown_fields`. Unknown fields, structural errors, and replay mismatches are reported through `LogError`.

`config.agari.dealer_opening` is required: `"actual_draw"` (`DealerOpening::ActualDraw`) means the dealer draws the 14th tile separately after the 13-tile deal, whereas `"fourteen_tiles"` (`DealerOpening::FourteenTiles`) treats all 14 tiles as the opening hand so the first discard is treated as tedashi. `RoundStarted` and the immediately following `TileDrawn` record wall tiles in fixed order; under `"fourteen_tiles"`, seat snapshots place the dealer's 14th tile directly in the opening hand.

Single-match writes are serialized. The outer driver persists `MessageReceived` first, runs the engine, and confirms or publishes results only after the complete `MessageProcessed` is durably persisted. Recovery (`decode_jsonl_recovering_tail`) recognizes an uncommitted truncated trailing line, whereas mid-file corruption is always reported (`LogError::CorruptMiddle`). Serializing JSON or writing into an in-memory buffer does not yet cross the durability boundary.

## 5. Validation, Round Index, and Semantic Fingerprint

| API | Contract |
|---|---|
| `validate()` / `validate_complete()` | Checks full config, message IDs and received/processed pairing, round boundaries, mode-specific wall length and seat validity, physical tile ranges and ownership (including kita and robbing kita), per-seat initial hand sizes, and result/ledger consistency. `validate()` allows in-progress records to end at `Locked` or with one complete unprocessed `MessageReceived`; `validate_complete()` requires a confirmed match end. |
| `verify_replay()` | Builds an `Engine` from `log.config`, replays processed messages in `message_id` order via normal `submit`, and compares `status`, `changes`, and `next` batch by batch. Verifies wall/hand alignment and cross-round point and riichi-stick (`RiichiSticks`) continuity, reporting the first mismatched `message_id` via `LogError::ReplayMismatch`. |
| `fingerprint()` | Computes a canonical SHA-256 semantic digest (`LogFingerprint`, domain-separated with `"riichi-mahjong/engine-log/semantic\0"`) over a validated complete archive. Includes full config, actual walls, effective choices and lock order, game changes, and final settlement; excludes rejected resends, transport sequence IDs, derived indices, display metadata, formatting, and compression differences. |

`validate()` allows faithfully recorded rejected illegal choices. The same physical tile may appear sequentially across the wall, hands, discards, melds, and kita; ownership is verified at each point in time, along with historical references such as `called_by` and `DiscardRef`.

`round_index` **strictly refers to the 0-based actual round sequence number**, incrementing on every round played (including dealer repeats). The derived structure for jumping between rounds is the **round index** (`RoundIndex`, `RoundIndexEntry`, `ChangeLocation`). It maps each `round_index` to that round's wall message (`wall_message_id`), `RoundStarted`, and optional `RoundEnded`. Intra-batch positions use `(message_id, change_index)`, since one batch may contain both the previous round's `RoundEnded` and the next round's `RoundReady`. The round index can be reconstructed from any valid record to jump to or slice individual rounds.

## 6. Recovery, Historical Review, and Single-Seat Projection

Use `try_project_changes(&step.changes, observer, config.mode)?` for a live
batch. Pass the mode from the match configuration. An inactive observer
returns `LogError::InvalidSeat` even for an empty batch. Opening seat maps
must match the supplied mode. A valid observer may receive an empty vector
when a batch contains only another player's private updates.
The two-argument `project_changes` assumes the caller has validated the seat.

- **Recovery and resumption.** Replay every complete received/processed pair and verify each batch. If the tail holds a single complete `MessageReceived`, restore to the preceding completed state, process that message once, and append the missing result. Verification neither duplicates history nor re-broadcasts past events.
- **Historical review.** Read stored `changes` and `EndResult` in sequence. Historical han/fu, ura indicators, and payment breakdowns do not need to be recomputed against current rules. Opening snapshots support jumping to individual rounds; restoring a live partially answered window still requires replaying the relevant inputs or loading a trusted full-window engine snapshot.
- **Single-seat projection.** An omniscient `EngineLog` uses one shared projection pipeline to produce `SeatObservation` (including `riichi_sticks: RiichiSticks`, `PublicPlayer.kita`, `SeatPhase::KitaResponse`, and `SeatDecision::deduplicated()`) and incremental `SeatVisibleChange` (including `RoundStarted { riichi_sticks, .. }`, `KitaDeclared` / `KitaEstablished`, and self-contained `SeatKan::Ankan { tiles }` / `SeatKan::Kakan { tile, meld_index, pon_tiles, pon_called }`) for reconnection, single-seat review, and AI. For seats inactive in 3-player mode (such as `Seat::NORTH`), `seat_history` and `seat_observation` explicitly return an error. A seat sees its own hand, draws, options, furiten state, and locked response; other seats see only permitted public facts. Unresolved opponent calls, opponent `Pass` responses, private furiten, and the full wall are never leaked. Clients and AI can feed projected updates directly into `riichi_mahjong::engine::EventTracker::apply_visible_change(&change)` (and query invisible-tile counts via `EventTracker::remaining_invisible` / `engine::remaining_invisible`) to maintain wall-less single-seat state.
- **Seat cursor.** `SeatCursor` is an independent per-seat view cursor reused by `runner`. Snapshots and cursors are taken at the same commit point, and catch-up resumes strictly after that cursor. Player-facing output never exposes omniscient `message_id`, the full `NextStep::Choose.pending` map, or other seats' options. A commit containing only another seat's private changes never advances this seat's cursor.

`trace` is responsible for engine log data, codecs, validation, round indexing, reconstruction, and seat projection. Running engines are owned by `runner`, while networking, file I/O, and database persistence are handled by upper layers and storage backends.

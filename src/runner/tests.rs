use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::timeout;

use super::*;
use crate::core::{Action, GameMode, Response, Seat, SeatMap, TileType, Wall};
use crate::engine::{Choice, GameChange, GameMessage, NextStep, SubmitStatus, WindowId};
use crate::rules::{GameConfig, GameLength, RonClaims, Tobi};
use crate::trace::{
    decode_jsonl, decode_line, encode_jsonl, encode_line, EngineLog, LogEntry, LogLine, MessageId,
    SeatCursor, SeatDecision, SeatStage,
};

const EAST: Seat = Seat::EAST;
const SOUTH: Seat = Seat::SOUTH;
const WEST: Seat = Seat::WEST;
const NORTH: Seat = Seat::NORTH;

fn rules() -> GameConfig {
    let mut rules = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan);
    rules.starting_points = 1000;
    rules.end.tobi = Tobi::BelowZero;
    rules.play.ron = RonClaims::Multiple;
    rules.play.abortive_draw.triple_ron = false;
    rules
}

fn config() -> RunnerConfig {
    RunnerConfig {
        command_capacity: 8,
        subscriber_capacity: 8,
        storage_attempts: 2,
    }
}

fn record(store: &MemoryLogStore) -> EngineLog {
    decode_jsonl(store.snapshot().unwrap().bytes).unwrap()
}

fn numbered(next: NextStep) -> WindowId {
    match next {
        NextStep::AwaitWall { window_id } | NextStep::Choose { window_id, .. } => window_id,
        NextStep::Finished => panic!("expected a live request"),
    }
}

async fn current(handle: &RunnerHandle) -> WindowId {
    numbered(handle.current_request().await.unwrap().next)
}

fn offered() -> crate::core::Tile {
    TileType::PIN_5.with_copy(3).unwrap()
}

// 按东家坐庄的实际配牌顺序布置指定座位。所有手牌共享实体牌占用表。
fn arrange(hands: &[(Seat, &str)], draw: crate::core::Tile) -> Wall {
    let mut positions = [None; 136];
    let mut used = [false; 136];
    positions[52] = Some(draw.id());
    used[usize::from(draw.id())] = true;
    for &(seat, notation) in hands {
        let mut slots = (0..3)
            .flat_map(|batch| {
                let first = 16 * batch + 4 * seat.index();
                first..first + 4
            })
            .chain(std::iter::once(48 + seat.index()));
        let mut digits = Vec::new();
        for ch in notation.chars() {
            if let Some(n) = ch.to_digit(10) {
                digits.push(n as usize);
                continue;
            }
            let offset = match ch {
                'm' => 0,
                'p' => 9,
                's' => 18,
                'z' => 27,
                _ => unreachable!(),
            };
            for digit in digits.drain(..) {
                let base = (offset + digit - 1) * 4;
                let id = (base..base + 4).find(|&i| !used[i]).expect("unused copy");
                used[id] = true;
                positions[slots.next().unwrap()] = Some(id as u8);
            }
        }
        assert!(digits.is_empty() && slots.next().is_none());
    }
    let mut rest = (0u8..136).filter(|&t| !used[usize::from(t)]);
    let ids: Vec<_> = positions
        .into_iter()
        .map(|p| p.unwrap_or_else(|| rest.next().unwrap()))
        .collect();
    serde_json::from_value(serde_json::json!({"tiles":ids, "front":0, "back":135})).unwrap()
}

fn call_wall(triple: bool) -> Wall {
    let north = if triple {
        "123456789s34p33z"
    } else {
        "111999p111999s7z"
    };
    arrange(
        &[
            (SOUTH, "555666777s55p11z"),
            (WEST, "123456789m46p22z"),
            (NORTH, north),
        ],
        offered(),
    )
}

async fn send_wall(h: &RunnerHandle, wall: Wall) -> SubmitReceipt {
    h.submit(GameMessage::Wall {
        window_id: current(h).await,
        wall,
    })
    .await
    .unwrap()
}

async fn choice(h: &RunnerHandle, seat: Seat, choice: Choice) -> SubmitReceipt {
    h.submit(GameMessage::Choose {
        window_id: current(h).await,
        seat,
        choice,
    })
    .await
    .unwrap()
}

async fn open_calls(h: &RunnerHandle, triple: bool) -> WindowId {
    send_wall(h, call_wall(triple)).await;
    numbered(
        choice(h, EAST, Choice::Action(Action::Discard(offered())))
            .await
            .next,
    )
}

async fn pon(h: &RunnerHandle) -> Response {
    let request = h.current_request().await.unwrap();
    let Some(SeatOptions::Responses(options)) = request.options(SOUTH) else {
        panic!("south responses")
    };
    options
        .iter()
        .find(|r| matches!(r, Response::Pon { .. }))
        .unwrap()
        .to_owned()
}

fn input(window_id: WindowId) -> GameMessage {
    GameMessage::Wall {
        window_id,
        wall: call_wall(false),
    }
}

#[tokio::test]
async fn lifecycle_and_projected_history_match_the_archive() {
    let store = MemoryLogStore::new();
    let runner = Runner::start(rules(), store.clone()).await.unwrap();
    let h = runner.handle();
    let request = h.current_request().await.unwrap();
    assert_eq!(
        request.next,
        NextStep::AwaitWall {
            window_id: WindowId::new(1)
        }
    );
    assert!(request.pending_options.values().all(Option::is_none));
    let mut south = h.watch(SOUTH).await.unwrap();
    assert_eq!(south.cursor.raw(), 0);
    assert!(south.prompt.is_none());

    let window = open_calls(&h, false).await;
    let answer = pon(&h).await;
    let reply = choice(&h, SOUTH, Choice::Response(answer.to_owned())).await;
    assert_eq!(reply.message_id.raw(), 3);
    assert_eq!(reply.status, SubmitStatus::Locked);
    let duplicate = h
        .submit(GameMessage::Choose {
            window_id: window,
            seat: SOUTH,
            choice: Choice::Response(answer),
        })
        .await
        .unwrap();
    assert_eq!(duplicate.message_id.raw(), 4);
    assert!(matches!(duplicate.status, SubmitStatus::Rejected(_)));

    let end = choice(&h, WEST, Choice::Response(Response::Ron)).await;
    assert_eq!(end.next, NextStep::Finished);
    let late = h.submit(input(window)).await.unwrap();
    assert!(matches!(late.status, SubmitStatus::Rejected(_)));

    let saved = record(&store);
    saved.validate_complete().unwrap();
    assert_eq!(
        store.snapshot().unwrap().bytes,
        encode_jsonl(&saved).unwrap().as_bytes()
    );
    for expected in saved.seat_history(SOUTH).unwrap() {
        let actual = south.updates.recv().await.unwrap().unwrap();
        assert_eq!(actual.cursor, expected.cursor);
        assert_eq!(actual.changes, expected.changes);
        assert!(!actual.changes.is_empty());
    }
    assert_eq!(
        h.watch(SOUTH).await.unwrap().observation,
        saved.seat_observation(SOUTH).unwrap()
    );
    let before = store.snapshot().unwrap();
    runner.shutdown().await.unwrap();
    assert!(south.updates.recv().await.unwrap().is_none());
    assert_eq!(store.snapshot().unwrap(), before);
    assert_eq!(h.current_request().await.unwrap_err(), RunnerError::Closed);
}

#[tokio::test]
async fn genuine_window_42_restores_only_the_remaining_seat_and_the_last_settlement() {
    let store = MemoryLogStore::new();
    let mut game_rules = rules();
    game_rules.play.abortive_draw.triple_ron = true;
    game_rules.play.abortive_draw.kyuushu_kyuuhai = true;
    game_rules.end.repeat_on_abortive_draw = true;
    let runner = Runner::start(game_rules, store.clone()).await.unwrap();
    let h = runner.handle();

    assert_eq!(open_calls(&h, true).await.raw(), 3);
    for seat in [SOUTH, WEST, NORTH] {
        choice(&h, seat, Choice::Response(Response::Ron)).await;
    }
    assert!(matches!(
        h.current_request().await.unwrap().next,
        NextStep::AwaitWall { .. }
    ));
    let last = h
        .watch(WEST)
        .await
        .unwrap()
        .observation
        .last_settlement
        .unwrap();

    for i in 0..18 {
        send_wall(
            &h,
            arrange(
                &[(EAST, "19m19p19s1234567z")],
                TileType::MAN_2.with_copy(0).unwrap(),
            ),
        )
        .await;
        if i == 0 {
            assert_eq!(
                h.watch(WEST)
                    .await
                    .unwrap()
                    .observation
                    .last_settlement
                    .as_ref(),
                Some(&last)
            );
        }
        choice(&h, EAST, Choice::Action(Action::KyuushuKyuuhai)).await;
    }
    assert_eq!(open_calls(&h, false).await, WindowId::new(42));
    let answer = pon(&h).await;
    let mut west = h.watch(WEST).await.unwrap();
    assert_eq!(
        choice(&h, SOUTH, Choice::Response(answer.to_owned()))
            .await
            .status,
        SubmitStatus::Locked
    );
    let after = h.watch(WEST).await.unwrap();
    assert_eq!(after.cursor, west.cursor);
    assert_eq!(after.observation, west.observation);
    assert!(timeout(Duration::from_millis(15), west.updates.recv())
        .await
        .is_err());
    let old_bytes = store.snapshot().unwrap().bytes;
    // 中止任务只丢掉内存实例；不归档、不生成结束事件。
    runner.task.abort();
    assert!(matches!(runner.join().await, Err(RunnerError::Task(_))));

    let recovered = Runner::recover(store.clone()).await.unwrap();
    let h = recovered.handle();
    assert_eq!(store.snapshot().unwrap().bytes, old_bytes);
    let request = h.current_request().await.unwrap();
    assert_eq!(
        request.next,
        NextStep::Choose {
            window_id: WindowId::new(42),
            pending: SeatMap::from([false, false, true, false]),
        }
    );
    assert!(request.options(SOUTH).is_none());
    assert!(
        matches!(request.options(WEST), Some(SeatOptions::Responses(r)) if r.contains(&Response::Ron))
    );
    let south = h.watch(SOUTH).await.unwrap();
    assert!(south.prompt.is_none());
    let history = record(&store).seat_history(SOUTH).unwrap();
    assert_eq!(south.cursor, history.last().unwrap().cursor);
    let opening = history
        .iter()
        .rposition(|batch| {
            batch
                .changes
                .iter()
                .any(|c| matches!(c, crate::trace::SeatVisibleChange::RoundStarted { .. }))
        })
        .unwrap();
    assert_eq!(south.round_history, history[opening..]);
    assert_eq!(
        south.observation,
        record(&store).seat_observation(SOUTH).unwrap()
    );
    assert!(south.observation.last_settlement.is_some());
    let SeatStage::Playing(round) = south.observation.stage else {
        unreachable!()
    };
    assert!(
        matches!(round.decision, Some(SeatDecision::Locked { window_id, response })
        if window_id.raw() == 42 && response == answer)
    );
    let mut west = h.watch(WEST).await.unwrap();
    assert_eq!(west.cursor, after.cursor);
    assert_eq!(west.prompt, after.prompt);
    assert!(timeout(Duration::from_millis(15), west.updates.recv())
        .await
        .is_err());
    choice(&h, WEST, Choice::Response(Response::Ron)).await;
    assert_eq!(
        west.updates.recv().await.unwrap().unwrap().cursor,
        after.cursor.next().unwrap()
    );
    recovered.shutdown().await.unwrap();
}

#[tokio::test]
async fn unsupported_header_prevents_tail_repair() {
    let header = encode_jsonl(&EngineLog::new(rules()))
        .unwrap()
        .replace("\"format_version\":1", "\"format_version\":2");
    let store = MemoryLogStore::from_bytes(format!("{header}{{\"event\":").into_bytes());
    let before = store.snapshot().unwrap();
    assert!(matches!(
        Runner::recover(store.clone()).await,
        Err(RunnerError::Log(
            crate::trace::LogError::UnsupportedFormatVersion { version: 2 }
        ))
    ));
    assert_eq!(store.snapshot().unwrap(), before);
}

#[tokio::test]
async fn restart_finishes_a_receipt_once_and_repairs_only_a_torn_tail() {
    let game = EngineLog::new(rules());
    let header = encode_jsonl(&game).unwrap();
    let msg = input(WindowId::new(1));
    let received = encode_line(&LogLine::Event(LogEntry::MessageReceived {
        message_id: MessageId::new(1),
        message: msg,
    }))
    .unwrap();
    for ending in ["", "\n", "\n{\"event\":{\"message_pro"] {
        let image = format!("{header}{}{ending}", received.trim_end_matches('\n'));
        let store = MemoryLogStore::from_bytes(image.into_bytes());
        let runner = Runner::recover(store.clone()).await.unwrap();
        let valid = record(&store);
        assert_eq!(valid.events.len(), 2);
        let replay = valid.verify_replay().unwrap();
        assert!(replay.trailing_received.is_none());
        assert_eq!(
            runner.handle().current_request().await.unwrap().next,
            replay.engine.next()
        );
        assert_eq!(
            runner.handle().watch(EAST).await.unwrap().cursor,
            SeatCursor::new(1)
        );
        runner.shutdown().await.unwrap();
        let position = store.snapshot().unwrap().position;
        Runner::recover(store.clone())
            .await
            .unwrap()
            .shutdown()
            .await
            .unwrap();
        assert_eq!(store.snapshot().unwrap().position, position);
    }
    let damaged = format!("{header}{{broken\n{received}").into_bytes();
    let store = MemoryLogStore::from_bytes(damaged.clone());
    assert!(matches!(
        Runner::recover(store.clone()).await,
        Err(RunnerError::Log(_))
    ));
    assert_eq!(store.snapshot().unwrap().bytes, damaged);
}

#[tokio::test]
async fn slow_watch_is_disconnected_after_its_contiguous_prefix() {
    let store = MemoryLogStore::new();
    let runner = Runner::start_with_config(
        rules(),
        store.clone(),
        RunnerConfig {
            subscriber_capacity: 1,
            ..config()
        },
    )
    .await
    .unwrap();
    let h = runner.handle();
    let mut slow = h.watch(WEST).await.unwrap();
    let mut fast = h.watch(WEST).await.unwrap();
    let wall = send_wall(&h, call_wall(false)).await;
    let first = fast.updates.recv().await.unwrap().unwrap();
    let wid = numbered(wall.next);
    h.submit(GameMessage::Choose {
        window_id: wid,
        seat: EAST,
        choice: Choice::Action(Action::Discard(offered())),
    })
    .await
    .unwrap();
    let second = fast.updates.recv().await.unwrap().unwrap();
    assert_eq!(slow.updates.recv().await.unwrap(), Some(first));
    assert_eq!(slow.updates.recv().await, Err(SeatStreamError::Lagged));
    assert!(slow.updates.recv().await.unwrap().is_none());
    let new = h.watch(WEST).await.unwrap();
    assert_eq!(new.cursor, second.cursor);
    assert_eq!(new.prompt, second.prompt);
    assert_eq!(
        new.observation,
        record(&store).seat_observation(WEST).unwrap()
    );
    runner.shutdown().await.unwrap();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Received,
    Processed,
}

#[derive(Default)]
struct Gate {
    entered: Notify,
    release: Notify,
}

enum Fault {
    Before,
    After,
    Foreign,
    Hold(Arc<Gate>),
}

#[derive(Default)]
struct Script {
    faults: VecDeque<(Part, Fault)>,
    writes: Vec<(Part, StorePosition, Vec<u8>)>,
    reads: usize,
    fail_reads: usize,
}

#[derive(Clone, Default)]
struct FaultStore {
    memory: MemoryLogStore,
    script: Arc<Mutex<Script>>,
}

impl FaultStore {
    fn inject(&self, part: Part, fault: Fault) {
        self.script.lock().unwrap().faults.push_back((part, fault));
    }

    fn attempts(&self, part: Part) -> Vec<(StorePosition, Vec<u8>)> {
        self.script
            .lock()
            .unwrap()
            .writes
            .iter()
            .filter(|(p, _, _)| *p == part)
            .map(|(_, position, bytes)| (*position, bytes.clone()))
            .collect()
    }
}

struct FaultWriter {
    inner: MemoryLogWriter,
    script: Arc<Mutex<Script>>,
}

impl LogStore for FaultStore {
    type Writer = FaultWriter;

    async fn create_exclusive(
        &self,
        header: &[u8],
    ) -> Result<(Self::Writer, StorePosition), StoreError> {
        let (inner, pos) = self.memory.create_exclusive(header).await?;
        Ok((
            FaultWriter {
                inner,
                script: Arc::clone(&self.script),
            },
            pos,
        ))
    }

    async fn takeover(&self) -> Result<Self::Writer, StoreError> {
        Ok(FaultWriter {
            inner: self.memory.takeover().await?,
            script: Arc::clone(&self.script),
        })
    }
}

impl LogWriter for FaultWriter {
    async fn read_committed(&self) -> Result<CommittedLog, StoreError> {
        {
            let mut s = self.script.lock().unwrap();
            s.reads += 1;
            if s.fail_reads > 0 {
                s.fail_reads -= 1;
                return Err(StoreError::Unavailable("read timeout".into()));
            }
        }
        self.inner.read_committed().await
    }

    async fn append_at(
        &self,
        pos: StorePosition,
        bytes: &[u8],
    ) -> Result<StorePosition, StoreError> {
        let part = match decode_line(bytes) {
            Ok(LogLine::Event(LogEntry::MessageReceived { .. })) => Part::Received,
            Ok(LogLine::Event(LogEntry::MessageProcessed { .. })) => Part::Processed,
            _ => return self.inner.append_at(pos, bytes).await,
        };
        let fault = {
            let mut script = self.script.lock().unwrap();
            script.writes.push((part, pos, bytes.to_vec()));
            if script.faults.front().is_some_and(|(p, _)| *p == part) {
                script.faults.pop_front().map(|(_, fault)| fault)
            } else {
                None
            }
        };
        match fault {
            Some(Fault::Before) => Err(StoreError::Unavailable("pre-commit failure".into())),
            Some(Fault::After) => {
                self.inner.append_at(pos, bytes).await?;
                Err(StoreError::Unavailable("post-commit timeout".into()))
            }
            Some(Fault::Foreign) => {
                self.inner.append_at(pos, b"foreign bytes\n").await?;
                Err(StoreError::Unavailable("unexpected tail".into()))
            }
            Some(Fault::Hold(gate)) => {
                gate.entered.notify_one();
                gate.release.notified().await;
                self.inner.append_at(pos, bytes).await
            }
            None => self.inner.append_at(pos, bytes).await,
        }
    }

    async fn truncate_at(
        &self,
        pos: StorePosition,
        keep: usize,
    ) -> Result<StorePosition, StoreError> {
        self.inner.truncate_at(pos, keep).await
    }
}

#[tokio::test]
async fn both_lines_handle_precommit_failures_and_lost_success_replies() {
    for part in [Part::Received, Part::Processed] {
        for after in [false, true] {
            let store = FaultStore::default();
            store.inject(part, if after { Fault::After } else { Fault::Before });
            let runner = Runner::start_with_config(rules(), store.clone(), config())
                .await
                .unwrap();
            let receipt = send_wall(&runner.handle(), call_wall(false)).await;
            assert_eq!(receipt.message_id, MessageId::new(1));
            assert_eq!(receipt.status, SubmitStatus::Accepted);
            let writes = store.attempts(part);
            assert_eq!(writes.len(), if after { 1 } else { 2 });
            assert!(writes.iter().all(|w| w == &writes[0]));
            assert!(store.script.lock().unwrap().reads > 0);
            let log = record(&store.memory);
            assert_eq!(log.events.len(), 2);
            assert_eq!(log.verify_replay().unwrap().engine.next(), receipt.next);
            runner.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn exhausted_processed_retries_rebuild_the_durable_prefix_and_publish_only_once() {
    let store = FaultStore::default();
    let runner = Runner::start_with_config(rules(), store.clone(), config())
        .await
        .unwrap();
    let h = runner.handle();
    let mut subscribed = h.watch(EAST).await.unwrap();
    for _ in 0..config().storage_attempts {
        store.inject(Part::Processed, Fault::Before);
    }
    let receipt = send_wall(&h, call_wall(false)).await;
    assert_eq!(receipt.message_id.raw(), 1);
    let writes = store.attempts(Part::Processed);
    assert_eq!(writes.len(), 3);
    assert!(writes.iter().all(|w| w == &writes[0]));
    assert_eq!(store.attempts(Part::Received).len(), 1);
    assert!(store.script.lock().unwrap().reads >= 3);
    let update = subscribed.updates.recv().await.unwrap().unwrap();
    assert_eq!(update.cursor.raw(), 1);
    let log = record(&store.memory);
    assert_eq!(log.events.len(), 2);
    assert_eq!(log.seat_history(EAST).unwrap()[0].changes, update.changes);
    assert_eq!(
        h.watch(EAST).await.unwrap().observation,
        log.seat_observation(EAST).unwrap()
    );
    let second = choice(&h, EAST, Choice::Action(Action::Discard(offered()))).await;
    assert_eq!(second.message_id.raw(), 2);
    assert_eq!(
        subscribed
            .updates
            .recv()
            .await
            .unwrap()
            .unwrap()
            .cursor
            .raw(),
        2
    );
    runner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_committed_processed_line_can_be_adopted_during_rebuild() {
    let store = FaultStore::default();
    let runner = Runner::start_with_config(rules(), store.clone(), config())
        .await
        .unwrap();
    store.inject(Part::Processed, Fault::After);
    // 首次核对读取用尽尝试；重建时读取恢复，发现处理结果实际已经持久化。
    store.script.lock().unwrap().fail_reads = config().storage_attempts;
    let receipt = send_wall(&runner.handle(), call_wall(false)).await;
    assert_eq!(receipt.status, SubmitStatus::Accepted);
    assert_eq!(store.attempts(Part::Processed).len(), 1);
    assert_eq!(record(&store.memory).events.len(), 2);
    runner.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queries_watches_and_subscribers_cannot_see_an_unconfirmed_step() {
    let store = FaultStore::default();
    let gate = Arc::new(Gate::default());
    store.inject(Part::Processed, Fault::Hold(Arc::clone(&gate)));
    let runner = Runner::start_with_config(rules(), store.clone(), config())
        .await
        .unwrap();
    let h = runner.handle();
    let mut original = h.watch(EAST).await.unwrap();
    let sender = h.clone();
    let mut submit = tokio::spawn(async move { sender.submit(input(WindowId::new(1))).await });
    gate.entered.notified().await;
    let saved = record(&store.memory);
    assert_eq!(saved.events.len(), 1);
    assert!(saved.verify_replay().unwrap().trailing_received.is_some());
    let reader = h.clone();
    let watcher = h.clone();
    let mut query = tokio::spawn(async move { reader.current_request().await });
    let mut watch = tokio::spawn(async move { watcher.watch(EAST).await });
    let short = Duration::from_millis(15);
    assert!(timeout(short, &mut submit).await.is_err());
    assert!(timeout(short, &mut query).await.is_err());
    assert!(timeout(short, &mut watch).await.is_err());
    assert!(timeout(short, original.updates.recv()).await.is_err());

    gate.release.notify_one();
    let result = submit.await.unwrap().unwrap();
    assert_eq!(query.await.unwrap().unwrap().next, result.next);
    let mut new = watch.await.unwrap().unwrap();
    let first = original.updates.recv().await.unwrap().unwrap();
    assert_eq!(new.cursor, first.cursor);
    assert_eq!(new.prompt, first.prompt);
    assert!(timeout(short, new.updates.recv()).await.is_err());
    choice(&h, EAST, Choice::Action(Action::Discard(offered()))).await;
    assert_eq!(
        new.updates.recv().await.unwrap().unwrap(),
        original.updates.recv().await.unwrap().unwrap()
    );
    runner.shutdown().await.unwrap();
}

#[tokio::test]
async fn dropped_submit_future_does_not_cancel_an_admitted_message() {
    let store = FaultStore::default();
    let gate = Arc::new(Gate::default());
    store.inject(Part::Processed, Fault::Hold(Arc::clone(&gate)));
    let runner = Runner::start(rules(), store.clone()).await.unwrap();
    let h = runner.handle();
    let caller = h.clone();
    let task = tokio::spawn(async move { caller.submit(input(WindowId::new(1))).await });
    gate.entered.notified().await;
    task.abort();
    gate.release.notify_one();
    assert!(matches!(
        h.current_request().await.unwrap().next,
        NextStep::Choose { .. }
    ));
    assert_eq!(record(&store.memory).events.len(), 2);
    runner.shutdown().await.unwrap();
}

#[tokio::test]
async fn durable_failure_leaves_no_publication_and_a_later_takeover_finishes_the_receipt() {
    let store = FaultStore::default();
    let runner = Runner::start_with_config(rules(), store.clone(), config())
        .await
        .unwrap();
    let h = runner.handle();
    let mut subscriber = h.watch(EAST).await.unwrap();
    for _ in 0..(2 * config().storage_attempts) {
        store.inject(Part::Processed, Fault::Before);
    }
    assert!(matches!(h.submit(input(WindowId::new(1))).await,
        Err(RunnerError::Unconfirmed { message_id, .. }) if message_id.raw() == 1));
    assert!(runner.join().await.is_err());
    assert_eq!(
        store.attempts(Part::Processed).len(),
        2 * config().storage_attempts
    );
    assert!(h.shutdown().await.is_err());
    assert!(subscriber.updates.recv().await.unwrap().is_none());
    assert_eq!(record(&store.memory).events.len(), 1);
    let recovered = Runner::recover_with_config(store.clone(), config())
        .await
        .unwrap();
    let record = record(&store.memory);
    assert_eq!(record.events.len(), 2);
    assert!(record.verify_replay().unwrap().trailing_received.is_none());
    assert_eq!(
        recovered.handle().watch(EAST).await.unwrap().cursor.raw(),
        1
    );
    recovered.shutdown().await.unwrap();
}

#[tokio::test]
async fn conflicts_fencing_and_graceful_shutdown() {
    for part in [Part::Received, Part::Processed] {
        let store = FaultStore::default();
        let runner = Runner::start(rules(), store.clone()).await.unwrap();
        store.inject(part, Fault::Foreign);
        let h = runner.handle();
        let err = h.submit(input(WindowId::new(1))).await.unwrap_err();
        assert!(matches!(err, RunnerError::Unconfirmed { cause, .. }
            if matches!(*cause, RunnerError::Store(StoreError::Conflict(_)))));
        assert!(runner.join().await.is_err());
        assert_eq!(store.attempts(part).len(), 1);
        assert_eq!(h.current_request().await.unwrap_err(), RunnerError::Closed);
    }

    let store = MemoryLogStore::new();
    let old = Runner::start(rules(), store.clone()).await.unwrap();
    let fresh = Runner::recover(store.clone()).await.unwrap();
    let err = old
        .handle()
        .submit(input(WindowId::new(1)))
        .await
        .unwrap_err();
    assert!(matches!(err, RunnerError::Unconfirmed { cause, .. }
        if matches!(*cause, RunnerError::Store(StoreError::Fenced))));
    assert!(old.join().await.is_err());
    let h = fresh.handle();
    send_wall(&h, call_wall(false)).await;
    let bytes = store.snapshot().unwrap();
    h.shutdown().await.unwrap();
    fresh.join().await.unwrap();
    assert_eq!(store.snapshot().unwrap(), bytes);
    assert!(!record(&store).events.iter().any(|e| matches!(e,
        LogEntry::MessageProcessed { changes, .. } if changes.iter().any(|c| matches!(c, GameChange::GameEnded { .. }))
    )));
}

#[tokio::test]
async fn simultaneous_clients_get_distinct_contiguous_receipts() {
    let store = MemoryLogStore::new();
    let runner = Runner::start(rules(), store.clone()).await.unwrap();
    let h = runner.handle();
    let mut jobs = Vec::new();
    for _ in 0..12 {
        let h = h.clone();
        jobs.push(tokio::spawn(async move {
            h.submit(input(WindowId::new(900))).await.unwrap()
        }));
    }
    let mut ids = Vec::new();
    for job in jobs {
        let receipt = job.await.unwrap();
        assert!(matches!(receipt.status, SubmitStatus::Rejected(_)));
        ids.push(receipt.message_id.raw());
    }
    ids.sort_unstable();
    assert_eq!(ids, (1..=12).collect::<Vec<_>>());
    assert_eq!(h.watch(EAST).await.unwrap().cursor.raw(), 0);
    assert!(record(&store)
        .verify_replay()
        .unwrap()
        .trailing_received
        .is_none());
    runner.shutdown().await.unwrap();
}

#[tokio::test]
async fn exclusive_create_and_truncation_fences_prevent_aba() {
    let store = MemoryLogStore::new();
    let (first, header) = store.create_exclusive(b"header\n").await.unwrap();
    assert!(matches!(
        store.create_exclusive(b"other\n").await,
        Err(StoreError::AlreadyExists)
    ));
    let tail = first.append_at(header, b"old").await.unwrap();
    let writer = store.takeover().await.unwrap();
    assert_eq!(
        first.read_committed().await.unwrap_err(),
        StoreError::Fenced
    );
    assert_eq!(
        first
            .truncate_at(tail, header.byte_len())
            .await
            .unwrap_err(),
        StoreError::Fenced
    );
    let repaired = writer.truncate_at(tail, header.byte_len()).await.unwrap();
    let replaced = writer.append_at(repaired, b"new").await.unwrap();
    assert_eq!(tail, header.after_append(3).unwrap());
    assert_eq!(repaired, tail.at_new_length(header.byte_len()).unwrap());
    assert_eq!(replaced, repaired.after_append(3).unwrap());
    assert_eq!(replaced.revision(), header.revision() + 3);
    assert_eq!(tail.byte_len(), replaced.byte_len());
    assert_ne!(tail, replaced);
    assert!(matches!(
        writer.truncate_at(tail, header.byte_len()).await,
        Err(StoreError::PositionMismatch { .. })
    ));
    assert_eq!(writer.read_committed().await.unwrap().bytes, b"header\nnew");
}

#[tokio::test]
async fn all_shutdown_callers_wait_for_release_and_queue_drain() {
    // 单线程执行器让两个 shutdown 及一个查询在 actor 下次被调度前确定入队。
    let store = MemoryLogStore::new();
    let runner = Runner::start(rules(), &store).await.unwrap();
    let handle = runner.handle();
    let mut seat = handle.watch(EAST).await.unwrap();
    let permit = handle.tx.reserve().await.unwrap();

    let mut first = Box::pin(handle.shutdown());
    let mut second = Box::pin(handle.shutdown());
    tokio::select! {
        biased;
        r = &mut first => panic!("early shutdown {r:?}"),
        () = std::future::ready(()) => {}
    }
    tokio::select! {
        biased;
        r = &mut second => panic!("early shutdown {r:?}"),
        () = std::future::ready(()) => {}
    }
    let (reply, read) = tokio::sync::oneshot::channel();
    handle.tx.try_send(Command::Current(reply)).unwrap();
    handle.tx.closed().await;
    assert_eq!(read.await.unwrap(), Err(RunnerError::Closed));
    assert!(seat.updates.recv().await.unwrap().is_none());

    // 即使已关闭 admissions，尚未释放的入队许可仍可交回一个命令。
    let mut late = Box::pin(handle.shutdown());
    for waiter in [&mut first, &mut second, &mut late] {
        assert!(timeout(Duration::from_millis(10), waiter).await.is_err());
    }
    let (reply, read) = tokio::sync::oneshot::channel();
    permit.send(Command::Current(reply));
    let (a, b, c) = tokio::join!(first, second, late);
    assert_eq!((a, b, c), (Ok(()), Ok(()), Ok(())));
    assert_eq!(read.await.unwrap(), Err(RunnerError::Closed));
    handle.shutdown().await.unwrap();
    runner.join().await.unwrap();
    // &S 也能接管，同一存储后端无须移动或克隆。
    Runner::recover(&store)
        .await
        .unwrap()
        .shutdown()
        .await
        .unwrap();
}

#[tokio::test]
async fn contradictory_cas_results_stop_on_the_first_attempt() {
    use super::durability::Journal;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Writer {
        record: CommittedLog,
        attempts: AtomicUsize,
    }
    impl Writer {
        fn mismatch(&self, expected: StorePosition) -> StoreError {
            self.attempts.fetch_add(1, Ordering::Relaxed);
            StoreError::PositionMismatch {
                expected,
                actual: StorePosition::new(77, 77),
            }
        }
    }
    impl LogWriter for Writer {
        async fn read_committed(&self) -> Result<CommittedLog, StoreError> {
            Ok(self.record.clone())
        }
        async fn append_at(
            &self,
            pos: StorePosition,
            _: &[u8],
        ) -> Result<StorePosition, StoreError> {
            Err(self.mismatch(pos))
        }
        async fn truncate_at(
            &self,
            pos: StorePosition,
            _: usize,
        ) -> Result<StorePosition, StoreError> {
            Err(self.mismatch(pos))
        }
    }
    let original = CommittedLog {
        position: StorePosition::new(3, 9),
        bytes: b"a\n{".to_vec(),
    };
    for truncate in [false, true] {
        let writer = Writer {
            record: original.clone(),
            attempts: AtomicUsize::new(0),
        };
        let mut journal = Journal {
            writer,
            position: original.position,
            attempts: 5,
        };
        let result = if truncate {
            journal.repair_tail(&original, 2).await
        } else {
            journal.append(b"x").await
        };
        assert!(matches!(result, Err(StoreError::Conflict(_))));
        assert_eq!(journal.writer.attempts.load(Ordering::Relaxed), 1);
        assert_eq!(journal.position, original.position);
    }
}

#[tokio::test]
async fn invalid_config_and_rules_do_not_create_a_record() {
    let store = MemoryLogStore::new();
    let invalid_config = RunnerConfig {
        subscriber_capacity: 0,
        ..config()
    };
    let expected = invalid_config.validate().unwrap_err();
    assert!(matches!(expected, RunnerError::InvalidConfig(_)));
    assert_eq!(
        Runner::start_with_config(rules(), &store, invalid_config)
            .await
            .unwrap_err(),
        expected
    );
    assert_eq!(
        Runner::recover_with_config(&store, invalid_config)
            .await
            .unwrap_err(),
        expected
    );
    let mut invalid = rules();
    invalid.settlement.honba = Some(crate::rules::HonbaRules {
        ron: 0,
        tsumo_per_payer: 100,
    });
    assert!(matches!(
        Runner::start(invalid, store.clone()).await,
        Err(RunnerError::InvalidRules(_))
    ));
    assert_eq!(store.snapshot().unwrap_err(), StoreError::NotFound);
}

fn arrange_sanma(hands: &[(Seat, &str)], draw: crate::core::Tile) -> Wall {
    let mut positions = [None; 108];
    let mut used = [false; 136];
    positions[39] = Some(draw.id());
    used[usize::from(draw.id())] = true;
    for &(seat, notation) in hands {
        let mut slots = (0..3)
            .flat_map(|batch| {
                let first = 12 * batch + 4 * seat.index();
                first..first + 4
            })
            .chain(std::iter::once(36 + seat.index()));
        let mut digits = Vec::new();
        for ch in notation.chars() {
            if let Some(n) = ch.to_digit(10) {
                digits.push(n as usize);
                continue;
            }
            let offset = match ch {
                'm' => 0,
                'p' => 9,
                's' => 18,
                'z' => 27,
                _ => unreachable!(),
            };
            for digit in digits.drain(..) {
                let base = (offset + digit - 1) * 4;
                let id = (base..base + 4).find(|&i| !used[i]).expect("unused copy");
                used[id] = true;
                positions[slots.next().unwrap()] = Some(id as u8);
            }
        }
        assert!(digits.is_empty() && slots.next().is_none());
    }
    let mut rest = GameMode::ThreePlayer
        .tile_set()
        .tiles()
        .map(|t| t.id())
        .filter(|&t| !used[usize::from(t)]);
    let ids: Vec<_> = positions
        .into_iter()
        .map(|p| p.unwrap_or_else(|| rest.next().unwrap()))
        .collect();
    serde_json::from_value(serde_json::json!({"tiles": ids, "front": 0, "back": 107})).unwrap()
}

#[tokio::test]
async fn sanma_runner_rejects_north_watch_and_recovers_kita_response() {
    let mut game_config = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Hanchan);
    game_config.starting_points = 1000;
    game_config.end.tobi = Tobi::BelowZero;
    let store = MemoryLogStore::new();
    let runner = Runner::start(game_config, store.clone()).await.unwrap();
    let h = runner.handle();

    assert_eq!(
        h.watch(NORTH).await.unwrap_err(),
        RunnerError::InvalidSeat(NORTH)
    );
    let mut south = h.watch(SOUTH).await.unwrap();
    let request = h.current_request().await.unwrap();
    assert_eq!(request.pending_options.mode(), GameMode::ThreePlayer);
    assert!(request.options(NORTH).is_none());

    let north_tile = TileType::NORTH.with_copy(3).unwrap();
    let wall = arrange_sanma(
        &[(EAST, "234p456s789s5566z"), (SOUTH, "19m19p19s123567z1m")],
        north_tile,
    );
    send_wall(&h, wall).await;
    let kita = choice(&h, EAST, Choice::Action(Action::Kita(north_tile))).await;
    assert_eq!(kita.status, SubmitStatus::Accepted);
    let NextStep::Choose { pending, .. } = kita.next else {
        panic!("expected rob-kita window")
    };
    assert_eq!(pending, SeatMap::from([false, true, false]));

    let update = south.updates.recv().await.unwrap().unwrap();
    assert!(update.cursor.raw() >= 1);
    let second = south.updates.recv().await.unwrap().unwrap();
    assert!(matches!(second.prompt, Some(SeatPrompt {
        options: SeatOptions::Responses(ref r), ..
    }) if r.contains(&Response::Ron)));

    runner.shutdown().await.unwrap();
    let recovered = Runner::recover(store.clone()).await.unwrap();
    let h = recovered.handle();
    assert_eq!(
        h.watch(NORTH).await.unwrap_err(),
        RunnerError::InvalidSeat(NORTH)
    );
    let req = h.current_request().await.unwrap();
    assert!(
        matches!(req.options(SOUTH), Some(SeatOptions::Responses(r)) if r.contains(&Response::Ron))
    );

    let end = choice(&h, SOUTH, Choice::Response(Response::Ron)).await;
    assert_eq!(end.next, NextStep::Finished);
    let saved = record(&store);
    saved.validate_complete().unwrap();
    assert_eq!(
        h.watch(SOUTH).await.unwrap().observation,
        saved.seat_observation(SOUTH).unwrap()
    );
    recovered.shutdown().await.unwrap();
}

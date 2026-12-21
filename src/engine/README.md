# `riichi_mahjong::engine` Design

`engine` is a synchronous, deterministic game state machine supporting both 4-player (`GameMode::FourPlayer`) and 3-player (`GameMode::ThreePlayer`, including kita and robbing kita) Riichi Mahjong. Given the same initial configuration, walls, and message sequence, it produces identical states, adjudications, and ordered state changes. After each submission, the engine automatically advances until it is waiting for a wall, waiting for an active player's action, waiting for responses that can still affect adjudication, or finished with the match.

`core` provides modes, tiles, and player choices; `algorithm` provides theoretical tile efficiency and winning-hand evaluation; and `rules` provides the complete `GameConfig`. `runner` receives messages asynchronously and submits them serially, while `record` persists received messages, processing results, and state changes.

## 1. State Hierarchy

```rust
struct GameState {
    config: GameConfig,
    points: SeatMap<i32>,
    riichi_sticks: RiichiSticks,
    next_window_id: WindowId,
    stage: GameStage,
}

enum GameStage {
    InRound(RoundState),
    Finished(GameResult),
}

struct RoundState {
    round_wind: TileType,
    kyoku: u8,
    honba: u16,
    play: RoundPlay,
}

enum RoundPlay {
    AwaitWall,
    Playing {
        wall: Wall,
        players: SeatMap<PlayerState>,
        revealed_indicator_count: u8,
        phase: Phase,
    },
}

struct PlayerState {
    hand: Hand,
    melds: Melds,
    discards: Discards,
    kita: KitaTiles,
    riichi: RiichiState,
    furiten: FuritenState,
    suukantsu_pao: Option<Seat>,
}
```

- `points` is stored per mode in `SeatMap<i32>`, initialized at match start to `SeatMap::filled(config.mode, config.starting_points)`. Match length is read from `config.length` (`GameLength::Tonpuu` for East-only / `GameLength::Hanchan` for East-South). `riichi_sticks` uses the strongly typed `RiichiSticks(u16)` wrapper storing the stick count (1,000 points per stick, providing `sticks()`, infallible `points(self) -> u32`, `from_points()`, `checked_add()`, etc.), preventing stick-count vs. point-value confusion at the type level.
- `kyoku` ranges over `1..=4` in 4-player mode and `1..=3` in 3-player mode. `dealer(mode)` returns the corresponding seat for the mode. On a dealer repeat (renchan), `kyoku` stays unchanged. Each player's seat wind for the round is derived from their fixed seat and the current dealer.
- The first round starts at East 1, 0 honba, and 0 riichi sticks. When a round settles, the engine immediately constructs the next round's `RoundState` with its `round_wind`, `kyoku`, and `honba`, and pauses in `AwaitWall`. When `config.settlement.honba == None`, `honba` remains zero throughout the match.
- `revealed_indicator_count` is the number of omote dora indicators currently revealed on the table. Indicator tiles are read from `Wall`; after `Start` reveals the initial indicator, the count is `1`.
- `hand` stores the sorted concealed hand. The physical tile drawn on the current turn is held by the active phase until resolved by discard, kan, kita, or tsumo.
- First-turn eligibility is derived from established `Melds`, all players' `KitaTiles`, `Discards`, and the current phase (any established kita interrupts the opening first turn and all active ippatsu). Total declared kans are counted from `Melds`. Daisangen and Daisuushii pao liability is determined from ordered melds, `from`, and `config.settlement.pao.prior_sets`; kakan preserves the original pon's source and slot.
- When `suukantsu_minkan` is enabled, `suukantsu_pao` is written only if the player's fourth established kan is specifically a minkan fed by another seat. Calling a third kan as a minkan and later self-upgrading a fourth kan via kakan does not create this liability. Ordinary minkan-rinshan pao liability is carried only on that single replacement-draw phase.
- `RoundState` requires no separate first-turn-interrupted flag, pending kan-dora queue, or global pao table.

## 2. Riichi and Furiten

```rust
enum RiichiKind { Normal, Double }

enum RiichiState {
    None,
    Active {
        kind: RiichiKind,
        ippatsu: bool,
        declaration: usize,
    },
}

struct FuritenState {
    riichi: bool,
    discard: bool,
    temporary: bool,
}
```

Double riichi eligibility is determined **before** writing the declaration tile into `Discards`. While awaiting responses to the discard, that eligibility lives in `pending_riichi`. Once riichi is established, `declaration` points to the discard index of the player's actual declaration tile and keeps that index even if the tile is called.

`RiichiState::Active.ippatsu` indicates whether the player **currently qualifies for ippatsu**. Upon riichi acceptance it is initialized from `config.agari.ippatsu`. Active ippatsu expires on the player's own next discard and is also broken by any established chi, pon, kan, or kita in the interim. A kan or kita that is merely declared and robbed does not prematurely break ippatsu. Only a `true -> false` transition emits `IppatsuEnded`. In matches with ippatsu disabled, the flag remains `false`, never shows active ippatsu, and never emits `IppatsuEnded`.

All three furiten flags can be set simultaneously. If any flag is `true`, ron is forbidden while tsumo remains allowed.

| Flag | Set and clear conditions |
|---|---|
| `riichi` | Set after riichi is established whenever the player passes up a legal winning opportunity in favor of another action or response—covering declining tsumo (including declaring kita instead when drawing North under riichi), normal ron, legal chankan, and robbing kita. Permanent for the remainder of the round. |
| `discard` | `true` whenever current waits intersect any of the player's own discards, including discards called by opponents (kita tiles do not enter discards and do not cause discard furiten). Recomputed after each own discard using the updated hand and river. After an established kan or kita, recomputed from the updated concealed hand before drawing rinshan. After a chi or pon, updated on the forced post-call discard. |
| `temporary` | Set upon closing a response window if another player's discard, kakan, robbable ankan (Kokushi tenpai when `kokushi_rob_ankan` is enabled), or kita matched the seat's waits at window open (`facts.matches_wait == true`) and the seat did not choose `Ron`—including when lacking yaku or already furiten. Unrobbable ankans have `matches_wait == false` and do not trigger temporary furiten. Cleared on the seat's next discard under `OwnDiscard`, or on the seat's next draw or established call under `OwnDrawOrCall`. |

The discarder and other seats update their flags independently. A seat that chose `Ron` but did not win due to adjudication is not considered to have passed a win.

## 3. Phases and Windows

```rust
enum Phase {
    Start,
    Draw { seat: Seat, rinshan: bool, rinshan_pao: Option<Seat> },
    Action(ActionPhase),
    Response(ResponsePhase),
    End { reason: EndReason, result: EndResult },
}

struct ActionPhase {
    turn: ActionTurn,
    window: ActionWindow,
}

enum ActionTurn {
    AfterDraw { drawn_tile: Tile, rinshan: bool, rinshan_pao: Option<Seat> },
    AfterCall { forbidden: Vec<TileType> },
}

struct ActionWindow {
    window_id: WindowId,
    seat: Seat,
    options: Vec<Action>,
}

struct ResponsePhase {
    source: ResponseSource,
    window: ResponseWindow,
}

enum ResponseSource {
    Discard {
        seat: Seat,
        discard_index: usize,
        origin: DiscardOrigin,
        pending_riichi: Option<RiichiKind>,
    },
    Kan {
        seat: Seat,
        drawn_tile: Tile,
        rinshan: bool,
        proposal: KanProposal,
    },
    Kita {
        seat: Seat,
        drawn_tile: Tile,
        rinshan: bool,
        tile: Tile,
    },
}

enum DiscardOrigin {
    AfterDraw { rinshan: bool },
    AfterCall,
}

enum KanProposal {
    Ankan { tiles: [Tile; 4], offered: Tile },
    Kakan {
        tile: Tile,
        meld_index: usize,
        pon_tiles: [Tile; 2],
        pon_called: Tile,
    },
}

struct ResponseWindow {
    window_id: WindowId,
    slots: SeatMap<ResponseSlot>,
    facts: SeatMap<ResponseFacts>,
}

enum ResponseSlot {
    Ineligible,
    Pending { options: Vec<Response> },
    Locked(Response),
}

struct ResponseFacts {
    matches_wait: bool,
    could_ron: bool,
}
```

`core::Action` and `core::Response` are the choices submitted by players. The phase stores the context of the current decision, and the window stores the exact choices legal for that decision. The complete physical option list generated at window open is shared by submission validation and reconnect queries. For UIs or stateless AIs, `deduplicate_actions`, `deduplicate_responses`, and `ActionWindow::deduplicated_options` collapse semantically equivalent physical copies while preserving red-dora and tsumogiri/tedashi distinctions.

- `AfterDraw.drawn_tile` is the physical tile drawn on the current turn. `rinshan_pao` is `Some(from)` only when `minkan_rinshan` is enabled and this rinshan draw comes directly from a minkan fed by `from`; discarding or declaring another kan ends that single-draw liability. `AfterCall` allows only discards, and `forbidden` applies strictly to that post-call discard.
- Discard responses locate the source tile via `seat + discard_index`. In a robbing-kan response, `drawn_tile` is still the tile drawn on the current turn and may differ from `Kakan.tile`, while `meld_index` points to the original pon. `Ankan.offered` is the canonically selected physical tile among the four used for chankan evaluation and recording.
- Only seats with at least one substantive legal choice enter `Pending`, with `Pass` included among their options. The acting seat and any seat that could only pass are `Ineligible`. `facts` stores per-seat facts captured at window open: `matches_wait` indicates a shape match and `could_ron` indicates legal ron eligibility (these can differ when lacking yaku or under furiten).
- A seat's first legal response transitions its slot to `Locked` and cannot be withdrawn. After each lock, the engine checks whether remaining pending options can still alter adjudication or subsequent state. If the outcome is decided, the window closes immediately; otherwise it waits only for the remaining pending seats. Neither ineligible seats nor early-closed windows fabricate synthetic `Pass` responses.

## 4. External Driver Interface

```rust
struct WindowId(u64);

enum GameMessage {
    Wall { window_id: WindowId, wall: Wall },
    Choose { window_id: WindowId, seat: Seat, choice: Choice },
}

enum Choice {
    Action(core::Action),
    Response(core::Response),
}

enum NextStep {
    AwaitWall { window_id: WindowId },
    Choose { window_id: WindowId, pending: SeatMap<bool> },
    Finished,
}

enum ChoiceOptions<'a> {
    Actions(&'a [core::Action]),
    Responses(&'a [core::Response]),
}

enum SubmitStatus {
    Rejected(RejectReason),
    Locked,
    Accepted,
}

struct StepResult {
    status: SubmitStatus,
    changes: Vec<GameChange>,
    next: NextStep,
}
```

- `submit(message) -> StepResult` processes one message. Wrong window ID, seat, choice kind, or illegal choice returns `Rejected(RejectReason)`, preserving the active window and any already-locked responses. A legal response that locks while other seats still need to respond returns `Locked`. When the active request completes, the engine runs its internal `advance_one()` loop through automatic phases and returns `Accepted` with ordered `changes`.
- Both `Locked` and `Accepted` mean the message was applied. Even when the final response immediately advances the window, it still emits `ResponseLocked`, while the submission status is `Accepted`.
- `next() -> NextStep` and `StepResult.next` expose the same waiting view. `options(window_id, seat) -> Option<ChoiceOptions<'_>>` returns legal options only for seats still pending in the active window. The complete `pending` map is provided for a trusted control plane to dispatch prompts.
- Every wall wait, action window, and response window allocates a unique ID from `next_window_id` via `pub(crate) fn GameState::allocate_window_id`, never reused within a match. An ID is allocated when entering `AwaitWall`, and while paused there the wait corresponds to the most recently allocated ID. Queries, reconnects, and waiting for remaining seats in the same window never allocate a new ID.
- `engine` produces only the changes for the current submission and does not store full match history. `runner` and `record` persist received messages, processing statuses, and emitted changes.

## 5. Round Lifecycle

### 5.1 Opening, Draws, and Actions

1. At match start or after the previous round settles, the engine pauses in `AwaitWall`. Upon receiving a matching wall it enters `Start`, deals 13 tiles to each active seat, reveals the initial omote dora indicator, emits `RoundStarted` with the opening snapshot, and enters `Draw { seat: dealer(), rinshan: false, rinshan_pao: None }`.
2. On a normal draw, if the live wall is empty, the round settles as an exhaustive draw. The engine automatically checks tenpai using `algorithm::waits` combined with `rules.play.tenpai_tiles`, and checks Nagashi Mangan under `rules.settlement.nagashi_mangan`. The final discard always completes response adjudication before checking whether the next normal draw can occur.
3. After drawing a tile, the engine enters `Action(AfterDraw)`. Under `FuritenEnd::OwnDrawOrCall`, the seat's temporary furiten clears on this draw (or upon establishing a chi, pon, or minkan). For a rinshan draw under `KanDora::AfterRinshan`, the kan's indicator is revealed (`DoraIndicatorRevealed`) after drawing and before opening `Action(AfterDraw)`. The wall deals the dealer's 14th tile in normal order; under `DealerOpening::FourteenTiles`, seat snapshots include it in the dealer's opening hand, the first discard is marked `Tedashi`, and Tenhou picks the highest-scoring tile across all 14 opening tiles. Tenhou/Chiihou timing is determined from dealer status, `!rinshan`, no established melds or kitas across the table, and an empty own discard river.
4. `Tsumo` evaluates the win on the current `drawn_tile`; whether a rinshan tsumo reveals a pending kan dora indicator first is governed by `rules.play.kan_dora`. `KyuushuKyuuhai` triggers a Nine Terminals abortive draw. Both generate `reason + result` while full context is still present and enter `End`.
5. For `Discard` or `Riichi`, riichi eligibility is checked before committing the discard (offered only to genuinely tenpai seats meeting `rules.play.riichi`, with the 1,000-point deposit deferred until response adjudication succeeds). Any due delayed kan dora indicator is flipped first (`DoraIndicatorRevealed`), followed by `RiichiDeclared` if declaring riichi, and finally the discard itself (`TileDiscarded`, recording tsumogiri/tedashi, recomputing discard furiten, and clearing temporary furiten under `FuritenEnd::OwnDiscard`). This canonical order simultaneously satisfies Tenhou/Mahjong Soul semantics (where dealing in on a rinshan discard scores the newly flipped kan dora) and MJAI / `libriichi` event streams without downstream lookahead reordering.
6. `Ankan` and `Kakan` leave the current hand, original pon, and proposed kan intact and enter `Response(Kan)`. `Kita` (in 3-player mode when `config.agari.kita` is enabled; any held or drawn North tile before riichi, only the just-drawn North tile after riichi, requiring both live and rinshan tiles remaining) enters `Response(Kita)`. If a previous kan is configured to reveal its indicator before the next kan declaration, both actions reveal that due indicator first. After a chi or pon, `Action(AfterCall)` skips drawing, restricts discards according to `forbidden`, and then enters discard response adjudication (chi is forbidden in 3-player mode).

### 5.2 Discard Response Resolution Order

1. **Ron and Triple Ron abortive draw.** If `triple_ron` is enabled and three seats submit legal `Ron`, the round aborts with `TripleRon`. Otherwise actual winners are determined according to `rules.play.ron`. If one pending seat could still turn a double ron into a Triple Ron abortive draw, the window must stay open. A pending riichi does not take effect; its declaration tile stays in the river and no stick is deposited.
2. **Four Wind Discards and Four Kans abortive draws.** When `four_wind_discards` is enabled and the uninterrupted opening turn sees all four seats discard the same wind tile with no ron on the fourth discard, the round aborts with `FourWindDiscards` (even if the fourth discard declared riichi, no stick is collected). When `four_kans` is enabled and multiple players have established a combined fourth kan, a rinshan tsumo settles normally as tsumo and a ron on the rinshan discard settles normally as ron; only if that discard goes unclaimed for ron does the round abort, skipping chi, pon, and minkan. Four kans by a single player continue normally. A fifth kan across the table is always forbidden.
3. **Establish pending riichi.** Writes `RiichiState::Active { kind, ippatsu: rules.agari.ippatsu, declaration }`, deducts 1,000 points from the declarer, and increments `riichi_sticks` by 1 stick (1,000 points). If `four_riichi` is enabled and triggered, the fourth stick has already been paid.
4. **Update furiten and ippatsu.** Applies missed-win furiten from the window facts and submitted responses. Previously active ippatsu expires on the seat's next discard; a riichi just established on this discard does not immediately lose its own ippatsu.
5. **Execute the winning call.** An established chi or pon writes to `Melds` and updates the source discard's `called_by`, breaks all active ippatsu, emits `ChiPonEstablished`, and enters the caller's `Action(AfterCall)`. An established minkan similarly records the meld and source, records `suukantsu_pao` if applicable, emits `KanEstablished`, handles indicator reveal per rules, and enters `Draw { rinshan: true, rinshan_pao, .. }`. Competition between minkan and ron is resolved within the same discard response window.
6. **No win or call.** Advances to the next seat's normal `Draw` with `rinshan = false` and `rinshan_pao = None`.

### 5.3 Robbing Kan, Robbing Kita, and Dora Indicator Reveals

Robbing kakan, Kokushi robbing ankan (when `config.agari.kokushi_rob_ankan` is enabled), and 3-player robbing kita (`AgariMethod::RobKita`, which does not score Chankan, preserves ippatsu, and allows double ron) all reuse the response window. If a ron or Triple Ron abortive draw occurs, the proposed kan or kita does not take effect: the original hand and pon remain intact, no indicator is revealed, no rinshan tile is drawn, and Four Kans is not triggered. If nobody robs, missed-win furiten is processed first, then the ankan/kakan/kita is committed, active ippatsu is broken, the actor's discard furiten is recomputed, indicators are revealed per rules (kita itself does not reveal a kan dora indicator, only flipping any previously deferred kan indicator due under `BeforeNextRinshan`), and the engine enters a rinshan draw. Three-player settlement uses tsumo-loss (tsumo-zon) by default (with North absent, a dealer tsumo collects `2 * base` from each opponent, and a non-dealer tsumo collects `2 * base` from the dealer and `base` from the other non-dealer). Honba payments are computed separately for ron and tsumo using the decoupled `HonbaRules { ron, tsumo_per_payer }` in `config.settlement.honba` (with constants such as `STANDARD_FOUR_PLAYER`, `STANDARD_THREE_PLAYER`, `THREE_PLAYER_RON_300_TSUMO_100`, and `THREE_PLAYER_1000`).

See [rules/README.md](../rules/README.md) Section 5.2 for all `KanDora` modes. Every additional omote indicator revealed emits `DoraIndicatorRevealed`.

| Mode | Kan establishment and rinshan draw | Post-rinshan discard or tsumo |
|---|---|---|
| `Disabled` | Only the initial omote indicator is used for the entire round. | No kan dora added. |
| `BeforeRinshan` | All kans flip before drawing the rinshan tile. | New indicator is already active. |
| `AfterRinshan` | All kans draw rinshan first, then flip before opening action options. | New indicator is already active. |
| `DelayedOpen` | Ankan flips immediately. Minkan and kakan defer; on consecutive kans, the previous kan flips at `BeforeNextDeclaration` or `BeforeNextRinshan`. | A post-rinshan discard flips before opening the response window; a direct rinshan tsumo flips before scoring only if `reveal_on_tsumo` is `true`. |

When kan dora is enabled and `K` kans have been established, `1 + K - revealed_indicator_count` indicators remain pending. The count is derived from established melds and the counter, while the active phase determines which indicator is due. If a later kan is robbed, any indicator already legally revealed for an earlier kan is unaffected. Under `Disabled`, `revealed_indicator_count` always remains `1` regardless of kan count.

## 6. End Reasons and Settlement Ledger

```rust
enum EndReason {
    Tsumo { winner: Seat },
    Ron { winners: Vec<Seat>, source_seat: Seat },
    ExhaustiveDraw { tenpai: SeatMap<bool>, nagashi_mangan: SeatMap<bool> },
    AbortiveDraw(AbortReason),
}

enum AbortReason {
    KyuushuKyuuhai { seat: Seat },
    FourWindDiscards,
    FourRiichi,
    FourKans,
    TripleRon { claimants: [Seat; 3] },
}

struct EndResult {
    agari: Option<AgariDetails>,
    revealed_hands: SeatMap<Option<Hand>>,
    transfers: Vec<PointTransfer>,
    points_after: SeatMap<i32>,
    riichi_sticks_after: RiichiSticks,
    continuation: RoundContinuation,
}
```

`EndReason` records the adjudication outcome. `Ron.source_seat` is the seat supplying the winning tile—the discarder on a regular ron, or the declaring seat on a robbed kan or robbed kita. Winners are ordered by turn order starting after `source_seat`. `TripleRon.claimants` lists the three claiming seats. On an exhaustive draw, `tenpai` and `nagashi_mangan` record each seat's tenpai status and Nagashi Mangan qualification (Nagashi Mangan allows the player to have melds, requiring that all of their own discards are terminals/honors and none were called by another seat).

`EndResult` is a self-contained settlement ledger. `revealed_hands` explicitly records hands that must be revealed at round end (tsumo/ron winners, tenpai players on an exhaustive draw, the 14-tile opening hand of a Kyuushu Kyuuhai declarer, all players on Four Riichi, and the three claimants on Triple Ron; Four Wind Discards and Four Kans keep concealed hands hidden), and `query::visible_tiles` includes these hands at round end. On a win, `agari` is `Some(AgariDetails)`, storing the physical winning tile, source, each winner's `AgariInfo`, pao liabilities, and the actually revealed `ura_indicators: Vec<Tile>`. Multi-ron winners share the same winning tile and revealed ura-indicator list, each scored independently according to eligibility. On draws, `agari` is `None`. `PointTransfer` records every point payment and riichi-stick movement (`PointAccount::Seat(Seat)` / `PointAccount::RiichiSticks`, `TransferReason::RiichiSticks`, etc.) in a single unified ledger.

Before leaving `Action` or `Response`, the engine computes `reason + result` while the physical tile, rinshan flag, minkan feeder seat, or kan proposal is still live. The engine reads `AgariInfo::base_points()` and applies dealer/non-dealer multipliers, 100-point rounding, honba, riichi sticks (configured via `multi_ron_riichi_sticks` / `MultiRonRiichiSticks` and `final_riichi_sticks` / `FinalRiichiSticks` / `RiichiStickSplit`), multi-ron distribution, and pao liability. Already-established riichi sticks are reflected in the pre-settlement balances and are not deducted twice.

`Phase::End { reason, result }` atomically writes `GameState.points` and `GameState.riichi_sticks` and emits `RoundEnded`. Based on `result.continuation`, it either enters `GameStage::Finished` (holding `GameResult` with `unallocated_riichi_sticks`) and emits `GameEnded`, or creates the next round's `RoundState { round_wind, kyoku, honba, play: RoundPlay::AwaitWall }` and emits `RoundReady`.

## 7. Internal Submodules

| Submodule | Responsibility |
|---|---|
| `state` | Match, round, player, and phase state types (`GameState`, `RiichiSticks`, etc.) plus derived accessors such as `dealer()`. |
| `flow` | `submit`, `advance_one`, phase transitions, dora-reveal timing, and furiten/ippatsu updates. |
| `window` | Window ID allocation (`pub(crate) GameState::allocate_window_id`), window construction, response locking, early-close checks, and adjudication. |
| `legality` | Combines the shared `LegalityTable`, rules, and theoretical hand analysis to generate legal choices, handling furiten, kuikae, riichi, mode-aware `TileSet` tenpai checks, kan/kita legality, and semantic deduplication (`deduplicate_actions` / `deduplicate_responses`). |
| `settlement` | Builds `EndReason` and `EndResult` (including `revealed_hands`), computes payments and riichi-stick payouts, and determines round continuation or match end. |
| `query` | Waiting and option views (`next_step`, `try_next_step`, `options`), plus observer-scoped `visible_tiles` and `remaining_invisible`. |
| `tracker` | Wall-less event-driven `EventTracker`, consuming `GameChange`, `SeatVisibleChange` (with the `record` feature), and `record::Event` (with the `record` feature), providing client/AI state tracking (`riichi_sticks()`, `points()`, etc.), tile-count conservation validation (`<= 4` copies per type), shanten/wait queries, `remaining_invisible`, and legal-action queries. |
| `change` | Ordered `GameChange` diffs emitted per submission; see [record/README.md](../record/README.md) Section 3 for the full definition. |

`query` deduplicates physical `Tile`s visible to the observing seat before aggregating counts by `TileType` (for `remaining_invisible`). A called discard appears in both the discard river and the caller's melds, yet is deducted only once. Opponents' concealed hands and unrevealed indicators are excluded from an observer's visible tile counts.

## 8. Tracking observed games

Use `EventTracker::new(config)` for a full replay or `EventTracker::for_seat(config, seat)` for one observer. Apply the changes in order and query after each batch. Native changes, single-seat projections and typed observations share the transitions in [tracker/apply.rs](tracker/apply.rs). The [observation adapter](tracker/observed.rs) resolves physical copies, handles a dealer starting with fourteen tiles, and infers missed wins from subsequent draws or calls. Native and projected feeds carry explicit furiten changes.

Both drivers use `LegalityTable`, `SeatHandView` and `Offer` for action and response generation. The engine can preview indicators from the wall. The tracker can use only revealed indicators. Pending kan and kita declarations count as visible during the robbing window.

The tracker keeps a four-bit mask for each tile type in its physical tile pool. Each bit corresponds to one observed copy. A copy remains known when it moves from a hand to the river or a meld. Hidden draws never enter the pool. A new round resets the masks, and a rejected event restores the previous masks. `visible_counts()` reads the 34 masks directly, while `remaining_invisible(kind)` reads only the requested mask.

`legal_responses(seat)` returns the rule-level options, including after a lock. To decide whether a client can still respond, match `response_status(seat)` against `TrackedResponse`.

| Variant | Meaning |
|---|---|
| `NotApplicable` | No offer, inactive seat or the seat made the offer. |
| `Unknown` | The observer cannot see the responding hand. |
| `Ineligible` | The hand is known and has no legal response. |
| `Pending(options)` | The seat has choices and no lock has been observed. |
| `Locked { window_id, response }` | The seat has already submitted its response. |

Only native and projected events report locks. A single-seat tracker retains only its own lock. MJAI does not supply private window state. The authoritative window ID and submission status come from the engine or seat observation.

## Player views

Both `Engine::view_for` and `EventTracker::view_for` return [PlayerView](view.rs). The view owns public information and the selected seat’s private information. A seat-scoped tracker rejects a different observer. Treat `LegalOptions::Unknown` as insufficient evidence. Submit only against a live engine or runner window.

`PlayerView::remaining_invisible()` counts unseen copies by tile type from the snapshot alone. It includes known partial tiles in the visible set and counts each physical copy once across discards, melds, kita, pending declarations and dora indicators. It returns `None` outside a round. The unseen pool includes hidden hands and the unrevealed dead wall.

On the observer's action turn, `view.discard_analysis()` includes any separate draw and returns `None` if the hand is unknown. It analyzes hand shape for each held type. The [seat example](../../README.md#ukeire-from-a-players-seat) restricts the candidates to the legal discards in `view.options`.

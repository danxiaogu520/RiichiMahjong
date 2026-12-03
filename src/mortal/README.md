# `riichi_mahjong::mortal` Design and Usage

> **Cargo feature:** Requires the `mortal` feature (enables `runner`, `mjai`, and `tokio` with `process`, `io-util`, and `time`).

`mortal` bridges `riichi_mahjong::engine::Engine` and `riichi_mahjong::runner::RunnerHandle` to an official Mortal (`Equim-chan/Mortal`) subprocess or any custom `MortalBackend` over the standard MJAI JSONL protocol. Four-player mode (`GameMode::FourPlayer`) only; 3-player mode explicitly returns `MortalError::UnsupportedMode`.

## Core Components

| Type / Function | Responsibility |
|---|---|
| `MortalBackend` | Unified async backend trait: `send(event, can_act) -> Result<Option<MortalReply>, MortalError>`. |
| `MortalProcess` / `MortalProcessConfig` | Spawns and manages official `python mortal.py <seat_id>` (or any compatible MJAI stdio process), supporting both `ReplyMode::OnPrompt` (default, `MORTAL_REVIEW_MODE=0`) and `ReplyMode::EveryEvent` (`MORTAL_REVIEW_MODE=1` or 1:1 line-reply bots), with configurable reply timeouts and stderr capture. |
| `MortalSeat<B>` | Single-seat adapter that projects `SeatVisibleChange` into a Mortal-compatible MJAI stream and strictly maps returned actions onto the current window's legal `Choice`. |
| `review_mjai_events` | Feeds a seat-filtered external MJAI stream into Mortal review mode, collecting every step's reply and `Metadata` (`q_values`, `mask_bits`, `shanten`, etc.). |
| `record_seat_to_mjai` / `action_to_mjai` / `response_to_mjai` | Bidirectional mapping between native `GameRecord` / `Action` / `Response` and MJAI events (paired with `choice_from_mjai_action`, `choice_from_mjai_response`, and `choice_from_mjai_riichi_discard`). |

## Protocol Alignment Details

1. **Riichi stick units**: The engine uses strongly typed `RiichiSticks` (`u16` stick count) natively (`SeatVisibleChange::RoundStarted { riichi_sticks, .. }`), so the MJAI wire field `start_kyoku.kyotaku` reads `riichi_sticks.sticks()` directly without point-division conversion.
2. **Two-step riichi**: When Mortal chooses riichi, it first replies with `reach`. The adapter immediately sends `reach` back to Mortal to obtain the second-step `dahai`, merges both into a single engine `Action::Riichi(tile)`, and automatically skips the duplicate `reach` echoed in the engine's subsequent change batch.
3. **Canonical event ordering and complete kakan metadata**: On discard, the engine emits `DoraIndicatorRevealed` -> `RiichiDeclared` -> `TileDiscarded` directly, and `KanProposal::Kakan` / `SeatKan::Kakan` already include the original pon tiles (`pon_tiles`, `pon_called`). The projection layer requires neither a shadow `pons` table nor lookahead reordering, aligning directly with `libriichi`.
4. **Physical tiles, red dora, and tsumogiri/tedashi**: `choice_from_mjai_action` / `choice_from_mjai_response` / `choice_from_mjai_riichi_discard` inspect `AgariRules.aka_dora: AkaDora` to distinguish red dora from regular tiles accurately, and use `tsumogiri` when multiple copies of the same tile type exist to match either the drawn tile or a concealed hand tile.
5. **Deadlock prevention on non-prompt events**: State-synchronization events sent with `can_act == false` carry `"can_act": false` (in `ReplyMode::OnPrompt`) so `mortal.py` does not emit unexpected lines and desynchronize stdio framing.
6. **Mid-round attachment and reconnection**: When `MortalSeat::drive_runner` attaches mid-round (`SeatStage::Playing`), it first replays `SeatWatch.round_history` in order to catch the backend up to the current turn (including prior riichi, melds, kan dora, and any active prompt) before seamlessly switching to the live update stream, supporting mid-match takeover and continuation after `Runner::recover`.

## Example: Connecting Official `mortal.py`

```rust,ignore
use riichi_mahjong::core::{GameMode, Seat};
use riichi_mahjong::mortal::{MortalProcess, MortalProcessConfig, MortalSeat};
use riichi_mahjong::rules::{GameConfig, GameLength};

let config = GameConfig::tenhou(GameMode::FourPlayer, GameLength::Hanchan);
let proc_cfg = MortalProcessConfig::python_script("python", "mortal/mortal.py")
    .current_dir("/path/to/Mortal/mortal")
    .mortal_cfg("/path/to/Mortal/mortal/config.toml");

let backend = MortalProcess::spawn(&proc_cfg, Seat::EAST).await?;
let bot = MortalSeat::new(Seat::EAST, &config, backend).await?;
bot.drive_runner(runner_handle).await?;
```

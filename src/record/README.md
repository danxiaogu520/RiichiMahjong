# `riichi_mahjong::record`

A `Record` holds the facts of a game, including an ongoing or incomplete game. All sources use the same structure and the same `Event` type. Enable `record` (default) for timelines and [engine logs](../trace/README.md). Enable `import` for external formats.

## Creating a record

| Input | Entry point |
|---|---|
| External log | `import::parse(bytes)?` |
| Native engine log or archive | `log.to_record()?` |
| Single-seat live updates | `Record::from_visible_changes(config, seat, changes)?` or `Record::for_seat(config, seat)?` followed by `push_visible(change)?` |
| Existing timeline | `record.project(seat)?` |

The timeline owns one ordered `events` vector. `rounds()` returns borrowed `RoundRecord` views of that vector, indexed in chronological order including dealer repeats. `settlements` and `walls` use the same zero-based indices. `result` holds a full engine result when available. Player metadata can contain reported final scores even when a complete result is unavailable.

`progress()` follows explicit events. End of input can occur anywhere. `view_at(count, seat)` replays exactly the first `count` events through `EventTracker`. `view_for(seat)` uses the current end. Both return `PlayerView`. For continuous playback, feed each `Event` to `EventTracker::apply_observation` once.

Both playback paths expose the settled board with `VisibleTurn::End` until a `RoundEnded` or `GameEnded` marker clears `PlayerView::round`. The tracker keeps the last board in `EventTracker::round()` for inspection. At game end, `Record::view_at` also applies any exact final result stored outside the event stream.

A `TileFace` can carry a known physical copy. Missing copy numbers remain unknown, and a tracker can assign local handles. Unknown draws and unknown hand slots use `None`. Wall evidence retains source positions and opaque hints.

## Privacy

`project(seat)` removes wall evidence, other players’ private hands, draws, furiten and response submissions. A restricted record rejects attempts to change the observer. Even a restricted record can contain later events and reported final scores. Pass only the current `PlayerView` to a bot.

## Audit and persistence

`audit(None)` uses the stored rules. Pass `Some(config)` to override them, especially when `inferred_rules` is true. All conclusions apply to the selected rules. The audit API works without `import`.

`audit` returns a report if the tracker can replay the events. Inspect `ReplayAudit::verification_status()` to distinguish three outcomes.

| Status | Meaning | `audit_strict` | `audit_verified` |
| --- | --- | --- | --- |
| `Invalid` | A timeline conflict, legality warning or confirmed result discrepancy, even if other checks lack evidence | Error | `VerificationError::Invalid` containing the first error and the report |
| `Inconclusive` | No confirmed discrepancy, but evidence is incomplete | Success | `VerificationError::Inconclusive` containing the report |
| `Verified` | All five checks below pass under the selected configuration | Success | Success |

An event stream that cannot be replayed causes an error before a report is available. `is_strictly_legal()` means `!has_discrepancies()`. Only `Verified` makes `is_fully_verified()` true.

### Handling errors

In 0.3, handle the errors relevant to your application and keep a fallback
arm for future variants. `RecordError::AtEvent` includes a zero-based round
and an event index within that round. `Tracker`, `AtEvent` and `Log` retain
the original error through `std::error::Error::source`.

```rust
use riichi_mahjong::record::{Record, RecordError, VerificationError};

fn verify(record: &Record) -> Result<(), VerificationError> {
    match record.audit_verified(None) {
        Ok(_) => Ok(()),
        Err(failure) => {
            match &failure {
                VerificationError::Audit(RecordError::AtEvent {
                    round_index, event_index, source,
                }) => eprintln!("round {round_index}, event {event_index}: {source}"),
                VerificationError::Invalid { error, .. } => eprintln!("{error}"),
                _ => eprintln!("{failure}"),
            }
            // Both Invalid and Inconclusive retain the complete audit.
            if let Some(report) = failure.report() {
                eprintln!("{} warnings", report.warnings().count());
            }
            Err(failure)
        }
    }
}
```

### Full verification requirements

1. **Match boundaries and opening hands.** The match starts at East 1 with East dealing, the configured starting points for every player, zero honba and no riichi sticks. Each round needs a `RoundEnded` marker and the match needs a final `GameEnded`. Every player needs 13 known starting tiles, including players who never act. The dealer can start with 14 when the opening draw is included. Missing hands, hidden slots and hidden draws leave gaps. An incorrect nonzero hand size is a conflict.
2. **Event order.** `audit.timeline` checks turns, riichi sequencing, settlement boundaries and orphan settlements. Consecutive ron claims may share one settlement. A win followed by a draw settlement is a conflict. Kan dora must follow the configured `KanDora` timing, including delayed reveals, consecutive declarations and rinshan wins. A robbed kan adds no indicator. An unexpected reveal appears in `timeline.differences`. A missing reveal appears in `timeline.unavailable`, even if scoring is unchanged.
3. **Decisions.** `warnings()` lists failed checks. `legality_gaps()` identifies unchecked decisions by zero-based round and event index, seat and action. The tracker checks discards, riichi, chi, pon, kan, kita, tsumo, ron and eligibility for recorded response submissions. Reported furiten changes are checked against the observed play, including passed winning opportunities. Open calls must match the offered discard and added kan must match the original pon.
4. **Round results.** The audit recalculates each settlement and checks the next round's starting balances and position. It compares winning tiles with the draw or offer, winner payments with the transfer ledger, and draw reasons and declarers with the event and game state. It checks explicit seat and round wind names. Known aliases for the same draw reason are equivalent. Missing point deltas appear in `settlement.unavailable`. Optional fields such as a separate winning tile may be absent when play establishes them.
5. **Final results.** Every player slot must identify the correct seat. Final raw points and placement scores must agree for every seat. An exact `Record::result` matching the recalculated result covers both categories, including rational scores. Any player-level points and score strings are also checked. Each seat counts once per category.

Tile comparisons use face, red status and any supplied copy number. The audit reconciles linked observations on a working copy and reserves explicitly identified tiles, including ura indicators. Local tracker handles do not establish the original physical order. The stored record is unchanged.

`GameEndAudit::is_verified()` accepts one complete category of final results if the other is entirely absent. Full replay verification requires both. Compare `points_checked` and `scores_checked` with the player count to identify an omitted category.

Verification covers recorded play under the chosen rules. It cannot authenticate the original rules, wall order, unrecorded passes or private command history.

Use Serde JSON for a `Record`. The [engine log](../trace/README.md) owns receipt order, rejected submissions, window IDs, versioned JSONL, deterministic verification and recovery. A timeline alone cannot restore pending commands.

# `riichi_mahjong::record`

A `Record` holds the facts of a game, including an ongoing or incomplete game. All sources use the same structure and the same `Event` type. Enable `record` (default) for timelines and [engine logs](../engine_log/README.md). Enable `import` for external formats.

## Creating a record

| Input | Entry point |
|---|---|
| External log | `import::parse(bytes)?` |
| Native engine log or archive | `log.to_record()?` |
| Single-seat live updates | `Record::from_visible_changes(config, seat, changes)?` or `Record::for_seat(config, seat)?` followed by `push_visible(change)?` |
| Existing timeline | `record.project(seat)?` |

The timeline owns one ordered `events` vector. `rounds()` returns borrowed `RoundRecord` views of that vector, indexed in chronological order including dealer repeats. `settlements` and `walls` use the same zero-based indices. `result` holds a full engine result when available. Player metadata can contain reported final scores even when a complete result is unavailable.

`progress()` follows explicit events. End of input can occur anywhere. `view_at(count, seat)` replays exactly the first `count` events through `EventTracker`. `view_for(seat)` uses the current end. Both return `PlayerView`. For continuous playback, feed each `Event` to `EventTracker::apply_observation` once.

A `TileFace` can carry a known physical copy. Missing copy numbers remain unknown, and a tracker can assign local handles. Unknown draws and unknown hand slots use `None`. Wall evidence retains source positions and opaque hints.

## Privacy

`project(seat)` removes wall evidence, other players’ private hands, draws, furiten and response submissions. A restricted record rejects attempts to change the observer. Even a restricted record can contain later events and reported final scores. Pass only the current `PlayerView` to a bot.

## Audit and persistence

`audit(None)` uses the stored rules. Pass `Some(config)` to override them, especially when `inferred_rules` is true. `audit_strict` reports confirmed discrepancies. Missing point deltas can leave calculated results unverified. The audit API works without `import`.

Use Serde JSON for a `Record`. The [engine log](../engine_log/README.md) owns receipt order, rejected submissions, window IDs, versioned JSONL, deterministic verification and recovery. A timeline alone cannot restore pending commands.

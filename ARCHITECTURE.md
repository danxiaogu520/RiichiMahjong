# Following a match

Start with the representation that fits the input. All paths share the same
tile and seat types in `core` and the same `GameConfig` in `rules`.

| Input | Processing | Result |
| --- | --- | --- |
| Walls and player choices | `Engine::submit` | Status, game changes and the next request |
| A saved command stream | `EngineLog::verify_replay` | A runnable engine and any last unprocessed receipt |
| A native log | `EngineLog::to_record` | A timeline of committed observations |
| External replay bytes | `import::parse` | A timeline with evidence from the source |
| Visible updates | `EventTracker` | Incremental state for a particular observer |

## Live play

The host supplies shuffled walls and answers outstanding seats using the
current window ID. The [engine](src/engine/README.md) resolves the window
and settles the round. The host passes a single `PlayerView` to a bot,
then submits the returned choice. The algorithm module handles scoring,
shanten and effective draws independently of the transport.

The optional [runner](src/runner/mod.rs) serializes submissions to a Tokio
task, persists receipts and outcomes and streams seat updates. Applications
handle networking, seat authorization, shuffling and storage. The in-memory
store in the example survives a task restart within the same process only.

## Recovery and review

Use the [engine log](src/engine_log/README.md) to resume a match. Check
`trailing_received` before accepting new work after an interruption.
The [record](src/record/README.md) describes observed play and can have
missing evidence. Inspect the audit verdict and legality gaps under the
selected rules. A strict audit can still be inconclusive.

For a single decision use `view_at(count, seat)`, where count is the
length of the event prefix. For sequential playback apply each observation
to one tracker. A projected record still contains later observations.
Keep full logs, future events and other seats' private data away from
live decision makers.

See the [runnable examples](README.md#runnable-examples) for each path.

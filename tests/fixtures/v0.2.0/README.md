# Historical storage checks

These two files were emitted by the library at tag `v0.2.0`. Keep them
frozen to catch regressions in deserialization, replay or conversion.
The source is a synthetic three-player Mahjong Soul East game. Submit
the complete tile set in iterator order as the first wall, with window
and message IDs both equal to 1. Save the received and processed pair
using `engine_log::encode_jsonl` and serialize `log.to_record()?` using
`serde_json::to_string`. No players or external data are involved.

The `full_matches` integration test also plays six deterministic games
by default. Set `MATCH_COUNT` and `MATCH_SEED` to select a range. For a
failure at seed 123, rerun with

```sh
MATCH_COUNT=1 MATCH_SEED=123 cargo test --locked --release --test full_matches
```

Set `MATCH_FAILURE_DIR` to save the engine log on failure. Scheduled CI
uses separate seed ranges for 2,000 daily or 10,000 Sunday matches and
uploads failing logs. Manual runs accept a starting seed and count.

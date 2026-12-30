# Performance measurements

Run the optimized suites on an idle machine.

```sh
cargo bench --locked --bench algorithm_perf
cargo bench --locked --features import,runner --bench application_perf
```

The algorithm suite includes response windows and submit-only replay.
The application suite reports median nanoseconds per operation over
seven batches of at least 25 ms. A match includes wall generation, bot
decisions and settlement. Each rotation averages over all seats.
`match_*` uses `TsumogiriBot`, `efficiency_match_*` uses `EfficiencyBot`
and `strategy_match_*` uses the default `StrategyBot`. Single-decision
costs use the same seeded opening view. `runner_open_and_recover` includes
startup, wall submission, one seat update, shutdown and in-memory recovery.

The full-match runner measurements use the 654 messages in
[`kan-riichi-pon.jsonl`](fixtures/kan-riichi-pon.jsonl).
`runner_submit_match` includes startup, all submissions without subscribers
and shutdown. `runner_recover_match` recovers the finished in-memory log
and shuts down. The same log supplies the `engine_log_*` measurements
for JSONL encoding, decoding, validation, East's seat history and conversion
to a record. `project_engine_record` restricts the converted record to East.

Parsing includes format detection. Other replay measurements start with a
parsed record. Each seek constructs a fresh seat tracker at prefix length
2, half the record or the end. Streaming uses one tracker per replay.
`stream_tenhou_json_views` reads East's view after every event and
retains the previous view until its replacement is ready. The other
`stream_*` measurements read the view only after the last event.
The two MJAI export measurements convert the finished Tenhou JSON game
to full JSONL and to a vector of events visible from East, respectively.
Fixtures come from [replay tests](../tests/fixtures/replay/README.md).
The synthetic Mahjong Soul opening measures JSON parsing only.

CI stores both suites in the existing text artifact. The benchmark job
summary compares each row with the median of up to five successful main
pushes using the same rustc, suite version and algorithm input fingerprint
when present. New metrics have no baseline until they land on main.
Bump the suite version when changing workloads. Use the archived CPU
and runner metadata to investigate noise before treating a change as
a regression. To reproduce the report locally, put previous artifacts
in separate subdirectories of `history/` and run
`python3 tools/benchmark_report.py algorithm-perf.txt history`.

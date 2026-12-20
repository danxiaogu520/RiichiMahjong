# `riichi_mahjong::import` Design and Usage

> **Cargo feature:** Requires the `import` feature (enables `record`, `flate2`, `prost`, and `quick-xml`).

`import::parse(bytes)` and all format-specific parsers return a [`Record`](../record/README.md). All parsers emit `record::Event` values with typed seats and tile faces. Only the MJAI codec reads and writes MJAI wire events.

Check `inferred_rules` before analysis. Pass a known configuration to `audit` or set `config` on the observations when you know the original rules. Wall positions use source indices. Seeds and unrecognized wall layouts remain in `source_hint`.

## Supported Formats

| Platform / Format | Entry Points | Supported Inputs | 4P / 3P |
|---|---|---|---|
| **Auto-detect** | `import::parse(bytes)` | Transparently decompresses `.gz` and dispatches automatically to any parser below | Both |
| **Tenhou XML** | `import::tenhou::parse_xml` / `parse_xml_bytes` | Native `.mjlog` (gzip or plain XML), including 16-bit meld bitmasks, kita, double/triple ron, draws, URL-encoded player names, and `owari` | 4P / 3P |
| **Tenhou JSON** | `import::tenhou::parse_json` / `parse_json_bytes` | `tenhou.net/6` JSON (plain / `.gz` / `#json=` URL, compatible with CityLogs exports), including ambiguous call backtracking and 3-player `f44` kita | 4P / 3P |
| **Mahjong Soul Protobuf** | `import::majsoul::parse_protobuf` | Native `ResGameRecord`, `Wrapper(.lq.GameDetailRecords)`, and bare `GameDetailRecords` (compatible with both legacy `records` and `version=210715` `actions`), supports `.gz` | 4P / 3P |
| **Mahjong Soul JSON** | `import::majsoul::parse_json` / `parse_json_bytes` | Community-decoded Mahjong Soul JSON (action arrays, `{"actions":...}`, `{"head":..., "data":...}`), supports `.gz` | 4P / 3P |
| **Riichi City JSON** | `import::riichi_city::parse_json` / `parse_json_bytes` | Native `handRecord` / `handEventRecord` JSON (supports `{"code":0,"data":...}` envelopes and string or object `data`), automatically aligns seating to the East 1 dealer and parses wall dora/ura indicators and 3-player kita | 4P / 3P |
| **MJAI JSONL** | `import::mjai::parse_jsonl` / `parse_jsonl_bytes` | Plain or `.gz` MJAI JSONL (supports both `kita` and `nukidora` aliases) | 4P / 3P |

## Analysis and export

- `record.rounds()` gives borrowed ranges of the observation stream with opening state, settlement details and wall evidence. A round may be unfinished.
- `record.audit(None)` uses the recorded configuration. `record.audit_strict(Some(config))` uses the supplied rules and returns an error on the first confirmed discrepancy.
- `record.to_mjai_events()` and `record.to_mjai_jsonl()` encode the available observations. The wire format omits wall evidence, custom rules and detailed scoring metadata.
- `record.seat_mjai_events(seat)` masks other seats’ initial hands and draws as `?`.

- `RoundAudit::settlement` holds the `SettlementAudit` with `CalculatedSettlement` (including `deltas`, `points_after`, `riichi_sticks_after: RiichiSticks`, and `continuation`) independently recomputed from end-of-round hands and actions. It checks source-reported han/fu, recognizable yaku, exhaustive-draw tenpai, and per-seat point deltas. When a subsequent round exists, it also verifies the next round's starting `points`, `riichi_sticks`, `round_wind`, `kyoku`, and `honba`. `ReplayAudit::game_end` (`GameEndAudit`) likewise verifies reported final raw points and placement scores against the computed `GameResult`.
- `SettlementAudit::differences` records confirmed discrepancies, while `unavailable` records items that cannot be verified due to hidden hands, missing ura indicators, or omitted point deltas. `audit_strict` returns an error on any confirmed discrepancy or legality warning. `SettlementAudit::is_verified()` identifies rounds whose settlements were completely verified.

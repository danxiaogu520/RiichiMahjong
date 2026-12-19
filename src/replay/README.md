# `riichi_mahjong::replay` Design and Usage

> **Cargo feature:** Requires the `replay` feature (enables `record`, `mjai`, `flate2`, `prost`, and `quick-xml`).

`replay` provides native replay parsers for Tenhou, Mahjong Soul, and Riichi City, together with a unified replay and export model bridging MJAI JSONL and native `riichi_mahjong::record::GameRecord` / `ArchivedRecord`.

## Supported Formats

| Platform / Format | Entry Points | Supported Inputs | 4P / 3P |
|---|---|---|---|
| **Auto-detect** | `replay::parse_auto(bytes)` | Transparently decompresses `.gz` and dispatches automatically to any parser below | Both |
| **Tenhou XML** | `replay::tenhou::parse_xml` / `parse_xml_bytes` | Native `.mjlog` (gzip or plain XML), including 16-bit meld bitmasks, kita, double/triple ron, draws, URL-encoded player names, and `owari` | 4P / 3P |
| **Tenhou JSON** | `replay::tenhou::parse_json` / `parse_json_bytes` | `tenhou.net/6` JSON (plain / `.gz` / `#json=` URL, compatible with CityLogs exports), including ambiguous call backtracking and 3-player `f44` kita | 4P / 3P |
| **Mahjong Soul Protobuf** | `replay::majsoul::parse_protobuf` | Native `ResGameRecord`, `Wrapper(.lq.GameDetailRecords)`, and bare `GameDetailRecords` (compatible with both legacy `records` and `version=210715` `actions`), supports `.gz` | 4P / 3P |
| **Mahjong Soul JSON** | `replay::majsoul::parse_json` / `parse_json_bytes` | Community-decoded Mahjong Soul JSON (action arrays, `{"actions":...}`, `{"head":..., "data":...}`), supports `.gz` | 4P / 3P |
| **Riichi City JSON** | `replay::riichi_city::parse_json` / `parse_json_bytes` | Native `handRecord` / `handEventRecord` JSON (supports `{"code":0,"data":...}` envelopes and string or object `data`), automatically aligns seating to the East 1 dealer and parses wall dora/ura indicators and 3-player kita | 4P / 3P |
| **MJAI JSONL** | `replay::mjai::parse_jsonl` / `parse_jsonl_bytes` | Plain or `.gz` MJAI JSONL (supports both `kita` and `nukidora` aliases) | 4P / 3P |
| **Native Record Export** | `Replay::from_game_record` / `Replay::from_archived_record` | Converts native records into `Replay`, preserving the full `GameConfig` in `Replay.config`. MJAI JSONL exports carry only the event stream. | 4P / 3P |

## Unified Output, Legality Auditing, and Review Integration

All parsers produce a unified `Replay`, preserving original platform player metadata (`ReplayPlayer`), per-round state (`ReplayRound`, including `points: SeatMap<i32>`, `honba: u16`, `riichi_sticks: RiichiSticks`, `initial_hands`, `dora_indicators`, and `ura_indicators`), settlement details (winners, han/fu, yaku, point deltas, draw reason/tenpai), and chronologically ordered `Vec<riichi_mahjong::mjai::Event>`:

- `replay.to_mjai_events()` / `replay.to_mjai_jsonl()`: Export the full omniscient MJAI event stream.
- `replay.seat_mjai_events(seat)`: Masks other seats' initial hands and draws as `?` for the specified observer seat, ready to feed directly into `riichi_mahjong::mortal::review_mjai_events` (requires the `mortal` feature) for Mortal review.
- `replay.suggested_config()` returns the recorded rules when available, including after a `Replay` JSON round trip. For external imports and older replays without `config`, it infers a preset from the platform, mode, length, and red-dora flags.
- `replay.audit(Some(config))` and `replay.audit_strict(Some(config))`: Replay events through the wall-less `riichi_mahjong::engine::EventTracker` to verify tile ownership, turn transitions, and legal moves. Pass `None` to use `suggested_config()`. For raw MJAI files, pass the actual platform and length configuration.
- `RoundAudit::settlement` holds the `SettlementAudit` with `CalculatedSettlement` (including `deltas`, `points_after`, `riichi_sticks_after: RiichiSticks`, and `continuation`) independently recomputed from end-of-round hands and actions. It checks source-reported han/fu, recognizable yaku, exhaustive-draw tenpai, and per-seat point deltas. When a subsequent round exists, it also verifies the next round's starting `points`, `riichi_sticks`, `round_wind`, `kyoku`, and `honba`. `ReplayAudit::game_end` (`GameEndAudit`) likewise verifies reported final raw points and placement scores against the computed `GameResult`.
- `SettlementAudit::differences` records confirmed discrepancies, while `unavailable` records items that cannot be verified due to hidden hands, missing ura indicators, or omitted point deltas. `audit_strict` returns an error on any confirmed discrepancy or legality warning. `SettlementAudit::is_verified()` identifies rounds whose settlements were completely verified.

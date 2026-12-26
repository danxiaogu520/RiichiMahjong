# `riichi_mahjong::import` Design and Usage

> **Cargo feature:** Requires the `import` feature (enables `record`, `flate2`, `prost`, and `quick-xml`).

`import::parse(bytes)` and all format-specific parsers return a [`Record`](../record/README.md). All parsers emit `record::Event` values with typed seats and tile faces. Only the MJAI codec reads and writes MJAI wire events.

Check `inferred_rules` before analysis. Pass a known configuration to `audit` or set `config` on the observations when you know the original rules. Wall positions use source indices. Seeds and unrecognized wall layouts remain in `source_hint`.

## Limiting replay sizes

`parse_with_limits` uses the same detection order as `parse`. For example,
the following limits allow 1 MiB of input and 8 MiB after decoding.

```rust
use riichi_mahjong::import::{parse_with_limits, ParseLimits, ReplayError};
use riichi_mahjong::record::Record;

fn read_upload(bytes: &[u8]) -> Result<Record, ReplayError> {
    parse_with_limits(bytes, ParseLimits {
        max_input_bytes: Some(1024 * 1024),
        max_decompressed_bytes: Some(8 * 1024 * 1024),
    })
}
```

- `max_input_bytes` checks the original slice first. Oversized input returns
  `ReplayError::InputTooLarge { limit, actual }`.
- `max_decompressed_bytes` applies to plain data and each gzip decoding pass.
  A decoder reads at most one byte past the limit to detect overflow and
  returns `ReplayError::DecompressedTooLarge { limit }`.
- Both limits are inclusive. Set either to `None` to leave that stage unlimited.
  `ParseLimits::default()`, `parse` and direct format parsers impose no byte cap.

The caller controls buffering before passing in the slice. These limits do
not bound memory for parsed structures.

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
- `record.audit(None)` uses the recorded configuration. `record.audit_strict(Some(config))` uses the supplied rules and rejects confirmed discrepancies.
- Inspect `audit.timeline` for a missing match opening, absent round or game end markers, or conflicts such as settlement entries without a round. A matching final score alone cannot establish that the match is complete.
- Strict audit accepts incomplete evidence. For example, hidden hands can prevent checking a discard even when the settlement is verified. Inspect `audit.legality_gaps()` and `audit.verification_status()` or use `record.audit_verified(Some(config))` to require [full verification](../record/README.md#audit-and-persistence), including final points and placement scores for every seat.
- `record.to_mjai_events()` and `record.to_mjai_jsonl()` encode the available observations. The wire format omits wall evidence, custom rules and detailed scoring metadata.
- `record.seat_mjai_events(seat)` masks other seats’ initial hands and draws as `?`.

- `RoundAudit::settlement` holds the `SettlementAudit` with `CalculatedSettlement` (including `deltas`, `points_after`, `riichi_sticks_after: RiichiSticks`, and `continuation`) independently recomputed from end-of-round hands and actions. It checks source-reported han/fu, recognizable yaku, exhaustive-draw tenpai, and per-seat point deltas. When a subsequent round exists, it also verifies the next round's starting `points`, `riichi_sticks`, `round_wind`, `kyoku`, and `honba`. `ReplayAudit::game_end` (`GameEndAudit`) likewise verifies reported final raw points and placement scores against the computed `GameResult`.
- `SettlementAudit::differences` records confirmed discrepancies, while `unavailable` records items that cannot be verified due to hidden hands, missing ura indicators, or omitted point deltas. `SettlementAudit::is_verified()` covers one settlement. Reported winner points are compared with the win payment before honba and riichi awards. In multi-ron, each winner's payment is checked separately even when the combined deltas match.
- Some CityLogs exports in Tenhou JSON format encode the dealer's opening discard as a face instead of code 60. The importer recognizes a forced tsumogiri when that face matches the draw and is absent from the initial hand.
- Tenhou JSON stores indicators separately. For a `BeforeRinshan` override the audit moves an open-kan indicator reconstructed immediately after the replacement draw to the corresponding pre-draw position. Explicitly timed XML events keep their original order.
- An omitted copy number can be supplied by a linked discard, call or winning tile. An omitted fu value is distinct from an explicit zero on an ordinary win. Draw aliases such as `kyuushu_kyuuhai` and `kyushu_kyuhai` compare equally. In Tenhou XML, the revealed hand on a nine terminals draw identifies the declarer.

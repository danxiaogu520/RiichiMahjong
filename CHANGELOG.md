# Changelog

This file tracks user-facing changes to `riichi-mahjong`.

## Unreleased

## [0.3.0](https://github.com/danxiaogu520/RiichiMahjong/releases/tag/v0.3.0) - 2026-12-30

### Migrating from 0.2.x

Set the dependency version to `"0.3"` and keep your existing features.

- Replace `riichi_mahjong::engine_log` with `riichi_mahjong::trace` in imports
  and qualified paths, for example `use riichi_mahjong::trace::{decode_jsonl, EngineLog};`.
  Log types, JSON and JSONL formats, fingerprints and runner storage interfaces are unchanged.
- Add a fallback arm when matching `RecordError` and `VerificationError`.
  Handle confirmed discrepancies with `VerificationError::Invalid { error, audit }`.
  `VerificationError::Audit(error)` now means replay failed before producing a report.
  See the [migration example](https://github.com/danxiaogu520/RiichiMahjong/blob/v0.3.0/src/record/README.md#handling-errors).
- Validate caller-supplied seats with the checked methods below. Seat rotation,
  distance, wind and opponent methods now panic on inactive seats in release builds too.
- Ignored `StepResult` values now trigger a compiler warning. Inspect
  `step.status` and `step.changes` or explicitly discard the result with `let _ =`.

### Added

- Check queue capacities and storage attempts with `RunnerConfig::validate()`
  before starting a Tokio runtime or opening a log.
- Use `algorithm::try_shanten` to handle invalid hands as `None`. The original
  `shanten` function still returns `i8::MAX` for invalid input.
- Iterate over built-in rules using `FourPlayerPreset::all()`,
  `ThreePlayerPreset::all()` or `RulePreset::all()` without naming an array length.
- Use `import::parse_with_limits` with `ParseLimits` to bound original and
  decompressed replay sizes independently. Existing entry points remain unlimited.
- Use `Seat::try_next_in`, `try_prev_in`, `try_distance_from_in`,
  `try_seat_wind_in` and `GameMode::try_opponents_in_order` for seats
  supplied by callers. They return `None` if any seat is inactive.
- Use `trace::try_project_changes(changes, observer, mode)?` to distinguish
  an inactive observer from an empty batch, including between round starts.
  State and history projection now also report `LogError::InvalidSeat`.
- Compare standard, seven-pairs and thirteen-orphans shanten and effective draws with
  `shanten_breakdown` and `DrawAnalysis::ukeire_mask_for`.
- Analyze unseen improvements and discard choices with `DrawAnalysis::remaining_improvements_mask`,
  `DrawAnalysis::improvement_paths` and `DiscardAnalysis::discard_reports`.
- Run self-contained examples for scoring, discards, live games, replay, audit, seat views, recovery and the Tokio runner.
- Compare discards with optional seeded Monte Carlo rollouts from observer-visible data.
- Adapt `StrategyBot` to placement goals, final-round gaps and bonus payments.
- Consider legal chi, pon and kan with yaku and shape checks.
- Add optional two-draw shanten and shape analysis to `StrategyBot`.
- Compare non-furiten ron waits, tsumo and hand value for tenpai choices.
- Defend against riichi with shared safe discards in `StrategyBot`.
- Add configurable riichi and kita decisions to the new `StrategyBot`.
- Compare seat-filtered policies with seeded, seat-rotating `bot::evaluate` matches.
- Analyze unseen effective draws with `PlayerView::remaining_invisible`,
  `PlayerView::discard_analysis`, `DrawAnalysis::remaining_ukeire` and
  `DrawAnalysis::remaining_ukeire_count`.

### Changed

- `EventTracker::shanten` returns `None` for invalid hand sizes or excluded tiles.
- Record errors distinguish invalid seats, prefix bounds, tracker failures
  and log conversion failures.
- `DiscardReport`, `Improvement`, `BotStats` and `EvaluationError` are
  non-exhaustive from their first release. Read fields or destructure with
  `..` and include a wildcard when matching evaluation errors.
- Speed up `Record::view_at` and `view_for` by avoiding per-event rollback copies during one-shot playback.
- Speed up shanten, effective draw, wait, discard and scoring queries for three- and four-player hands.
- Reduce the cost of legal moves, bot decisions, full matches, log validation and runner recovery.
- Reduce copying during record projection, replay streaming and auditing.
- Speed up Tenhou XML and JSON import, Riichi City JSON import and MJAI import and export.
- `EfficiencyBot` now breaks shanten ties by unseen effective copies, then
  prefers keeping red fives. Its choices can change for the same input view.

### Fixed

- Preserve the player count in Mahjong Soul logs with missing hands and
  count omitted opening hands as 13 concealed tiles during replay.
- Keep the entire `EventTracker` state unchanged when a native change,
  seat update or recorded observation returns an error.
- Clear the active round in streamed player views at round and game end,
  matching playback through `Record::view_at`.
- Preserve MJAI parse errors and original line numbers when importing
  auto-detected plain or gzipped JSONL.

## [0.2.0](https://github.com/danxiaogu520/RiichiMahjong/releases/tag/v0.2.0) - 2026-12-21

This release supersedes 0.1.1, which introduced breaking changes in a patch
release. The library code is identical to 0.1.1. If you already use 0.1.1,
change the dependency requirement to `"0.2"` and keep your existing features.

### Migrating from 0.1.0

Change the dependency requirement to `"0.2"`. Replace the `replay` and `mjai` features with `import` and remove `mortal`. Review the API and storage changes below before migrating saved games.

### Added

- Use `Record::audit_verified` to require a complete replay. Inspect
  `ReplayAudit::verification_status()` to distinguish `Verified`,
  `Inconclusive` and `Invalid`. Strict audits still accept missing evidence.

- Use `record::Record` for complete games, partial observations and live
  seat streams. Query `view_at` for a prefix or `view_for` for the current
  player view. The three synchronous Rust bots consume the same `PlayerView`.

- `EventTracker::response_status` distinguishes hidden hands, ineligible seats,
  pending choices and observed locks. `legal_responses` still returns rule-level
  choices regardless of locks.

### Changed

- **Rust source compatibility:** Code constructing audit reports directly must
  supply `ReplayAudit::timeline` and `RoundAudit::legality_gaps`. Prefer
  `Record::audit` to build reports and use `..` in destructuring patterns.
  Saved record and wire formats are unchanged.

- **Breaking**. Enable `import` and use `import::parse` for external logs.
  Reimport original files to replace saved `Replay` values. MJAI JSONL
  import and export live under `import::mjai`.
- **Breaking**. Move command persistence from `record::GameRecord` to
  `engine_log::EngineLog`. Use `to_record()` for analysis and
  `verify_replay()` for recovery. Runner stores implement `LogStore` and
  `LogWriter`. Log codecs require an explicit format version. Re-encode
  unversioned logs with the previous reader before upgrading. Rename the
  archive field `record` to `log` and recompute semantic fingerprints.

- Breaking change. `engine::next_step` now returns the same `Option<NextStep>`
  as `try_next_step`. `Engine::next` still returns `NextStep`.
- `resolve_window` returns `None` for pending or mode-incompatible windows.
  A completed window without a claim returns `Some(WindowResolution::None)`.
- `RoundState::dealer`, `RoundState::seat_wind`, `RoundView::player`,
  `ResponseSource::agari_method`, `agari_context` and `action_window` now
  return `Option` so callers can handle invalid round numbers or inactive seats.
- `engine_log::project_state` returns `Result<SeatObservation, LogError>`.
  `project_changes` returns an empty batch if a round starts without a hand
  for the observer.

- The engine and tracker share action and response generation. The tracker
  now maintains visible tile counts incrementally.

### Fixed

- Replay audits now check match boundaries, kan dora timing, decision
  parameters and individual winner payments. They reconcile partial tile
  identifiers and accept matching native game results as final score evidence.

- Seat trackers count pending kan and kita declarations before replacement
  draws and keep opponents' private locks and furiten updates hidden.
- Replay audits flag illegal calls and ron when a known hand has no legal
  response.

- Native timelines retain the original rules through JSON round trips.
  Audits use those rules unless the caller supplies an override.

### Removed

- The built-in Mortal process adapter and the `mortal`, `mjai` and `replay`
  features. Applications now manage external models and pass the current
  seat's view to decision policies.

## [0.1.1](https://github.com/danxiaogu520/RiichiMahjong/releases/tag/v0.1.1) - 2026-12-21

Superseded by 0.2.0. See the changes and migration notes above.

## [0.1.0](https://github.com/danxiaogu520/RiichiMahjong/releases/tag/v0.1.0) - 2026-12-04

### Added

- Three- and four-player Riichi Mahjong with 18 rule presets, hand analysis,
  scoring, and a deterministic game engine.
- Match records, seat projections, MJAI support, and replay import and auditing.
- Optional Tokio game runner and Mortal AI adapter.

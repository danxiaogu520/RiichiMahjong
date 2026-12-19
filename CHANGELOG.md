# Changelog

This file tracks user-facing changes to `riichi-mahjong`.

## Unreleased

### Added

- `EventTracker::response_status` distinguishes hidden hands, ineligible seats,
  pending choices and observed locks. `legal_responses` still returns rule-level
  choices regardless of locks.

### Changed

- Breaking change. `engine::next_step` now returns the same `Option<NextStep>`
  as `try_next_step`. `Engine::next` still returns `NextStep`.
- `resolve_window` returns `None` for pending or mode-incompatible windows.
  A completed window without a claim returns `Some(WindowResolution::None)`.
- `RoundState::dealer`, `RoundState::seat_wind`, `RoundView::player`,
  `ResponseSource::agari_method`, `agari_context` and `action_window` now
  return `Option` so callers can handle invalid round numbers or inactive seats.
- `record::project_state` returns `Result<SeatObservation, RecordError>`.
  `project_changes` returns an empty batch if a round starts without a hand
  for the observer.

- The engine and tracker share action and response generation. The tracker
  now maintains visible tile counts incrementally.

### Fixed

- Seat trackers count pending kan and kita declarations before replacement
  draws and keep opponents' private locks and furiten updates hidden.
- Replay audits flag illegal calls and ron when a known hand has no legal
  response.

- Native `Replay` conversions now retain the original rules through JSON
  round trips. Default audits use those rules unless the caller overrides them.
  **Breaking change** for Rust callers using `Replay` struct literals. Add
  `config: None` to retain preset inference or `config: Some(config)` to
  supply exact rules. Older replay JSON remains readable.

## [0.1.0](https://github.com/danxiaogu520/RiichiMahjong/releases/tag/v0.1.0) - 2026-12-04

### Added

- Three- and four-player Riichi Mahjong with 18 rule presets, hand analysis,
  scoring, and a deterministic game engine.
- Match records, seat projections, MJAI support, and replay import and auditing.
- Optional Tokio game runner and Mortal AI adapter.

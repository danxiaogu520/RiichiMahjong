# Changelog

This file tracks user-facing changes to `riichi-mahjong`.

## Unreleased

### Fixed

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

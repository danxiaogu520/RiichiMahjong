# Contributing to riichi-mahjong

For a bug, include a minimal example and the rules needed to reproduce it.
For a feature, describe the caller's use case and the proposed API. The
[issue forms](https://github.com/danxiaogu520/RiichiMahjong/issues/new/choose)
cover both. Remove player identifiers and private match data from examples.

## Branches and commits

Start from the latest `main`. Name the branch `<type>/<short-kebab-case-description>`,
for example `fix/replay-preserve-config` or `docs/contribution-guidelines`.
Keep unrelated changes in separate pull requests.

Use English [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/)
for commit subjects and PR titles. Write a short imperative summary without a
trailing period. Use a scope for changes to a specific module and omit it for
repository-wide changes.

```text
<type>[(<scope>)][!]: <summary>
```

| Type | Use |
| --- | --- |
| `feat` | New functionality |
| `fix` | Bug fix |
| `refactor` | Internal restructuring with unchanged behavior |
| `perf` | Performance improvement |
| `test` | Tests or fixtures |
| `docs` | Documentation |
| `style` | Formatting only |
| `build` | Build tooling or dependencies |
| `ci` | Continuous integration or release workflows |
| `chore` | Other maintenance |
| `revert` | Revert an earlier change |

Scopes match the module names `core`, `rules`, `algorithm`, `engine`, `record`,
`mjai`, `replay`, `runner`, and `mortal`.

```text
fix(engine): reject calls after the last discard
test(record): cover truncated JSONL tails
docs: explain how to run the feature matrix
```

Mark a breaking change with `!` before the colon. Explain the affected callers
and migration in a `BREAKING CHANGE:` footer, for example

```text
feat(engine)!: require a window ID for choices

BREAKING CHANGE: Pass the window ID from the current decision to submit a choice.
```

## Local checks

Use stable Rust and the committed lockfile. The minimum supported Rust version
is listed in [Cargo.toml](Cargo.toml). For code changes, run the relevant
regression tests and check both ends of the feature matrix.

```sh
cargo test --locked --all-features
cargo test --locked --no-default-features
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo clippy --locked --all-targets --no-default-features -- -D warnings
```

For a feature-specific change, also test it in isolation, for example
`cargo test --locked --no-default-features --features replay`. For rule changes,
cover three- and four-player behavior where applicable. For documentation or
template changes, check links, examples, and YAML as appropriate. See the
[CI workflow](.github/workflows/rust-tests.yml) for the complete checks.

## Pull requests

Target `main` and use the [PR template](.github/PULL_REQUEST_TEMPLATE.md).
Explain what changed for callers, link any relevant issues, and report the
checks you ran. Note any skipped checks. Use `Closes #123` only when merging
the PR should close that issue.

For user-facing changes, add an entry under **Unreleased** in the
[changelog](CHANGELOG.md). Group entries under Added, Changed, Deprecated,
Removed, Fixed, or Security as needed. Include migration steps for breaking
changes. Check Rust source compatibility separately from serialized records,
replays, and protocol compatibility.

When cutting a release, move the unreleased entries under the tagged version
and release date, leaving a fresh Unreleased section.

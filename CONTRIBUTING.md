# Contributing to Spectral

Spectral is early (v0.0.1). We welcome contributions and will respond to issues
and PRs promptly.

## Before opening a PR

```bash
cargo fmt --all
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace --lib --tests
```

All three must pass. CI enforces the same checks.

## Reviewing memory changes

Start with [how Spectral remembers](docs/VISION.md). Describe what the agent
actually observed and which record supports the new conclusion. Include an
example where the result should change and one where the brain should abstain.
For read-only comparisons, check the visible answer with and without a private
record and confirm that evidence inspection never creates a use event.

## What we are looking for

- Bug reports with reproduction steps
- Performance improvements with benchmark evidence
- New tests, especially edge cases
- Documentation fixes

## Issues

Open an issue at https://github.com/make-tuned-unit/spectral/issues. Include
the Spectral version (`Cargo.toml` version), Rust version, and OS.

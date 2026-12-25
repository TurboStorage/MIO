# Contributing to MapIO

Start with a focused issue. Include the platform, version and a minimal example with synthetic data. Please read the [safety guidance](README.md#first-file-benchmark) before reproducing a result.

Build with the [source instructions](README.md#build-from-source). Run `npm run check` and the relevant Rust unit tests. Use mocks or a disposable RAM-backed file for storage behavior. Never require a physical drive, elevation or destructive command in an automated test.

In a pull request, describe the observable change, affected platforms and checks run. Include keyboard steps for UI changes and a deterministic fixture for measurement changes. Explain any change to the [timing contract](docs/TIMING-CONTRACT.md). Keep real logs, paths, device IDs, private traces and credentials out of commits. Document third-party terms for new dependencies.

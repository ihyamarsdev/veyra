# Contributing

Bug reports, questions and pull requests are welcome. For a larger change, open an issue first, so that nobody works on something that will not be merged. Report vulnerabilities as [SECURITY.md](SECURITY.md) says.

## Getting it running

[Getting started](docs/getting-started.md) has two ways: a filled demo in one command, and an empty local installation for development. [Architecture and development](docs/architecture.md) explains how the code is laid out, how to run every test, and the habits to keep.

## Before opening a pull request

```sh
cargo clippy --workspace --all-targets -- -D warnings
TEST_DATABASE_URL=postgres://... cargo test --workspace
(cd frontend && npm run build && npm test)
```

- Changes to the agent, the charts or anything that talks to Kubernetes also need `scripts/e2e.sh`. CI does not run it.
- Add a test for new behaviour, and update the documentation in the same pull request.
- Never edit a migration that is already on `main`; add a new one.
- Keep the change small, and say in the description why it is needed.

Contributions are accepted under the [Apache License 2.0](LICENSE), as its section 5 describes.

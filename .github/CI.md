# How CI, the checks and releases fit together

For people and agents who change the workflows, the test groups, the image build or `xtask`.

## Interfaces between the pieces

### Browser test groups (`web/`)

- `bun run test:e2e:group <name>` runs one group of the Playwright tests. An unknown name is an error.
- `bun run test:e2e:groups` runs no test: it fails unless every test is in exactly one group.
- The groups: `1920x1080`, `1440x900-zoom200`, `1440x900`, `390x844`, `768x1024`, `1024x768`, `rest-1`, `rest-2`.
- The first six hold the layout tests of that screen size. `rest-1` and `rest-2` share all others and take about equally long. A new test lands in a group without anyone naming it.
- `web/scripts/e2e-group.ts` alone defines what is in a group. The `e2e` matrix of `ci.yml` only lists the names.
- `bun run test:e2e` still runs everything.

### Container image (`Dockerfile`)

- Build argument `CARGO_PROFILE`, default `dist`: the cargo profile the `build` stage compiles with. `dev` is the other supported value.
- The `docker` job makes the image as the release does (`BINARY_SOURCE=prebuilt`), from the binary of `e2e-binary`, and tests that it starts and signs in. That job compiles in the container and with the features the `Dockerfile` names, so a feature that does not build there fails on every push.
- `docker-compile` builds the image that compiles azazel inside (`CARGO_PROFILE=dev`), only when `Dockerfile`, `.dockerignore`, the toolchain, `.cargo/` or `ci.yml` change, and in runs by hand.
- So an ordinary push or pull request does not compile the `dist` profile. The release workflow does, for every platform, on a push to main that changes `Cargo.toml`, `Cargo.lock`, the toolchain, `.cargo/` or `release.yml`. Every release commit changes the version in `Cargo.toml`, so `dist` is built before the tag; `cargo xtask bench-startup` builds it by hand.

### Build without optional features

- CI (the Linux clippy job) and `cargo xtask check` both run `cargo check --no-default-features -p azazel-cli`.

### Preparing a release (`xtask`)

- `cargo xtask release <x.y.z>` sets the version in `Cargo.toml` and `Cargo.lock` and dates the `## [Unreleased]` section of `CHANGELOG.md`, leaving a new empty one above it.
- It never commits, tags or pushes.

### Rust caches

- Every Rust job uses `.github/actions/rust-cache` and ends with `.github/scripts/keep-rust-cache.sh save`. Without that last step the dependencies are compiled again after a week's old cache meets a changed manifest.
- Runs on main save them. The `caches` job then deletes those a newer one replaced (`prune-rust-caches.sh`): GitHub keeps 10 GB and evicts by last use. Look at the usage it prints before adding a job with a cache of its own.
- To start all caches afresh, raise `prefix-key` in the action and the prefix in `prune-rust-caches.sh`.

### Stand-in programs of the tests

- CI builds `tests/fixtures/*` together with the tests and sets `AZAZEL_TEST_FIXTURES_BUILT=1`, so the tests take them from `target/debug`. Without the variable a test builds the one it needs, as on your own machine.

### When CI runs

- On pushes to main, on pull requests and by hand. Not on tags, and nothing enforces that a tagged commit was checked: push the release commit first, and tag it only once its `ci` and `release` runs are green. The tag then publishes the archives that `release` run built, without compiling (`find-release-archives.sh`; they are kept for 7 days, after which a tag builds them again). A newer push to main cancels the `ci` run of an older push, so push nothing else meanwhile; a run started by hand is not cancelled by a push.

## Rules

- No check is dropped, skipped, or made to pass by a longer timeout, a retry or an ignore.
- These are changes for developers: no entry in `CHANGELOG.md`.

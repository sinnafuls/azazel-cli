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
- CI passes `CARGO_PROFILE=dev`: it tests that the image builds, starts and signs in. The release image uses `BINARY_SOURCE=prebuilt`, which ignores this argument.
- So an ordinary push or pull request does not compile the `dist` profile. The release workflow does, for every platform, on a push to main that changes `Cargo.toml`, `Cargo.lock`, the toolchain, `.cargo/` or `release.yml`. Every release commit changes the version in `Cargo.toml`, so `dist` is built before the tag; `cargo xtask bench-startup` builds it by hand.

### Build without optional features

- CI and `cargo xtask check` both run `cargo check --no-default-features -p azazel-cli`.

### Preparing a release (`xtask`)

- `cargo xtask release <x.y.z>` sets the version in `Cargo.toml` and `Cargo.lock` and dates the `## [Unreleased]` section of `CHANGELOG.md`, leaving a new empty one above it.
- It never commits, tags or pushes.

### When CI runs

- On pushes to main, on pull requests and by hand. Not on tags, and nothing enforces that a tagged commit was checked: push the release commit first, and tag it only once its `ci` and `release` runs are green. A newer push to main cancels a `ci` run still going, so push nothing else meanwhile.

## Rules

- No check is dropped, skipped, or made to pass by a longer timeout, a retry or an ignore.
- These are changes for developers: no entry in `CHANGELOG.md`.

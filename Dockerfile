# syntax=docker/dockerfile:1
#
# The azazel server image: `azazel serve` and the web page it serves. See docs/hosted.md.
#
#   docker build -t azazel .                          # the slim image
#   docker build --build-arg VARIANT=full -t azazel . # adds chromium, python, node and a C toolchain
#
# VARIANT only changes the runtime stage, so a second variant built on the same machine reuses the web
# page and the binary. CARGO_PROFILE is the cargo profile of the `build` stage: `dist` (the default,
# what ships) or `dev`, which compiles much faster and runs slower. CI uses `dev` to check that the
# image builds, starts and signs in:
#
#   docker build --build-arg CARGO_PROFILE=dev -t azazel .
#
# The release workflow does not compile: it takes the binary from the release's own Linux archives
# (`cargo xtask dist` output, dist/azazel-linux-<x86_64|aarch64>.tar.gz) so the image holds the very
# binary the archive ships. The same works by hand:
#
#   docker build --build-arg BINARY_SOURCE=prebuilt --build-context archives=dist -t azazel .
#
# Nothing secret is built in: the account comes from AZAZEL_ADMIN_USER and AZAZEL_ADMIN_PASSWORD
# (or AZAZEL_ADMIN_PASSWORD_FILE) when the container starts.

# Keep in step with `packageManager` in web/package.json and with rust-toolchain.toml.
ARG BUN_VERSION=1.4.4
ARG RUST_VERSION=1.99.1
ARG VARIANT=slim
# `build` compiles in this file; `prebuilt` unpacks the archive of the platform from the build context `archives`.
ARG BINARY_SOURCE=build

FROM oven/bun:${BUN_VERSION} AS web
WORKDIR /web
# The dependencies come first so that a change to the page does not fetch them again.
COPY web/package.json web/bun.lock ./
RUN bun install --frozen-lockfile
COPY web/ ./
RUN bun run build

FROM rust:${RUST_VERSION}-bookworm AS build
# An ARG declared before the first FROM is visible to FROM lines only; declare it again to use it here.
ARG RUST_VERSION
# The image has this toolchain; naming it keeps rustup from fetching the rustfmt and clippy
# components that rust-toolchain.toml lists.
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION}
# What a server needs: no screen capture, voice or desktop notifications, whose system libraries
# would only grow the image. `remote` and `serve` embed web/build and run the server.
ARG FEATURES=lua,mcp,acp,memory,browser,media,lsp,debug,pdf,office,bedrock,vertex,detach,repomap,remote,serve
ARG CARGO_PROFILE=dist
WORKDIR /src
COPY . .
COPY --from=web /web/build web/build
# The cache mounts keep the downloaded crates and the compiled dependencies between builds on one
# machine; the binary is copied out of the mounted target directory in the same step.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    case "$CARGO_PROFILE" in \
        dist) dir=dist ;; \
        dev) dir=debug; export CARGO_PROFILE_DEV_DEBUG=0 ;; \
        *) echo "CARGO_PROFILE must be dist or dev, not '$CARGO_PROFILE'" >&2; exit 1 ;; \
    esac \
    && cargo build --locked --profile "$CARGO_PROFILE" -p azazel-cli --no-default-features --features "$FEATURES" \
    && install -D "target/$dir/azazel" /out/azazel

FROM debian:bookworm-slim AS prebuilt
ARG TARGETARCH
RUN --mount=from=archives,target=/archives set -eux; \
    case "$TARGETARCH" in amd64) arch=x86_64 ;; arm64) arch=aarch64 ;; *) echo "no archive for $TARGETARCH" >&2; exit 1 ;; esac; \
    tar -xzf "/archives/azazel-linux-$arch.tar.gz" -C /tmp; \
    install -D "/tmp/azazel-linux-$arch/azazel" /out/azazel

FROM ${BINARY_SOURCE} AS binary

FROM debian:bookworm-slim AS runtime
ARG VARIANT
# The signing key of GitHub's apt repository for `gh`. The key file is fetched at build time and only
# the key with this fingerprint is trusted from it.
ARG GH_KEY_FPR=7F38BBB59D064DBCB3D84D725612B36462313325
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
        ca-certificates curl git gnupg openssh-client ripgrep fd-find tini; \
    GNUPGHOME="$(mktemp -d)"; export GNUPGHOME; \
    curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg | gpg --batch --import; \
    gpg --batch --export "$GH_KEY_FPR" > /usr/share/keyrings/githubcli-archive-keyring.gpg; \
    test -s /usr/share/keyrings/githubcli-archive-keyring.gpg; \
    echo "deb [arch=$(dpkg --print-architecture) signed-by=/usr/share/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" \
        > /etc/apt/sources.list.d/github-cli.list; \
    apt-get update; \
    apt-get install -y --no-install-recommends gh; \
    if [ "$VARIANT" = full ]; then \
        apt-get install -y --no-install-recommends \
            chromium chromium-sandbox fonts-liberation python3 python3-venv nodejs npm build-essential; \
    fi; \
    apt-get purge -y --auto-remove gnupg; \
    rm -rf /var/lib/apt/lists/* "$GNUPGHOME"; \
    ln -s /usr/bin/fdfind /usr/local/bin/fd; \
    groupadd --gid 1000 azazel; \
    useradd --uid 1000 --gid 1000 --home-dir /data/home --no-create-home --shell /bin/bash azazel; \
    mkdir -p /data/azazel /data/home /data/gh /data/git /data/workspaces; \
    chown -R azazel:azazel /data

COPY --from=binary /out/azazel /usr/local/bin/azazel

# Everything azazel, git and gh keep is under /data, so one volume holds all of it.
ENV AZAZEL_HOME=/data/azazel \
    HOME=/data/home \
    GH_CONFIG_DIR=/data/gh \
    GIT_CONFIG_GLOBAL=/data/git/config \
    AZAZEL_SERVE__BIND=0.0.0.0 \
    AZAZEL_SERVE__WORKSPACES=/data/workspaces \
    AZAZEL_IN_CONTAINER=1
VOLUME /data
USER azazel
WORKDIR /data/workspaces
EXPOSE 7420
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --start-interval=2s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${AZAZEL_SERVE__PORT:-7420}/health" || exit 1
# A bind beyond the loopback needs `AZAZEL_SERVE__PUBLIC_URL`, and either an https public URL with
# `AZAZEL_SERVE__TRUSTED_PROXIES` (a reverse proxy in front) or the flag `--insecure-http`; the server
# says which when it refuses to start.
ENTRYPOINT ["tini", "--"]
CMD ["azazel", "serve"]

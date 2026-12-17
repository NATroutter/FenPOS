# syntax=docker/dockerfile:1.7

# ---- build ----------------------------------------------------------------
# Pinned to the builder's own architecture. The xx helpers cross-compile for the target from
# here, so nothing is compiled under emulation, which is the slow path by a wide margin.
FROM --platform=$BUILDPLATFORM tonistiigi/xx:1.6.1 AS xx

FROM --platform=$BUILDPLATFORM rust:1-slim-trixie AS build
COPY --from=xx / /
ARG TARGETPLATFORM BUILDPLATFORM
RUN apt-get update && apt-get install -y --no-install-recommends clang lld \
 && xx-apt-get install -y --no-install-recommends gcc libc6-dev
RUN rustup target add "$(xx-cargo --print-target-triple)"
WORKDIR /build

# The markup parity cases live with the Java agent and are supplied as a named build context.
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY assets ./assets
COPY tests ./tests
COPY --from=parity parity-cases.json ./src/test/resources/markup/parity-cases.json

# Tests run only when the target is the builder's own platform, because a cross-compiled test
# binary cannot execute on the build machine.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target,id=agent-rs-${TARGETPLATFORM} \
    if [ "$TARGETPLATFORM" = "$BUILDPLATFORM" ]; then cargo test --release --locked; fi \
 && xx-cargo build --release --locked \
 && xx-verify "target/$(xx-cargo --print-target-triple)/release/fenpos-agent" \
 && cp "target/$(xx-cargo --print-target-triple)/release/fenpos-agent" /fenpos-agent

# ---- runtime --------------------------------------------------------------
# Debian rather than a static image: tzdata is needed so TZ resolves to a real zone, and
# ca-certificates so the TLS connection to the server can validate its chain.
FROM debian:trixie-slim

LABEL org.opencontainers.image.title="FenPOS Agent" \
      org.opencontainers.image.description="Printer agent for FenPOS: drives serial ESC/POS printers" \
      org.opencontainers.image.source="https://github.com/NATroutter/FenPOS" \
      org.opencontainers.image.licenses="MIT"

RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --create-home --uid 10001 fenpos-agent

WORKDIR /app
COPY --from=build /fenpos-agent /app/fenpos-agent
# Only the two directories the agent writes to. The binary stays root-owned and read-only to
# the process, so a foothold in the agent cannot rewrite what runs on the next restart.
RUN mkdir -p /app/logs /app/data && chown -R fenpos-agent:fenpos-agent /app/logs /app/data

# Never root: device access comes from a supplementary group instead. A fixed uid keeps
# bind-mounted log ownership predictable.
USER fenpos-agent

# /app/data holds the agent's identity: the server address and the credential issued at
# pairing. Losing it means re-pairing with a fresh code.
VOLUME ["/app/logs", "/app/data"]

ENTRYPOINT ["/app/fenpos-agent"]

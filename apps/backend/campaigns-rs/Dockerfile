# Build context is the repository root (see .github/workflows/be-campaigns.yml).
#
# The builder runs on the build machine's own architecture and cross-compiles
# for the target platform, so multi-arch builds never compile Rust under QEMU.

FROM --platform=$BUILDPLATFORM tonistiigi/xx:1.6.1 AS xx

# Stage 1: build the release binary
FROM --platform=$BUILDPLATFORM rust:1-bookworm AS builder
COPY --from=xx / /
RUN apt-get update && apt-get install -y --no-install-recommends clang lld cmake \
	&& rm -rf /var/lib/apt/lists/*

ARG TARGETPLATFORM
RUN xx-apt-get install -y --no-install-recommends gcc libc6-dev

WORKDIR /app
COPY Cargo.toml Cargo.lock rust-toolchain.toml rustfmt.toml ./
COPY crates ./crates
# Includes apps/backend/campaigns-rs/assets (landing page and agent card),
# which the binary embeds at compile time.
COPY apps/backend ./apps/backend

RUN --mount=type=cache,target=/usr/local/cargo/registry \
	--mount=type=cache,target=/app/target,id=cargo-target-$TARGETPLATFORM \
	xx-cargo build --release --locked -p be-campaigns \
	&& cp target/$(xx-cargo --print-target-triple)/release/be-campaigns /usr/local/bin/be-campaigns \
	&& xx-verify /usr/local/bin/be-campaigns

# Stage 2: minimal runtime
FROM debian:bookworm-slim AS runner
RUN apt-get update \
	&& apt-get install -y --no-install-recommends ca-certificates \
	&& rm -rf /var/lib/apt/lists/* \
	&& useradd --system --uid 10001 reloop

COPY --from=builder /usr/local/bin/be-campaigns /usr/local/bin/be-campaigns

ENV NODE_ENV=production
USER reloop
EXPOSE 8027

CMD ["be-campaigns"]

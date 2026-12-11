# Build context is the repository root (see .github/workflows/be-tools.yml;
# draft in scratch/be-tools-rust.yml).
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
# Includes apps/backend/tools-rs/assets (landing page, agent card), which the
# binary embeds at compile time.
COPY apps/backend ./apps/backend
# The disposable-domain catalogue crates/email-validation embeds (4.5 MB),
# shared with the TypeScript @reloop/email-validation package.
COPY packages/email-validation/data ./packages/email-validation/data

RUN --mount=type=cache,target=/usr/local/cargo/registry \
	--mount=type=cache,target=/app/target,id=cargo-target-$TARGETPLATFORM \
	xx-cargo build --release --locked -p be-tools \
	&& cp target/$(xx-cargo --print-target-triple)/release/be-tools /usr/local/bin/be-tools \
	&& xx-verify /usr/local/bin/be-tools

# Stage 2: minimal runtime
FROM debian:bookworm-slim AS runner
RUN apt-get update \
	&& apt-get install -y --no-install-recommends ca-certificates \
	&& rm -rf /var/lib/apt/lists/* \
	&& useradd --system --uid 10001 reloop

COPY --from=builder /usr/local/bin/be-tools /usr/local/bin/be-tools

ENV NODE_ENV=production
USER reloop
EXPOSE 8026

CMD ["be-tools"]

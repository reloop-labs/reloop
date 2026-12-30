# Build context is the repository root (see .github/workflows/be-admin.yml;
# the workflow is pointed here at cutover).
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
COPY apps/backend ./apps/backend
# The disposable-domain catalogue crates/email-validation embeds, shared
# with the TypeScript @reloop/email-validation package.
COPY packages/email-validation/data ./packages/email-validation/data
COPY packages/db/migrations/0056_admin_email_tab.sql ./packages/db/migrations/0056_admin_email_tab.sql

RUN --mount=type=cache,target=/usr/local/cargo/registry \
	--mount=type=cache,target=/app/target,id=cargo-target-$TARGETPLATFORM \
	xx-cargo build --release --locked -p be-admin \
	&& cp target/$(xx-cargo --print-target-triple)/release/be-admin /usr/local/bin/be-admin \
	&& xx-verify /usr/local/bin/be-admin

# Stage 2: minimal runtime
FROM debian:bookworm-slim AS runner
RUN apt-get update \
	&& apt-get install -y --no-install-recommends ca-certificates \
	&& rm -rf /var/lib/apt/lists/* \
	&& useradd --system --uid 10001 reloop

COPY --from=builder /usr/local/bin/be-admin /usr/local/bin/be-admin

ENV NODE_ENV=production
USER reloop
EXPOSE 8024

CMD ["be-admin"]

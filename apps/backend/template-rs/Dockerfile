# Build context is the repository root (see .github/workflows/be-template.yml).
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
# Includes apps/backend/template-rs/assets (landing page and agent card),
# which the binary embeds at compile time.
COPY apps/backend ./apps/backend

RUN --mount=type=cache,target=/usr/local/cargo/registry \
	--mount=type=cache,target=/app/target,id=cargo-target-$TARGETPLATFORM \
	xx-cargo build --release --locked -p be-template \
	&& cp target/$(xx-cargo --print-target-triple)/release/be-template /usr/local/bin/be-template \
	&& xx-verify /usr/local/bin/be-template

# Stage 2: runtime. Debian, not Alpine: Chromium (thumbnails, html-to-image)
# is installed here by the render setup below.
FROM debian:bookworm-slim AS runner
RUN apt-get update \
	&& apt-get install -y --no-install-recommends ca-certificates \
	&& rm -rf /var/lib/apt/lists/* \
	&& useradd --system --uid 10001 --create-home reloop

# --- render: Chromium and fonts (owned by src/render) ---
# Debian's chromium (security updates via the image) plus the fonts the TS
# Alpine image had (FreeFont), metric-compatible Arial/Times/Courier
# (Liberation) and DejaVu as the fallback. Chromium runs as `reloop`
# (non-root) so its sandbox can work; see the README for the seccomp
# profile that lets it. CHROMIUM_REQUIRE_SANDBOX=1 refuses to fall back to
# --no-sandbox.
RUN apt-get update \
	&& apt-get install -y --no-install-recommends \
		chromium \
		fonts-freefont-ttf \
		fonts-liberation \
		fonts-dejavu-core \
	&& rm -rf /var/lib/apt/lists/*
ENV CHROMIUM_PATH=/usr/bin/chromium
# --- end render ---

COPY --from=builder /usr/local/bin/be-template /usr/local/bin/be-template

ENV NODE_ENV=production
# The TS image set PORT=3000 but exposed 8019; the service listens on 8019.
ENV PORT=8019
USER reloop
EXPOSE 8019

CMD ["be-template"]

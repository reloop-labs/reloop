# Build context is the repository root (see .github/workflows/be-upload.yml).

# Stage 1: build the release binary
FROM rust:1-bookworm AS builder
WORKDIR /app

COPY Cargo.toml Cargo.lock rust-toolchain.toml rustfmt.toml ./
COPY crates ./crates
COPY apps/backend ./apps/backend

RUN --mount=type=cache,target=/usr/local/cargo/registry \
	--mount=type=cache,target=/app/target \
	cargo build --release --locked -p be-upload \
	&& cp target/release/be-upload /usr/local/bin/be-upload

# Stage 2: minimal runtime
FROM debian:bookworm-slim AS runner
RUN apt-get update \
	&& apt-get install -y --no-install-recommends ca-certificates \
	&& rm -rf /var/lib/apt/lists/* \
	&& useradd --system --uid 10001 reloop

COPY --from=builder /usr/local/bin/be-upload /usr/local/bin/be-upload

ENV NODE_ENV=production
USER reloop
EXPOSE 8018

CMD ["be-upload"]

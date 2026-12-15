# Build context is the repository root (see .github/workflows/be-mail.yml).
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

RUN --mount=type=cache,target=/usr/local/cargo/registry \
	--mount=type=cache,target=/app/target,id=cargo-target-$TARGETPLATFORM \
	xx-cargo build --release --locked -p be-mail \
	&& cp target/$(xx-cargo --print-target-triple)/release/be-mail /usr/local/bin/be-mail \
	&& xx-verify /usr/local/bin/be-mail

# Stage 2: GeoIP database for open/click locations (DB-IP Lite, CC BY 4.0).
# GEOIP_EDITION=city adds city names (~130 MB) instead of countries (~8 MB).
# Published monthly; fall back to last month early in a month. A failed
# download leaves locations empty instead of failing the build.
FROM --platform=$BUILDPLATFORM debian:bookworm-slim AS geoip
ARG GEOIP_EDITION=country
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
	&& rm -rf /var/lib/apt/lists/* && mkdir -p /geoip && \
	for month in "$(date -u +%Y-%m)" "$(date -u -d "@$(( $(date +%s) - 2678400 ))" +%Y-%m)"; do \
	  curl -sfL "https://download.db-ip.com/free/dbip-${GEOIP_EDITION}-lite-${month}.mmdb.gz" -o /tmp/geo.gz \
	    && gunzip -c /tmp/geo.gz > /geoip/dbip.mmdb && break; \
	done; \
	[ -s /geoip/dbip.mmdb ] || rm -f /geoip/dbip.mmdb; rm -f /tmp/geo.gz

# Stage 3: minimal runtime
FROM debian:bookworm-slim AS runner
RUN apt-get update \
	&& apt-get install -y --no-install-recommends ca-certificates \
	&& rm -rf /var/lib/apt/lists/* \
	&& useradd --system --uid 10001 reloop

COPY --from=builder /usr/local/bin/be-mail /usr/local/bin/be-mail
COPY --from=geoip /geoip /app/geoip
ENV GEOIP_DB_PATH=/app/geoip/dbip.mmdb

ENV NODE_ENV=production
USER reloop
ENV PORT=8015
EXPOSE 8015

CMD ["be-mail"]

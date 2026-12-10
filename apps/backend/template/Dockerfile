FROM oven/bun:1.4.4-alpine AS base

# Stage 1: Install dependencies
FROM base AS deps
WORKDIR /app

# Install Python and build dependencies for native modules
RUN apk add --no-cache python3 make g++

COPY . .
RUN bun --filter=be-template install

# Stage 2: Build the application
FROM base AS builder
WORKDIR /app
# Use ARG for build-time variables that can be overridden
ARG NODE_ENV=production
ENV NODE_ENV=${NODE_ENV}
COPY --from=deps /app/node_modules ./node_modules
COPY . .
RUN bun run --filter=be-template build

# Stage 3: Production server
FROM base AS runner
WORKDIR /app

ENV NODE_ENV=production
ENV PORT=3000
ENV HOSTNAME=0.0.0.0
ENV PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1
ENV CHROMIUM_PATH=/usr/bin/chromium

# System Chromium — Playwright's bundled browser is glibc and will not run on Alpine.
RUN apk add --no-cache \
	chromium \
	nss \
	freetype \
	harfbuzz \
	ca-certificates \
	ttf-freefont

# Copy standalone build
COPY --from=builder /app/apps/backend/template/dist ./dist
COPY --from=builder /app/node_modules ./node_modules
COPY --from=builder /app/packages ./packages
COPY --from=builder /app/package.json ./package.json

EXPOSE 8019

# Run unprivileged: Chromium refuses its sandbox as root. The sandbox also
# needs unprivileged user namespaces, which Docker's default seccomp profile
# blocks; run the container with a seccomp profile that allows them (e.g.
# Chrome's chrome.json) to keep the sandbox. Otherwise the service falls back
# to --no-sandbox and logs a warning (set CHROMIUM_REQUIRE_SANDBOX=1 to fail
# instead).
USER bun

CMD ["bun", "run", "dist/index.js"]

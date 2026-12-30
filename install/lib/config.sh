#!/usr/bin/env bash

ENV_FILE=""
EXISTING_INSTALL=0
REUSE_CONFIG=0
ADMIN_SETUP_KEY=""

env_get() {
	local key="$1" file="$2"
	[ -f "$file" ] || return 1
	sed -n "s/^${key}=\(.*\)$/\1/p" "$file" | tail -1
}

detect_existing_install() {
	ENV_FILE="$INSTALL_DIR/.env"
	[ -f "$ENV_FILE" ] || return 0

	EXISTING_INSTALL=1
	local existing_domain
	existing_domain="$(env_get RELOOP_DOMAIN "$ENV_FILE" || true)"

	heading "Existing Reloop installation detected"
	printf '  Location: %s\n' "$INSTALL_DIR"
	[ -n "$existing_domain" ] && printf '  Domain:   %s\n' "$existing_domain"

	if [ "$NONINTERACTIVE" = "1" ]; then
		case "$EXISTING_ACTION" in
		abort) die "An installation already exists at $INSTALL_DIR (RELOOP_EXISTING=abort)." ;;
		reconfigure) REUSE_CONFIG=0 ;;
		continue) REUSE_CONFIG=1 ;;
		*) die "Set RELOOP_EXISTING to abort, reconfigure or continue for a non-interactive re-run." ;;
		esac
		return 0
	fi

	local choice
	ask_choice choice "How would you like to proceed?" \
		"Abort — change nothing" \
		"Reconfigure — re-ask domain and HTTPS settings, keep data and secrets" \
		"Continue — redeploy with the existing configuration"

	case "$choice" in
	1) die "Aborted. Nothing was changed." ;;
	2) REUSE_CONFIG=0 ;;
	3) REUSE_CONFIG=1 ;;
	esac
}

load_existing_values() {
	local key
	for key in RELOOP_VERSION RELOOP_DOMAIN RELOOP_ADMIN_EMAIL RELOOP_PUBLIC_IP \
		RELOOP_HTTPS RELOOP_EXTERNAL_PROXY RELOOP_PROXY_PORT \
		POSTGRES_DB POSTGRES_USER POSTGRES_PASSWORD REDIS_PASSWORD \
		BETTER_AUTH_SECRET RELOOP_INTERNAL_SECRET TRACKING_SECRET PREFERENCES_SECRET \
		WEBHOOK_ENCRYPTION_KEY WORKBENCH_USER WORKBENCH_PASS S3_ENDPOINT S3_ACCESS_KEY S3_SECRET_KEY \
		S3_BUCKET S3_REGION S3_PUBLIC_URL S3_PRIVATE_BUCKET SETUP_MODE DEFAULT_OTP DNS_RESOLVERS \
		AUTH_INTERNAL_BASE_URL DISABLE_SIGNUP DISABLE_ORG_CREATION \
		RELOOP_API_KEY RELOOP_SENDER_DOMAIN \
		SMTP_HOST SMTP_PORT SMTP_USER SMTP_PASSWORD SMTP_SECURE \
		APP_NAME; do
		local value
		value="$(env_get "$key" "$ENV_FILE" || true)"
		if [ -n "$value" ]; then
			printf -v "PRESERVED_$key" '%s' "$value"
		fi
	done
}

preserved_or_new() {
	local key="$1" generator="$2" length="$3"
	local ref="PRESERVED_$key"
	if [ -n "${!ref-}" ]; then
		printf -v "$key" '%s' "${!ref}"
	else
		printf -v "$key" '%s' "$("$generator" "$length")"
	fi
}

collect_storage() {
	local fallback=no
	[ -n "${PRESERVED_S3_ENDPOINT:-}" ] && fallback=yes

	ask_yes_no RELOOP_S3 \
		"Configure S3-compatible object storage (needed for file uploads)" "$fallback"

	if [ "$RELOOP_S3" != "yes" ]; then
		STORAGE_ENABLED=no
		COMPOSE_PROFILES=""
		S3_ENDPOINT=""
		S3_ACCESS_KEY=""
		S3_SECRET_KEY=""
		S3_BUCKET=""
		S3_REGION=""
		S3_PUBLIC_URL=""
		S3_PRIVATE_BUCKET=""
		return 0
	fi

	STORAGE_ENABLED=yes
	COMPOSE_PROFILES=storage

	ask S3_ENDPOINT "S3 endpoint URL" \
		"e.g. https://s3.eu-central-1.amazonaws.com" \
		"${PRESERVED_S3_ENDPOINT:-}" valid_url \
		"Enter a full URL including https://"
	ask S3_ACCESS_KEY "S3 access key" "" \
		"${PRESERVED_S3_ACCESS_KEY:-}" valid_any ""
	ask S3_SECRET_KEY "S3 secret key" "" \
		"${PRESERVED_S3_SECRET_KEY:-}" valid_any ""
	ask S3_BUCKET "S3 bucket" "" \
		"${PRESERVED_S3_BUCKET:-reloop-uploads}" valid_any ""
	ask S3_REGION "S3 region" "" \
		"${PRESERVED_S3_REGION:-us-east-1}" valid_any ""
	ask_optional S3_PUBLIC_URL "Public URL for files" \
		"Leave empty if the endpoint serves files publicly; required for Cloudflare R2" \
		"${PRESERVED_S3_PUBLIC_URL:-}" valid_url \
		"Enter a full URL including https://"
	ask_optional S3_PRIVATE_BUCKET "Private bucket for contact exports" \
		"Leave empty to keep them in $S3_BUCKET; needed for Cloudflare R2, where that whole bucket is public" \
		"${PRESERVED_S3_PRIVATE_BUCKET:-}" valid_any ""
}

collect_configuration() {
	STORAGE_ENABLED=no
	COMPOSE_PROFILES=""
	S3_ENDPOINT="${S3_ENDPOINT:-}"
	S3_ACCESS_KEY="${S3_ACCESS_KEY:-}"
	S3_SECRET_KEY="${S3_SECRET_KEY:-}"
	S3_BUCKET="${S3_BUCKET:-}"
	S3_REGION="${S3_REGION:-}"
	S3_PUBLIC_URL="${S3_PUBLIC_URL:-}"
	S3_PRIVATE_BUCKET="${S3_PRIVATE_BUCKET:-}"

	if [ "$EXISTING_INSTALL" = "1" ]; then
		load_existing_values
	fi

	if [ "$REUSE_CONFIG" = "1" ]; then
		local key
		for key in RELOOP_DOMAIN RELOOP_ADMIN_EMAIL RELOOP_HTTPS RELOOP_PUBLIC_IP \
			RELOOP_EXTERNAL_PROXY RELOOP_PROXY_PORT \
			POSTGRES_DB POSTGRES_USER S3_ENDPOINT S3_ACCESS_KEY S3_SECRET_KEY \
			S3_BUCKET S3_REGION S3_PUBLIC_URL S3_PRIVATE_BUCKET; do
			local ref="PRESERVED_$key"
			[ -n "${!ref-}" ] && printf -v "$key" '%s' "${!ref}"
		done
		if [ -n "$S3_ENDPOINT" ]; then
			STORAGE_ENABLED=yes
			COMPOSE_PROFILES=storage
		fi
		step "Using the existing configuration"
		ok "Domain: $RELOOP_DOMAIN"
		ok "TLS contact email: $RELOOP_ADMIN_EMAIL"
	else
		step "Configuration"

		ask RELOOP_DOMAIN "Primary Reloop domain" \
			"The hostname Reloop will be served on, e.g. reloop.example.com" \
			"${PRESERVED_RELOOP_DOMAIN:-}" valid_hostname \
			"Enter a bare hostname — no scheme, no path, no port. Example: reloop.example.com"

		ask RELOOP_ADMIN_EMAIL "TLS contact email" \
			"Where Let's Encrypt sends certificate expiry and renewal-failure notices" \
			"${PRESERVED_RELOOP_ADMIN_EMAIL:-}" valid_email \
			"Enter a valid email address, e.g. admin@example.com"

		ask POSTGRES_DB "Database name" "" \
			"${PRESERVED_POSTGRES_DB:-reloop}" valid_pg_identifier \
			"Use lowercase letters, digits and underscores, starting with a letter."

		ask POSTGRES_USER "Database user" "" \
			"${PRESERVED_POSTGRES_USER:-reloop}" valid_pg_identifier \
			"Use lowercase letters, digits and underscores, starting with a letter."

		ask_yes_no RELOOP_EXTERNAL_PROXY "Run behind an existing reverse proxy" \
			"${PRESERVED_RELOOP_EXTERNAL_PROXY:-no}"

		if [ "$RELOOP_EXTERNAL_PROXY" = "yes" ]; then
			ask RELOOP_PROXY_PORT "Local port for your reverse proxy" \
				"Reloop listens on 127.0.0.1 at this port; your proxy forwards to it" \
				"${PRESERVED_RELOOP_PROXY_PORT:-8080}" valid_port \
				"Enter a port number between 1 and 65535."
			ask_yes_no RELOOP_HTTPS "Does your proxy serve Reloop over HTTPS" \
				"${PRESERVED_RELOOP_HTTPS:-yes}"
		else
			ask_yes_no RELOOP_HTTPS "Configure automatic HTTPS" "${PRESERVED_RELOOP_HTTPS:-yes}"
		fi

		collect_storage
	fi

	if [ "$EXISTING_INSTALL" = "1" ] && [ -n "${PRESERVED_POSTGRES_USER:-}" ] &&
		{ [ "$POSTGRES_USER" != "$PRESERVED_POSTGRES_USER" ] ||
			[ "$POSTGRES_DB" != "${PRESERVED_POSTGRES_DB:-}" ]; }; then
		die "The database name and user cannot be changed on an existing installation." \
			"The current database is $PRESERVED_POSTGRES_DB owned by $PRESERVED_POSTGRES_USER." \
			"Keep those values, or start from a clean server."
	fi

	RELOOP_VERSION="${RELOOP_VERSION:-${PRESERVED_RELOOP_VERSION:-latest}}"
	RELOOP_TRACKING_HOST="link.$RELOOP_DOMAIN"
	RELOOP_INBOUND_HOST="inbound.$RELOOP_DOMAIN"

	RELOOP_EXTERNAL_PROXY="${RELOOP_EXTERNAL_PROXY:-no}"
	if [ "$RELOOP_EXTERNAL_PROXY" = "yes" ]; then
		RELOOP_PROXY_PORT="${RELOOP_PROXY_PORT:-8080}"
		REQUIRED_PORTS=("$RELOOP_PROXY_PORT" 25 465 587)
		PORT_PURPOSE[$RELOOP_PROXY_PORT]="HTTP upstream for your reverse proxy"
	fi

	if [ "$RELOOP_HTTPS" = "yes" ]; then
		RELOOP_SCHEME="https"
	else
		RELOOP_SCHEME="http"
	fi

	if [ "$RELOOP_HTTPS" = "yes" ] && [ "$RELOOP_EXTERNAL_PROXY" != "yes" ]; then
		RELOOP_SITE_ADDRESS="$RELOOP_DOMAIN"
		RELOOP_TRACKING_SITE_ADDRESS="$RELOOP_TRACKING_HOST"
	else
		RELOOP_SITE_ADDRESS="http://$RELOOP_DOMAIN"
		RELOOP_TRACKING_SITE_ADDRESS="http://$RELOOP_TRACKING_HOST"
	fi

	preserved_or_new POSTGRES_PASSWORD gen_secret 32
	preserved_or_new REDIS_PASSWORD gen_secret 32
	preserved_or_new BETTER_AUTH_SECRET gen_secret 48
	preserved_or_new RELOOP_INTERNAL_SECRET gen_secret 48
	preserved_or_new TRACKING_SECRET gen_secret 48
	preserved_or_new PREFERENCES_SECRET gen_secret 48
	preserved_or_new WEBHOOK_ENCRYPTION_KEY gen_hex 32
	if [ "$EXISTING_INSTALL" = "1" ]; then
		SETUP_MODE="${PRESERVED_SETUP_MODE:-false}"
	else
		SETUP_MODE="${PRESERVED_SETUP_MODE:-true}"
	fi
	WORKBENCH_USER="${PRESERVED_WORKBENCH_USER:-admin}"
	preserved_or_new WORKBENCH_PASS gen_secret 32
	DEFAULT_OTP="${PRESERVED_DEFAULT_OTP:-}"
	DNS_RESOLVERS="${PRESERVED_DNS_RESOLVERS:-8.8.8.8,8.8.4.4}"
	AUTH_INTERNAL_BASE_URL="${PRESERVED_AUTH_INTERNAL_BASE_URL:-}"
	DISABLE_SIGNUP="${PRESERVED_DISABLE_SIGNUP:-false}"
	DISABLE_ORG_CREATION="${PRESERVED_DISABLE_ORG_CREATION:-false}"
	RELOOP_API_KEY="${PRESERVED_RELOOP_API_KEY:-}"
	RELOOP_SENDER_DOMAIN="${PRESERVED_RELOOP_SENDER_DOMAIN:-}"
	SMTP_HOST="${PRESERVED_SMTP_HOST:-}"
	SMTP_PORT="${PRESERVED_SMTP_PORT:-587}"
	SMTP_USER="${PRESERVED_SMTP_USER:-}"
	SMTP_PASSWORD="${PRESERVED_SMTP_PASSWORD:-}"
	SMTP_SECURE="${PRESERVED_SMTP_SECURE:-false}"
	APP_NAME="${PRESERVED_APP_NAME:-Reloop}"
}

write_env_file() {
	step "Generating secure configuration..."

	local tmp
	tmp="$(mktemp "$INSTALL_DIR/.env.new.XXXXXX")"
	chmod 600 "$tmp"

	cat >"$tmp" <<EOF
# Reloop production configuration — generated by the Reloop self-host installer.
# This file holds every credential for this deployment. Keep it at mode 0600
# and back it up: losing it means losing access to the encrypted data.

RELOOP_VERSION=$RELOOP_VERSION
RELOOP_DOMAIN=$RELOOP_DOMAIN
RELOOP_TRACKING_HOST=$RELOOP_TRACKING_HOST
RELOOP_INBOUND_HOST=$RELOOP_INBOUND_HOST
RELOOP_ADMIN_EMAIL=$RELOOP_ADMIN_EMAIL
RELOOP_PUBLIC_IP=$RELOOP_PUBLIC_IP
RELOOP_HTTPS=$RELOOP_HTTPS
RELOOP_EXTERNAL_PROXY=$RELOOP_EXTERNAL_PROXY
RELOOP_PROXY_PORT=$RELOOP_PROXY_PORT
RELOOP_SITE_ADDRESS=$RELOOP_SITE_ADDRESS
RELOOP_TRACKING_SITE_ADDRESS=$RELOOP_TRACKING_SITE_ADDRESS
RELOOP_ACME_EMAIL=$RELOOP_ADMIN_EMAIL

NODE_ENV=production
SELF_HOSTED=true

# Your company name for system email: the sender name, the subjects and the
# message bodies. Anything other than Reloop is shown as
# "Self-hosted Reloop × APP_NAME". The logo is served from BASE_URL, so
# replace that asset too if you rebrand.
APP_NAME=$APP_NAME

BASE_URL=$RELOOP_SCHEME://$RELOOP_DOMAIN

# Origin the services use to validate sessions with each other. Empty means
# they call BASE_URL, which goes back out through the proxy. Set it to
# http://auth:8000 if that round trip fails and protected routes answer 401
# after a successful login.
AUTH_INTERNAL_BASE_URL=$AUTH_INTERNAL_BASE_URL
HOST_DOMAIN=$RELOOP_DOMAIN
TRACKING_DOMAIN=$RELOOP_TRACKING_HOST
TRACKING_BASE_URL=$RELOOP_SCHEME://$RELOOP_TRACKING_HOST
INBOUND_HOSTNAME=$RELOOP_INBOUND_HOST

# Hostname your senders connect to for SMTP submission. Used as the relay's
# own EHLO name and shown in the dashboard's SMTP credentials and code
# examples. Change it if submission runs on a different host than the
# dashboard, then restart smtp and dashboard.
SMTP_HOSTNAME=$RELOOP_DOMAIN
DKIM_SELECTOR=reloop

POSTGRES_DB=$POSTGRES_DB
POSTGRES_USER=$POSTGRES_USER
POSTGRES_PASSWORD=$POSTGRES_PASSWORD
PG_URL=postgresql://$POSTGRES_USER:$POSTGRES_PASSWORD@postgres:5432/$POSTGRES_DB

REDIS_PASSWORD=$REDIS_PASSWORD
REDIS_URL=redis://:$REDIS_PASSWORD@redis:6379

NATS_URL=nats://nats:4222

COMPOSE_PROFILES=$COMPOSE_PROFILES
S3_ENDPOINT=$S3_ENDPOINT
S3_ACCESS_KEY=$S3_ACCESS_KEY
S3_SECRET_KEY=$S3_SECRET_KEY
S3_BUCKET=$S3_BUCKET
S3_REGION=$S3_REGION
S3_PUBLIC_URL=$S3_PUBLIC_URL
S3_PRIVATE_BUCKET=$S3_PRIVATE_BUCKET
S3_FORCE_PATH_STYLE=true

BETTER_AUTH_SECRET=$BETTER_AUTH_SECRET
RELOOP_INTERNAL_SECRET=$RELOOP_INTERNAL_SECRET
TRACKING_SECRET=$TRACKING_SECRET
PREFERENCES_SECRET=$PREFERENCES_SECRET
WEBHOOK_ENCRYPTION_KEY=$WEBHOOK_ENCRYPTION_KEY

# First-run administrator setup. While SETUP_MODE is true and the key file
# still holds a key, /dashboard/setup accepts that key once to create the
# administrator account. Finishing setup empties the key file and sets
# SETUP_MODE to false. Both paths are bind-mounted into the auth container,
# so edit them here rather than inside the container.
SETUP_MODE=$SETUP_MODE
ADMIN_SETUP_KEY_FILE=/run/reloop/admin-setup.key
RELOOP_ENV_FILE=/run/reloop/.env

# Basic auth for the queue dashboard at https://$RELOOP_DOMAIN/api/workflow/jobs.
WORKBENCH_USER=$WORKBENCH_USER
WORKBENCH_PASS=$WORKBENCH_PASS

# Fixed sign-in code, empty on new installations because the first account is
# created through /dashboard/setup instead. It is only honoured while setup is
# still open (SETUP_MODE=true and no account yet); once any account exists it
# is ignored, sign-in codes are random and emailed, and auth logs a warning.
# Installations upgraded from an older installer keep the value they were
# given; remove it (and restart) and make sure your own domain sends mail.
DEFAULT_OTP=$DEFAULT_OTP

# Close registration once your own accounts exist. Blocks every sign-up path —
# password, email code and social — except addresses holding a pending
# organization invitation. Existing users keep signing in.
DISABLE_SIGNUP=$DISABLE_SIGNUP

# Stop anyone creating further organizations. Existing organizations, their
# members and invitations are unaffected.
DISABLE_ORG_CREATION=$DISABLE_ORG_CREATION

# How system email leaves the box: sign-in codes, invitations, billing alerts.
# Pick ONE. With neither set the email service refuses to send and logs why,
# because Mailpit is a development-only target and is not running here.
#
#   1. Through Reloop itself, once you have verified a sending domain:
#      set RELOOP_API_KEY to an API key of the organization that owns
#      RELOOP_SENDER_DOMAIN, and set RELOOP_SENDER_DOMAIN to that domain.
#   2. Through any SMTP server you already have (Postmark, SES, your own):
#      set SMTP_HOST, and SMTP_USER/SMTP_PASSWORD if it needs credentials.
#      SMTP_SECURE=true means implicit TLS, normally with SMTP_PORT=465.
#
# Until one is configured, Reloop cannot send sign-in codes or invitations.
RELOOP_API_KEY=$RELOOP_API_KEY
RELOOP_SENDER_DOMAIN=$RELOOP_SENDER_DOMAIN
SMTP_HOST=$SMTP_HOST
SMTP_PORT=$SMTP_PORT
SMTP_USER=$SMTP_USER
SMTP_PASSWORD=$SMTP_PASSWORD
SMTP_SECURE=$SMTP_SECURE

KUMOMTA_MIN_FREE_SPACE=5%
KUMOMTA_MIN_FREE_INODES=0
KUMOMTA_RSPAMD_URL=http://spam:11333/checkv2
KUMOMTA_CHECK_RECIPIENT_URL=http://domain:8011/api/domain
KUMOMTA_WEBHOOK_URL=http://domain:8011/api/domain
RSPAMD_REDIS_SERVERS=redis:6379
RSPAMD_REDIS_PASSWORD=$REDIS_PASSWORD

# Upstream resolvers used for DKIM/SPF/DMARC/MX verification. Domain checks
# query these directly instead of the host resolver, which is often unreachable
# from the container network. Set your own if outbound UDP/53 to these is blocked.
DNS_RESOLVERS=$DNS_RESOLVERS
EOF

	if [ -f "$ENV_FILE" ] && ! cmp -s "$tmp" "$ENV_FILE"; then
		local backup
		backup="$INSTALL_DIR/.env.backup.$(date +%Y%m%d%H%M%S)"
		cp -p "$ENV_FILE" "$backup"
		chmod 600 "$backup"
		info "Previous configuration saved to $(basename "$backup")"
	fi

	mv "$tmp" "$ENV_FILE"
	chown root:root "$ENV_FILE"
	chmod 600 "$ENV_FILE"
	ok "Wrote $ENV_FILE (root-only, 0600)"
}

write_admin_setup_key() {
	local key_file="$INSTALL_DIR/admin-setup.key"

	if [ "$SETUP_MODE" != "true" ]; then
		ADMIN_SETUP_KEY=""
		[ -f "$key_file" ] || install -m 0600 -o root -g root /dev/null "$key_file"
		return 0
	fi

	if [ -n "${ADMIN_SETUP_KEY_OVERRIDE:-}" ]; then
		ADMIN_SETUP_KEY="$ADMIN_SETUP_KEY_OVERRIDE"
	elif [ -f "$key_file" ]; then
		ADMIN_SETUP_KEY="$(tr -d '[:space:]' <"$key_file" || true)"
		if [ -n "$ADMIN_SETUP_KEY" ]; then
			chown root:root "$key_file"
			chmod 600 "$key_file"
			ok "Kept existing $key_file (root-only, 0600)"
			return 0
		fi
		ADMIN_SETUP_KEY="$(gen_secret 40)"
	else
		ADMIN_SETUP_KEY="$(gen_secret 40)"
	fi

	local tmp
	tmp="$(mktemp "$INSTALL_DIR/.admin-setup.key.XXXXXX")"
	chmod 600 "$tmp"
	printf '%s\n' "$ADMIN_SETUP_KEY" >"$tmp"
	mv "$tmp" "$key_file"
	chown root:root "$key_file"
	chmod 600 "$key_file"
	ok "Wrote $key_file (root-only, 0600)"
}

install_asset() {
	local src="$1" dest="$2" mode="$3"
	if [ -f "$dest" ] && ! cmp -s "$src" "$dest"; then
		cp -p "$dest" "$dest.backup.$(date +%Y%m%d%H%M%S)"
		info "Local changes to $(basename "$dest") saved alongside it"
	fi
	install -m "$mode" -o root -g root "$src" "$dest"
}

write_stack_files() {
	if [ "$RELOOP_EXTERNAL_PROXY" = "yes" ]; then
		local compose_file
		compose_file="$(mktemp -t reloop-compose.XXXXXX)"
		sed -e 's|- "80:80"|- "127.0.0.1:${RELOOP_PROXY_PORT}:80"|' -e '/- "443:443/d' \
			"$ASSET_DIR/templates/docker-compose.yml" >"$compose_file"
		install_asset "$compose_file" "$INSTALL_DIR/docker-compose.yml" 0644
		rm -f "$compose_file"
	else
		install_asset "$ASSET_DIR/templates/docker-compose.yml" "$INSTALL_DIR/docker-compose.yml" 0644
	fi

	if [ "$RELOOP_HTTPS" = "yes" ] && [ "$RELOOP_EXTERNAL_PROXY" != "yes" ]; then
		install_asset "$ASSET_DIR/templates/Caddyfile" "$INSTALL_DIR/Caddyfile" 0644
	else
		install_asset "$ASSET_DIR/templates/Caddyfile.http" "$INSTALL_DIR/Caddyfile" 0644
	fi

	install -m 0755 -o root -g root "$ASSET_DIR/templates/reloop" /usr/local/bin/reloop
	ok "Wrote docker-compose.yml, Caddyfile and the reloop command"
}

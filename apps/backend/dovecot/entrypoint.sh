#!/bin/bash
# Starts Dovecot after finding a TLS certificate for IMAP_HOSTNAME, then
# re-checks the certificate every 5 minutes and reloads Dovecot on renewal.
set -euo pipefail

TLS_DIR=/etc/dovecot/tls
STATE_DIR=/var/lib/dovecot
REFRESH_SECONDS=${TLS_REFRESH_SECONDS:-300}

log() { echo "[entrypoint] $*"; }

# PG_URL (postgres://user:password@host:port/db?sslmode=...), as the other
# services take it, fills any PG* variable that is not set.
urldecode() {
	local s=${1//\\/\\\\}
	printf '%b' "${s//%/\\x}"
}
if [ -n "${PG_URL:-}" ]; then
	pg_re='^postgres(ql)?://([^:@/]+)(:([^@]*))?@([^:/?]+)(:([0-9]+))?/([^?]+)(\?(.*))?$'
	if ! [[ $PG_URL =~ $pg_re ]]; then
		log "PG_URL is not a postgres:// URL"
		exit 1
	fi
	: "${PGUSER:=$(urldecode "${BASH_REMATCH[2]}")}"
	: "${PGPASSWORD:=$(urldecode "${BASH_REMATCH[4]}")}"
	: "${PGHOST:=${BASH_REMATCH[5]}}"
	: "${PGPORT:=${BASH_REMATCH[7]:-5432}}"
	: "${PGDATABASE:=$(urldecode "${BASH_REMATCH[8]}")}"
	if [[ ${BASH_REMATCH[10]:-} =~ (^|&)sslmode=([a-z-]+) ]]; then
		: "${PGSSLMODE:=${BASH_REMATCH[2]}}"
	fi
	export PGUSER PGPASSWORD PGHOST PGPORT PGDATABASE
	[ -n "${PGSSLMODE:-}" ] && export PGSSLMODE
	unset PG_URL
fi

for var in IMAP_HOSTNAME RELOOP_AUTH_URL PGHOST PGUSER PGPASSWORD PGDATABASE DOVEADM_API_KEY; do
	if [ -z "${!var:-}" ]; then
		log "$var is required"
		exit 1
	fi
done
MAIL_QUOTA=${MAIL_QUOTA:-5G}
IMAP_HOSTNAME=$(echo "$IMAP_HOSTNAME" | tr '[:upper:]' '[:lower:]')
export IMAP_HOSTNAME

# These values are written into Dovecot config, so they must be plain tokens.
must_match() {
	if ! [[ $2 =~ $3 ]]; then
		log "$1 has an invalid value: $2"
		exit 1
	fi
}
must_match IMAP_HOSTNAME "$IMAP_HOSTNAME" '^[a-z0-9]([a-z0-9.-]*[a-z0-9])?$'
must_match MAIL_QUOTA "$MAIL_QUOTA" '^[0-9]+ ?[KMGT]?$'
must_match PGHOST "$PGHOST" '^[A-Za-z0-9._-]+$'
must_match PGUSER "$PGUSER" '^[A-Za-z0-9._-]+$'
must_match PGDATABASE "$PGDATABASE" '^[A-Za-z0-9._-]+$'
must_match DOVEADM_API_KEY "$DOVEADM_API_KEY" '^[A-Za-z0-9_-]{32,}$'

mkdir -p /srv/vmail "$STATE_DIR" "$TLS_DIR" /etc/dovecot/local.d
chown vmail:vmail /srv/vmail
chmod 700 "$TLS_DIR"

# The Postgres password, port and sslmode stay in the environment (PGPASSWORD,
# PGPORT, PGSSLMODE), which libpq reads, so they are never written to disk.
cat >/etc/dovecot/local.d/00-runtime.conf <<EOF
hostname = $IMAP_HOSTNAME
postmaster_address = postmaster@$IMAP_HOSTNAME
quota "User quota" {
  storage_size = $MAIL_QUOTA
}
pgsql $PGHOST {
  parameters {
    user = $PGUSER
    dbname = $PGDATABASE
  }
}
doveadm_api_key = $DOVEADM_API_KEY
EOF
chmod 600 /etc/dovecot/local.d/00-runtime.conf
# The same key logs services in on the internal IMAP listener (reloop-auth.lua).
export MAILSTORE_IMAP_KEY=$DOVEADM_API_KEY
unset DOVEADM_API_KEY

# Local development only: allow LOGIN without TLS on port 143.
if [ "${IMAP_ALLOW_INSECURE_AUTH:-}" = "true" ]; then
	log "WARNING: IMAP_ALLOW_INSECURE_AUTH=true, cleartext logins allowed. Never use in production."
	printf 'auth_allow_cleartext = yes\nssl = yes\n' >/etc/dovecot/local.d/10-insecure.conf
else
	rm -f /etc/dovecot/local.d/10-insecure.conf
fi

# ─── TLS certificate ─────────────────────────────────────────────────

# Prints "<cert path> <key path>" when the pair is readable and matches.
pair_ok() {
	[ -r "$1" ] && [ -r "$2" ] || return 1
	local c k
	c=$(openssl x509 -in "$1" -noout -pubkey 2>/dev/null | openssl sha256) || return 1
	k=$(openssl pkey -in "$2" -pubout 2>/dev/null | openssl sha256) || return 1
	[ -n "$c" ] && [ "$c" = "$k" ]
}

# Traefik acme.json: the certificate whose main name or SANs match the host,
# exactly or by wildcard; the one that expires last when several match.
from_acme_json() {
	local file=$1 out=$2 wildcard="*.${IMAP_HOSTNAME#*.}" best_end=0 i=0
	[ -r "$file" ] || return 1
	local entries
	entries=$(jq -c --arg h "$IMAP_HOSTNAME" --arg w "$wildcard" '
		[.. | objects | select(has("Certificates")) | .Certificates[]?
		 | select(((.domain.main // "") | ascii_downcase) as $m
		          | ([$m] + ((.domain.sans // []) | map(ascii_downcase)))
		          | any(. == $h or . == $w))
		 | {c: .certificate, k: .key}] | .[]' "$file" 2>/dev/null) || return 1
	[ -n "$entries" ] || return 1
	while IFS= read -r entry; do
		i=$((i + 1))
		echo "$entry" | jq -r .c | base64 -d >"$out/acme-$i.crt" 2>/dev/null || continue
		echo "$entry" | jq -r .k | base64 -d >"$out/acme-$i.key" 2>/dev/null || continue
		pair_ok "$out/acme-$i.crt" "$out/acme-$i.key" || continue
		local end
		end=$(date -d "$(openssl x509 -in "$out/acme-$i.crt" -noout -enddate | cut -d= -f2)" +%s 2>/dev/null) || continue
		if [ "$end" -gt "$best_end" ]; then
			best_end=$end
			cp "$out/acme-$i.crt" "$out/cert.pem"
			cp "$out/acme-$i.key" "$out/key.pem"
		fi
	done <<<"$entries"
	[ "$best_end" -gt 0 ]
}

# On self-host installations without a proxy certificate, use a per-install
# CA. Its signing key stays in Dovecot state; only the public DER certificate
# is exported to the read-only trust volume used by mail and inbox.
local_ca_cert() (
	set -e
	umask 077
	local state="$STATE_DIR/selfhost-tls" trust="$IMAP_TLS_TRUST_DIR"
	mkdir -p "$state" "$trust" || return 1
	chmod 700 "$state" || return 1
	chmod 755 "$trust" || return 1

	if ! pair_ok "$state/ca.pem" "$state/ca.key" ||
		! openssl x509 -in "$state/ca.pem" -checkend 2592000 -noout >/dev/null; then
		openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 3650 \
			-subj "/CN=Reloop self-host mail store CA" \
			-addext "basicConstraints=critical,CA:TRUE" \
			-addext "keyUsage=critical,keyCertSign,cRLSign" \
			-keyout "$state/ca.key" -out "$state/ca.pem" 2>/dev/null || return 1
		rm -f "$state/cert.pem" "$state/key.pem" || return 1
	fi
	if ! pair_ok "$state/cert.pem" "$state/key.pem" ||
		! openssl x509 -in "$state/cert.pem" -checkend 604800 -noout >/dev/null ||
		! openssl verify -CAfile "$state/ca.pem" -verify_hostname "$IMAP_HOSTNAME" "$state/cert.pem" >/dev/null 2>&1; then
		openssl req -new -newkey rsa:2048 -nodes -sha256 \
			-subj "/CN=$IMAP_HOSTNAME" -keyout "$state/key.pem" -out "$state/leaf.csr" 2>/dev/null || return 1
		printf '%s\n' "subjectAltName=DNS:$IMAP_HOSTNAME" "basicConstraints=critical,CA:FALSE" \
			"keyUsage=critical,digitalSignature,keyEncipherment" "extendedKeyUsage=serverAuth" >"$state/leaf.ext" || return 1
		openssl x509 -req -sha256 -days 825 -in "$state/leaf.csr" \
			-CA "$state/ca.pem" -CAkey "$state/ca.key" -set_serial "0x$(openssl rand -hex 16)" \
			-extfile "$state/leaf.ext" -out "$state/cert.pem" 2>/dev/null || return 1
		rm -f "$state/leaf.csr" "$state/leaf.ext" || return 1
	fi

	# Publish only the CA certificate, atomically, with permissions allowing
	# the unprivileged service users to read it.
	openssl x509 -in "$state/ca.pem" -outform DER -out "$state/ca.der" || return 1
	install -m 644 "$state/ca.der" "$trust/.ca.der.new" || return 1
	mv -f "$trust/.ca.der.new" "$trust/ca.der" || return 1
	cp "$state/cert.pem" "$1/cert.pem" || return 1
	cp "$state/key.pem" "$1/key.pem"
)

# Finds a certificate in priority order and copies it to $TLS_DIR.
# Returns 0 when the installed certificate changed.
resolve_cert() {
	local work rc=0
	work=$(mktemp -d)
	install_cert "$work" || rc=$?
	rm -rf "$work"
	return "$rc"
}

install_cert() {
	local work=$1 source=""

	if [ -n "${IMAP_TLS_CERT:-}" ] && pair_ok "${IMAP_TLS_CERT}" "${IMAP_TLS_KEY:-}"; then
		cp "$IMAP_TLS_CERT" "$work/cert.pem"
		cp "$IMAP_TLS_KEY" "$work/key.pem"
		source="IMAP_TLS_CERT"
	elif [ -n "${IMAP_TLS_CERT_DATA:-}" ]; then
		printf '%s\n' "$IMAP_TLS_CERT_DATA" >"$work/cert.pem"
		printf '%s\n' "${IMAP_TLS_KEY_DATA:-}" >"$work/key.pem"
		pair_ok "$work/cert.pem" "$work/key.pem" && source="IMAP_TLS_CERT_DATA"
	fi
	if [ -z "$source" ]; then
		for dir in /certs "/etc/letsencrypt/live/$IMAP_HOSTNAME"; do
			if pair_ok "$dir/fullchain.pem" "$dir/privkey.pem"; then
				cp "$dir/fullchain.pem" "$work/cert.pem"
				cp "$dir/privkey.pem" "$work/key.pem"
				source=$dir
				break
			fi
		done
	fi
	if [ -z "$source" ]; then
		for file in ${IMAP_TLS_ACME_JSON:-} /data/coolify/proxy/acme.json /traefik/acme.json \
			/letsencrypt/acme.json /etc/traefik/acme.json /acme.json; do
			if from_acme_json "$file" "$work"; then
				source=$file
				break
			fi
		done
	fi
	if [ -z "$source" ]; then
		# Caddy keeps <host>/<host>.crt and .key: a plain Caddy deployment
		# (caddy-data mounted at /data) and Coolify's Caddy proxy.
		for root in /data/caddy/certificates \
			/data/coolify/proxy/caddy/data/caddy/certificates \
			/data/coolify/proxy/caddy/certificates /traefik/caddy/certificates; do
			for dir in "$root"/*/"$IMAP_HOSTNAME"; do
				if pair_ok "$dir/$IMAP_HOSTNAME.crt" "$dir/$IMAP_HOSTNAME.key"; then
					cp "$dir/$IMAP_HOSTNAME.crt" "$work/cert.pem"
					cp "$dir/$IMAP_HOSTNAME.key" "$work/key.pem"
					source=$dir
					break 2
				fi
			done
		done
	fi
	if [ -z "$source" ] && [ -n "${IMAP_TLS_TRUST_DIR:-}" ]; then
		local_ca_cert "$work" || { log "Could not generate the local mail-store CA"; return 1; }
		source="local-ca"
	fi
	if [ -z "$source" ]; then
		local self="$STATE_DIR/selfsigned"
		if ! pair_ok "$self/cert.pem" "$self/key.pem"; then
			mkdir -p "$self"
			openssl req -x509 -newkey rsa:2048 -nodes -days 825 -subj "/CN=$IMAP_HOSTNAME" \
				-addext "subjectAltName=DNS:$IMAP_HOSTNAME" \
				-keyout "$self/key.pem" -out "$self/cert.pem" 2>/dev/null
		fi
		cp "$self/cert.pem" "$work/cert.pem"
		cp "$self/key.pem" "$work/key.pem"
		source="self-signed"
	fi

	if cmp -s "$work/cert.pem" "$TLS_DIR/fullchain.pem" && cmp -s "$work/key.pem" "$TLS_DIR/privkey.pem"; then
		return 1
	fi
	install -m 644 "$work/cert.pem" "$TLS_DIR/fullchain.pem"
	install -m 600 "$work/key.pem" "$TLS_DIR/privkey.pem"
	if [ "$source" = "self-signed" ]; then
		log "WARNING: no certificate found for $IMAP_HOSTNAME, using a self-signed one (mail apps will warn)"
	elif [ "$source" = "local-ca" ]; then
		log "WARNING: using the local mail-store CA for $IMAP_HOSTNAME (external mail apps need a trusted public certificate)"
	else
		log "TLS certificate for $IMAP_HOSTNAME loaded from $source"
	fi
	return 0
}

resolve_cert || true

doveconf -n >/dev/null
sievec /etc/dovecot/sieve/before.sieve

/dovecot/sbin/dovecot -F &
dovecot_pid=$!

stop() {
	kill -TERM "$dovecot_pid" 2>/dev/null || true
	wait "$dovecot_pid" 2>/dev/null || true
	exit 0
}
trap stop TERM INT

while kill -0 "$dovecot_pid" 2>/dev/null; do
	sleep "$REFRESH_SECONDS" &
	wait $! || true
	if resolve_cert; then
		doveadm reload || log "doveadm reload failed"
	fi
done

wait "$dovecot_pid"

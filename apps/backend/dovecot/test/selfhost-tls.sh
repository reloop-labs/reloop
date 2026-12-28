#!/usr/bin/env bash
# Exercise the entrypoint's local CA generation without starting Docker.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Load just the helpers; the entrypoint itself starts Dovecot.
source <(sed -n '/^pair_ok() {$/,/^}$/p; /^local_ca_cert() ($/,/^)/p' entrypoint.sh)
STATE_DIR="$work/state"
IMAP_TLS_TRUST_DIR="$work/trust"
IMAP_HOSTNAME=mail.example.test
mkdir "$work/first" "$work/second" "$work/third"
local_ca_cert "$work/first"
openssl x509 -inform DER -in "$IMAP_TLS_TRUST_DIR/ca.der" -out "$work/ca.pem"
openssl verify -CAfile "$work/ca.pem" -purpose sslserver -verify_hostname "$IMAP_HOSTNAME" "$work/first/cert.pem"
if openssl verify -CAfile "$work/ca.pem" -verify_hostname wrong.example.test "$work/first/cert.pem" >/dev/null 2>&1; then
	echo "Unexpected success for wrong hostname" >&2
	exit 1
fi
if openssl verify "$work/first/cert.pem" >/dev/null 2>&1; then
	echo "Local certificate was unexpectedly trusted without its CA" >&2
	exit 1
fi
# A restart must reuse the CA and leaf, rather than break client trust.
local_ca_cert "$work/second"
cmp "$work/first/cert.pem" "$work/second/cert.pem"
cmp "$work/first/key.pem" "$work/second/key.pem"
# Changing the service hostname must replace the leaf, not the CA.
IMAP_HOSTNAME=new.example.test
local_ca_cert "$work/third"
openssl verify -CAfile "$work/ca.pem" -purpose sslserver -verify_hostname "$IMAP_HOSTNAME" "$work/third/cert.pem"
if cmp -s "$work/first/cert.pem" "$work/third/cert.pem"; then
	echo "Certificate did not change with hostname" >&2
	exit 1
fi
[[ "$(ls -A "$IMAP_TLS_TRUST_DIR")" = ca.der ]]
[[ "$(stat -c %a "$IMAP_TLS_TRUST_DIR/ca.der")" = 644 ]]
[[ "$(stat -c %a "$STATE_DIR/selfhost-tls/ca.key")" = 600 ]]
echo "PASS: trusted local TLS, stable CA, hostname change, wrong host rejected, no private keys exported"

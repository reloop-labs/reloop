FROM dovecot/dovecot:2.4.5-root

RUN apt-get update \
	&& apt-get install -y --no-install-recommends jq \
	&& rm -rf /var/lib/apt/lists/*

# Replace the image's sample config: it ships a static passdb and a TLS key
# that is the same in every copy of the image.
RUN rm -rf /etc/dovecot/conf.d /etc/dovecot/ssl
COPY conf/dovecot.conf /etc/dovecot/dovecot.conf
COPY conf/reloop-auth.lua /etc/dovecot/reloop-auth.lua
COPY conf/reloop-events.lua /etc/dovecot/reloop-events.lua
COPY sieve /etc/dovecot/sieve

COPY entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh

VOLUME ["/srv/vmail", "/var/lib/dovecot"]

# 143 IMAP (STARTTLS), 993 IMAPS, 4190 ManageSieve, 24 LMTP (internal only)
EXPOSE 143 993 4190 24

HEALTHCHECK --interval=30s --timeout=5s --start-period=20s \
	CMD bash -c 'exec 3<>/dev/tcp/127.0.0.1/143 && head -c 4 <&3 | grep -q "\* OK"'

ENTRYPOINT ["/usr/bin/tini", "--", "/entrypoint.sh"]

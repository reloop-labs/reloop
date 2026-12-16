# Pinned: a new KumoMTA release can change config rules (2026.12.14 made
# define_spool require kind), so upgrade on purpose and test first.
FROM ghcr.io/kumocorp/kumomta:2026.12.14-73ab3827

COPY init.lua /opt/kumomta/etc/policy/init.lua
COPY policy /opt/kumomta/etc/policy/policy
COPY entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh

RUN mkdir -p /var/spool/kumomta/data /var/spool/kumomta/meta \
    && chown -R kumod:kumod /var/spool/kumomta/data /var/spool/kumomta/meta

EXPOSE 25 8000

ENTRYPOINT ["/entrypoint.sh"]
CMD ["/opt/kumomta/sbin/kumod", "--policy", "/opt/kumomta/etc/policy/init.lua", "--user", "kumod"]

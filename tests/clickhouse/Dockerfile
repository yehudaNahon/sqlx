ARG VERSION
FROM clickhouse/clickhouse-server:${VERSION}

COPY --chown=clickhouse:clickhouse certs/server.crt certs/ca.crt certs/keys/server.key /etc/clickhouse-server/certs/
COPY clickhouse/config.xml /etc/clickhouse-server/config.d/sqlx.xml

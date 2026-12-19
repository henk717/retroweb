FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates chromium \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY bin/retroweb.com /app/retroweb.com
RUN chmod +x /app/retroweb.com \
    && mkdir -p /app/data \
    && ln -s /app/data/config.toml /app/config.toml

EXPOSE 8080/tcp 2525/tcp 1110/tcp 1143/tcp
EXPOSE 5060/udp 5060/tcp 10000-10100/udp

ENTRYPOINT ["/bin/sh", "/app/retroweb.com", "run"]

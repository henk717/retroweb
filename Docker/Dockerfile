FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates chromium \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY bin/retroweb.com /app/retroweb.com
COPY config.example.toml /app/config.example.toml
RUN chmod +x /app/retroweb.com

EXPOSE 8080 2525 1110 1143

ENTRYPOINT ["/app/retroweb.com", "run", "-c", "/app/data/config.toml"]

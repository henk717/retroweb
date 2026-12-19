# Running RetroWeb with Docker

Place the release executable at `bin/retroweb.com` in the repository root. RetroWeb automatically generates its configuration on first startup inside the persistent `data/` directory. No manual configuration file creation is required. Preserve existing configuration and data when upgrading.

Run one of the following commands from the repository root:

## Regular deployment

    docker compose -f Docker/docker-compose.yml up -d --build

Publishes HTTP/proxy 8080, SMTP 2525, POP3 1110, IMAP 1143, SIP UDP 5060 and RTP UDP 10000-10100.

## SIP-only deployment

    docker compose -f Docker/docker-compose.sip.yml up -d --build

Publishes SIP and RTP externally. HTTP/proxy administration is available on host localhost port 8080. Mail and other unpublished services remain internal. For remote administration, use an SSH tunnel to host port 8080.

## SIP configuration

Enable the SIP server in RetroWeb, configure accounts, and set its advertised IPv4 address to the address reachable by callers. Bind to 0.0.0.0:5060 inside the container. Keep the published UDP RTP range consistent with RetroWeb settings. Forward the same ports through any upstream NAT. Uncomment the TCP mapping only if SIP over TCP is enabled.

## Notes

- Both deployments share the same image, container name and persistent data directory. Stop one before starting the other.
- Restrict public ports to trusted clients where practical. The regular deployment exposes legacy proxy and mail services.
- Use Docker Engine 28 or newer for reliable localhost-only port publishing.
- Chromium is retained for Browservice. No host Docker socket or privileged mode is granted; on-demand legacy Docker sites are not supported by this configuration.
- Back up the data directory securely. Runtime settings may contain credentials and are excluded from the image build context.

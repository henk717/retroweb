# RetroWeb (`bin/retroweb.com`)

The application version is defined in `Cargo.toml` (`[package].version`) and
used automatically by the executable, web pages and protocol headers. For a
release bump, update that version and regenerate `Cargo.lock` with Cargo.

**RetroWeb** is a self-hostable 1990s HTTP/FTP forward proxy (`:8080`), **Browservice** live server-side viewport proxy (`:88`), **SMTP / POP3 / IMAP4rev1** mail server + authentic 1998 Webmail suite (**MSN Hotmail**, **AOL NetMail**, **Prodigy Mail**, **MindSpring PostOffice**), classic 1990s startpage emulator, live RSS/Atom/JSON news wire, upstream **ProtoWeb** + **Wayback Machine** hybrid pipeline, and **Dynamic Legacy Website Simulation Framework** — compiled as a **single-file polyglot Cosmopolitan Actually Portable Executable (`bin/retroweb.com`)** powered by [`rust-ape`](https://github.com/starccy/rust-ape).

Drop `bin/retroweb.com` onto **Linux, macOS, or Windows** (`x86_64` & `aarch64`) and run it directly — zero external asset folders required.

---

## Key Capabilities

### 1. Default Windows Proxy Port `:8080` + Configurable Pipeline Order
RetroWeb listens on **`0.0.0.0:8080`** by default (standard Windows/IE/Netscape LAN proxy port) and executes a hot-configurable resolution pipeline (`pipeline_order` in `config.toml` or Studio):
1. **`local_cache`** — Locally curated/edited sites (`data/sites/<host>/`).
2. **`real_protoweb`** — Queries real upstream ProtoWeb (`wayback.protoweb.org:7851`); automatically detects *"Protoweb - Host Not Found"* / *"Page Not Found"* responses and falls through cleanly.
3. **`archive_org`** — Pulls raw `id_` historical snapshots from the Internet Archive Wayback Machine and caches them to disk. The default target year is selected per request from the browser's Windows User-Agent; unknown clients use `default_era` (1998 by default). Cacheable ProtoWeb responses are stored under `data/cache/protoweb/<domain>/`: eligible requests use the last cached copy if ProtoWeb cannot be reached or the configured backend no longer has the host. A missing host falls through to Wayback only when there is no eligible ProtoWeb copy. Live replies remain authoritative. If the upstream cannot be reached, an anonymous saved copy can satisfy refreshes, ordinary conditional GETs, and cookie-bearing browsers without replaying session state. Range requests, strong preconditions, authorization and request no-store bypass the cache. Private, no-store, cookie-setting and unsupported Vary responses are not cached; gzip/deflate copies are decoded for disk storage without altering the live response. Explicit archive-year routing remains archive-only; automatic archive redirects suppress live ProtoWeb but may use an existing eligible saved ProtoWeb copy. All eligible ProtoWeb responses share a single disk key per exact URL, independent of browser, including Vary: User-Agent. Older per-browser cache files remain readable; on a shared-key miss RetroWeb checks the old key and searches that host’s metadata for another suitable copy, without requiring the search index. Eligible legacy copies are promoted on demand to the shared key by the existing cache write queue; originals are retained. Older checksummed, explicitly public, query-string, noindex and anonymous FTP entries can be shared, while ambiguous legacy HTTP entries without a checksum, public flag or known search exclusion are kept for their original browser. A slow legacy metadata scan continues in the background so it does not block unrelated cache reads.
4. **`browservice`** — For modern unarchived sites when the guest browser is suitably capable (IE 4+, Netscape 4+, RetroZilla, Opera, etc.), redirects to virtual proxy port **`:88`** for live interactive Chromium / Edge WebView2 rendering while keeping real URLs in the guest browser's native address bar.
5. **`raw_live`** — Serves the upstream response unchanged when Browservice is unavailable or the guest browser is not eligible. `live` domain rules such as `en.wikipedia.org` try Browservice first, then use this raw fallback; live-page HTML/CSS/image conversion is disabled.

In Studio > Proxy & Vintage Setup > Domain Routing Rules, choose **raw** for an explicitly native live endpoint. That rule bypasses Browservice and the archive pipeline, preserving request methods, browser headers, cookies and redirects in the normal forward proxy. Explicit year ports, :88, block rules and managed Docker-site overrides retain their precedence; the shared Studio portal does not pass site credentials.

### FTP over the browser proxy

Configure the browser's **FTP proxy** to RetroWeb's HTTP proxy address and port (normally `:8080`). For a plain `ftp://` URL on port 21, RetroWeb first checks `data/ftp/<hostname>/`. If that host folder exists, it is authoritative: a missing file returns 404. Otherwise it tries the enabled ProtoWeb stage, then the original live FTP server. The `noproto.txt` bypass list also applies to FTP. A live FTP directory is listed via passive FTP; downloads are binary-safe and limited to 128 MiB, directory listings to 2 MiB. Four live transfers can run at once. Unsupported or incomplete transfers fail rather than returning truncated files.

The built-in `data/ftp/ftp.retroweb.org/pub/` directory is left empty for your own files. Old unmodified generated README.TXT and WIN95_SETUP.TXT examples are automatically removed; edited copies and all other FTP files are preserved.

The live fallback supports anonymous access and HTTP Basic or FTP-URL username/password for browser-proxied requests. FTP credentials are not forwarded to ProtoWeb or written to request logs. **Plain FTP and HTTP Basic are unencrypted**; use only trusted, isolated networks and do not send valuable passwords. In the shared Studio portal, HTTP Basic is deliberately not reused across FTP destinations. The HTTP gateway is read-only (GET/HEAD): it does not support uploads, FTPS or arbitrary FTP ports. A browser configured to send a non-port-21 FTP URL to this proxy receives an unsupported-port error.

### SOCKS5 restrictions for public PPP access

Place `proxylist.txt` in the configured data directory (normally `data/`) to restrict general PPP Internet access to a SOCKS5 pool. Use one IPv4 `IP:port` per line; blank lines and `#` comments are ignored. Each PPP session randomizes the pool and tries alternate configured endpoints when a connection or SOCKS handshake fails. An empty or unusable list blocks general live access rather than bypassing the proxy.

Built-in PPP/SLIP DNS uses authenticated DNS-over-HTTPS (Cloudflare first, Quad9 fallback) even without a proxy list. When proxy restrictions are enabled, DNS is a narrow exception to the SOCKS transport: the server only contacts those fixed HTTPS resolver endpoints directly, and general connections still use SOCKS exclusively. Ordinary UDP requires a working SOCKS UDP association; DNS over UDP or TCP port 53 is handled by the encrypted resolver instead. The standalone serial-nat CLI retains an explicit legacy --dns override in unrestricted mode. Existing internal intercepted services, local archives, and the trusted ProtoWeb/Archive.org upstreams retain their normal routing. Browservice and other unrestricted direct-live paths remain disabled under the restricted policy. Established connections cannot migrate between proxies; a failed connection must be re-established.

Raw dial profiles **3 (shaped)** and **4 (unshaped)** do not use transparent interception, including when a proxy list is present. No-sites mode, an empty/unreadable list, or a list with no reachable SOCKS5 CONNECT endpoint returns `BUSY` (SIP: 486 Busy Here). A reachable proxy is checked via a SOCKS CONNECT to a fixed public resolver address on port 443; actual destinations can still be refused by the proxy. Otherwise raw connections use the configured SOCKS pool exclusively, with DoH for DNS and no external ICMP forwarding. With no restrictions and no proxy list, raw direct access retains its existing behavior.

### Transparent FTP on PPP

On routed PPP profiles **1 and 2**, direct FTP connections to port **21** are transparently handled by RetroWeb; a browser FTP proxy is not required. The PPP FTP facade uses the same authoritative local host folder → enabled ProtoWeb → live FTP priority and `noproto.txt` bypass. It supports anonymous and username/password access, directory navigation, binary downloads, passive PASV/EPSV and active PORT data connections, and restart offsets. FTP login is accepted by the facade; a live server's credentials are checked when an item is requested. Listings are reconstructed from directory links, so original FTP file sizes, dates and permissions are not retained. It is a **read-only** compatibility gateway: uploads and other modifying FTP commands are not supported. FTPS on port 990 and nonstandard FTP ports are not intercepted; an explicit TLS upgrade on intercepted port 21 is not supported. Raw PPP profiles **3 and 4** bypass FTP interception, as do LAN connections without an explicitly configured FTP proxy.

Safe anonymous ProtoWeb FTP listings and files up to 16 MiB are cached and can be used when the upstream connection fails. HTTP and FTP requests that advertise gzip can use a cached uncompressed representation when identity encoding is acceptable. Gzip/deflate bodies are normalized to identity for offline storage, while live responses retain their original encoding. Forward-proxy requests with cookies never populate shared cache entries; FTP credentials and authorization are never cached. The exact URL must already have been cached; HTTP and FTP share saved copies across browsers. This is not a complete offline copy of ProtoWeb.

### ProtoWeb domain bypass list

Place one domain per line in `<data_dir>/noproto.txt` and/or a gzip-compressed `<data_dir>/noproto.txt.gz`. Both lists are merged, deduplicated and indexed once per RetroWeb run. Keep them unchanged while RetroWeb starts: it checks size and modification time during loading, but cannot guarantee an atomic snapshot against same-size changes with preserved timestamps. Matching is case-insensitive and includes subdomains. Single-label entries such as `com` are ignored; dotted suffixes such as `co.uk` are accepted and match all their subdomains. Comments start with `#`.

A matched hostname is logged at INFO once per run; per-request matches remain available at DEBUG. To bound memory, first-match INFO logs stop after 100,000 distinct hostnames (with a warning); matching still works normally.

**Restart RetroWeb after adding, changing, removing, or repairing either list.** If neither file existed at startup, adding one also requires a restart. The background startup load may take time and memory for very large lists; requests that need the index wait until it is ready. If a present file cannot be read or validated (including a damaged gzip), RetroWeb bypasses ProtoWeb for all domains for that run; repair the file and restart. Bypassing ProtoWeb does not block access: the remaining configured routing stages can still handle the request.

### ProtoWeb sessions and Windows Update Restored

The forward proxy forwards ProtoWeb POST bodies and end-to-end request headers including cookies and range requests, and returns session cookies and related response headers. Confirmed ProtoWeb host-not-found responses are remembered in memory per client IP and User-Agent for 30 minutes of inactivity; this approximates a browser session because older proxy clients do not report when a browser closes. An individual page-not-found or a transient connection error does not blacklist the host. Wayback capture selection is followed only within the archive, and redirects to a different historical site are returned to the browser and routed back through Wayback. Session/private/partial responses are not shared through the disk cache. If a POST cannot be completed, it is not automatically replayed against a different source. Windows Update Restored protocol errors are returned rather than replaced by a fallback site. Responses are currently buffered with a 128 MiB limit; incomplete or oversized responses fail instead of being returned as successful truncated downloads.

The Studio portal uses a shared origin and does not forward site cookies or authentication to arbitrary upstream domains. Use the regular browser/system forward-proxy configuration for session-dependent sites and Windows Update. The built-in ActiveX control and scanning/install flow still depend on the guest OS and the update service; HTTP compatibility alone does not establish update-install success.

### Automatic Wayback year and explicit year ports

By default `auto_era = true` selects the Wayback target year from each browser's reported Windows User-Agent: Windows 3.x/95/NT 4 → 1996; Windows 98/Me/2000 → 1999; Windows XP (NT 5.1 and 5.2) → 2004; Windows Vista and later (NT 6+) → 2007. Windows NT 5.2 is ambiguous between XP x64 and Server 2003 and is treated as XP. Other or unrecognizable clients use `default_era` (1998 by default). A User-Agent can be absent, ambiguous, or spoofed; this does not inspect the actual machine. Wayback can return its nearest available snapshot rather than an exact-year capture.

The selected year applies to the Wayback stage, not ProtoWeb; normal pipeline priority and per-domain era rules are unchanged. A virtual `:1996`–`:2026` year port explicitly requests Wayback and takes priority. For explicit year-port pages, ordinary HTML links, frames, forms and CSS asset URLs retain the selected year (including across sites), as do redirects; scripts that construct URLs dynamically may not. Attachment bodies are not rewritten. Existing explicit nonstandard ports are retained.

The Studio Era selector offers Automatic or a fixed year. A saved browser `rw_era` cookie is a portal-specific override; select Automatic there if an old cookie pins the portal to a year. Set `auto_era = false` and set `default_era` for a fixed global fallback on a fresh configuration, or choose a year in Studio. Existing persisted runtime settings take precedence over configuration file values after first run; Studio changes update them.

### HTTPS interception for vintage clients
RetroWeb terminates browser-side TLS with a locally generated CA and sends intercepted requests through the same routing pipeline as HTTP. Download the public CA at `/__retroweb__/ca.cer`; import it into the vintage client’s Trusted Root store before enabling interception. SSLv3 and 40-bit SSLv3 export compatibility are enabled by default for targeted vintage clients; turn off `https_export40_enabled` to disable the 40-bit path, or turn off `https_sslv3_enabled` to disable all SSLv3. The 40-bit path uses an obsolete OpenSSL 1.0.2u library in the RetroWeb process; SSLv3 and 40-bit encryption are fundamentally insecure. The main proxy listens on `0.0.0.0:8080` by default, so bind and firewall it to an isolated retro-only network. Its private transparent PPP listener is loopback-only, but that does not isolate the main proxy. See IE5 HTTPS diagnostics for test results, configuration precedence, and limits.

The local CA uses 1970 as its validity start (for vintage client clocks) and the end of 2049 as the last UTCTime date, avoiding GeneralizedTime until necessary. On startup, if the installed CA has less than one year remaining, RetroWeb reissues it using the same private key and updates the public certificate on disk; after the UTCTime range it issues a rolling twenty-year certificate. Leaf certificates never outlive their CA. The host clock must be correct, and clients may need to import the renewed public CA because its fingerprint changes. Legacy OS date handling beyond 2049 is not guaranteed. Restart RetroWeb periodically in those late years.


#### Period dial-up link simulation

For PPP dial 1, dial 3 and answer mode, choose the **Shaped PPP line** in Proxy & Vintage Setup. The default is a 56k-era V.90 link (approximately 46.4 kbit/s down and 32 kbit/s up). Dial 2 is unshaped with RetroWeb routing; dial 4 is unshaped raw network access (local network and Internet), like dial 3 without simulation. The simulation models a well-connected local ISP using per-direction serialization, small timing variation, occasional corrected-error delays, and queues that can add latency or overflow during heavy traffic. It does not randomly discard 1% of packets on a healthy line. Legacy manual latency and loss settings are ignored; the line profile handles them automatically. Serial port baud is separate from line rate. The HTTP speed selector is an HTTP-response approximation; it does not shape system ping or all traffic. Avoid enabling a second bandwidth limiter in the virtual COM driver.

On routed PPP (dial 1, dial 2, or answer), Browservice is also available without configuring an explicit browser proxy: visit `http://<domain>:88/` (or the configured Browservice port). Direct viewport TCP packets bypass the PPP bandwidth, delay, jitter, retry and data-queue simulation in both directions; other traffic, including DNS, continues to follow the selected profile. If the browser is configured to send all requests through an explicit HTTP proxy, those port-8080 packets remain shaped; use the routed PPP connection directly for the fast lane. Raw dial 3/4 deliberately bypass RetroWeb interception, including the viewport. HTTP response speed emulation is bypassed for Browservice viewport traffic; it continues to apply to ordinary proxy traffic. The physical or virtual serial link, guest CPU, network and server can still limit speed. Changing viewport enablement or port restarts the modem worker and disconnects an active call.

Generic raw-live cache keys use only the URL and backend, independent of browser negotiation headers (RetroWeb sends a fixed upstream request). Old raw-live keys are promoted on a matching original request; old metadata stores only the final URL, so unrelated legacy hashes cannot safely be guessed. Explicit domain-raw endpoints still retain their negotiation variants because they actually forward browser request headers. Raw-live caching is bypassed for LAN/local destination addresses, local-name suffixes, domains resolving to LAN addresses, and configured LAN backend IPs. Existing raw-cache entries for those destinations are not served. DNS resolution failures for otherwise public names still allow their offline raw cache; this cannot identify a private hostname whose DNS has become unavailable. The exemption is based on the destination, not the visitor's address.

For 16-bit Internet Explorer 5 on Windows 3.1/3.11, the viewport selects a separate legacy client using `document.all` rather than `document.getElementById`, plus named global callbacks, string-based timers and a same-origin action frame for installations without XMLHTTP. Win3.11 copy/cut still requires a working XMLHTTP ActiveX control; when absent the operation fails without cutting. On routed PPP, 32-bit IE uses XMLHTTP for screen checks to avoid the Windows navigation click. Win3.11 retains hidden frames for both screen checks and input, so it may still click. Automated tests emulate absent IE5-era APIs; actual Windows 3.11 behavior still requires testing on the guest. On routed PPP (direct port 88 or the configured Browservice port), IE5 and later use an adaptive viewport: one initial full JPEG is followed by a single dynamically sized region for a small change, or one original full JPEG when the bounding area reaches 40% of the viewport or the region is not substantially smaller. The old regional overlay is covered and replaced, keeping the number of images bounded rather than sending a grid of tiles. Win3.11 keeps the full 1.4-second pause after each automatic image update so IE can process clicks. On later IE, transfer time counts toward the 350 ms interval, with at least 100 ms after each paint. Win3.11 uses longer idle and paint intervals and reduces background action polling to 2.5 seconds to reduce pressure on its single-threaded browser; input wakes the client earlier. Input cancels an obsolete in-flight update on a best-effort basis, and only updates confirmed visible are committed to the baseline. Regions are JPEG-encoded at quality 82 from the existing decoded screenshot, so re-encoding can introduce some additional artifacts; full updates use the original screenshot JPEG. A missing baseline falls back to full frames. This favors bandwidth and responsiveness over animation smoothness. LAN, the web portal and a browser explicitly proxying via the ordinary port 8080 listener keep their prior behavior. Actual performance and old-browser compatibility require testing on the guest.

See dial-up model and historical evidence for the profile assumptions, research, and important limits, including the existing serial NAT's locally synthesized ICMP responses.

#### Modem CONNECT speed

The configured modem baud rate is the RetroWeb-side serial port setting; it is not necessarily the client-side rate. On Windows with a com0com-compatible driver that reports the paired-port speed, RetroWeb queries it when a call starts and reports `CONNECT <speed>`. The query does not add status bytes to the input stream. Unsupported drivers and platforms return plain `CONNECT` rather than inventing a speed. `ATO` repeats the speed reported for the current call. A VM, DOS emulator, or serial bridge may use a fixed host-side rate instead of forwarding the guest application's rate; in that case the paired-port reading is the bridge's setting, not a negotiated phone-line speed. The CONNECT number is informational, not a measured throughput or a speed limiter. Some vintage dialers may need a modem definition that accepts plain `CONNECT` when the peer speed is unavailable.

#### Server-side modem dialing sound

The virtual serial modem plays the supplied 18.6-second recording on the
RetroWeb **server**, then sends `CONNECT` and starts the PPP or custom dial
session. It does not play in the browser or on the vintage client. The WebUI's
Virtual Hayes Modem section has a default-on **Play dial-up sound on server**
checkbox; turn it off for immediate connections. Changes apply without dropping
an existing data session. The same setting is `modem_dial_sound_enabled = false` in `config.toml`;
Web UI changes are saved directly to that file.

On Windows the APE uses the host's WinMM audio device. On macOS it uses
`afplay`; on Linux/BSD it tries `pw-play`, `paplay`, `aplay`, or `aucat`.
The server/container needs an accessible audio device and the corresponding
player. If audio cannot be played, the modem logs a warning and connects without
waiting for a nonexistent sound; no client-side audio is required. Disabling the
sound or stopping the modem while it plays interrupts playback.

#### Classic serial BBS

Dial **5** or the fictional number **+1 (202) 555-0144** on the RetroWeb virtual modem to enter the BBS instead of PPP. These numbers are reserved for the BBS even if a custom route uses them. Callers must log in or sign up; old public handles are not automatically accounts. Password hashes are stored in `data/bbs/accounts.json`, but the serial link itself is unencrypted. Messages and caller names remain public.

The BBS has CP437 ANSI screens, automatic RIPscrip detection and clickable controls, opt-in ANSI Music, bulletins, doors, XMODEM downloads, review-queued uploads and an operator-installed ANSI/ASCII/XBin gallery. Art packs can be copied as folders or ZIPs; none are downloaded automatically. See the BBS setup notes below.

**DOS doors:** The portable build includes a separate DOS emulator and installs RetroWeb Action Arcade automatically; choose `D` in the BBS. Copy `data/bbs-doors/_example-door/` to install your own games. See DOS door setup and limitations. Back up game saves before testing; DOS guests are not a security sandbox.

#### Windows XP: HTTPS over PPP without a browser proxy

Dial profile **1** (shaped) or **2** (unshaped); profile **3** is raw networking and deliberately bypasses RetroWeb interception. Leave the dial-up connection's IE proxy unchecked. Ensure `https_interception_enabled = true`, connect, then visit `http://10.3.3.1/__retroweb__/ca` and download the CA. In IE: Tools → Internet Options → Content → Certificates → Trusted Root Certification Authorities → Import; select the certificate and confirm its fingerprint with the RetroWeb host. Restart IE. Try `https://www.example.com/` and check the RetroWeb log for an HTTPS MITM TLS established message. Check the XP clock and enable TLS 1.0 in Internet Options → Advanced if necessary. This does not require SSLv3; disable `https_sslv3_enabled` when only TLS 1.0 is needed.

For clients such as IE on XP that do not send TLS SNI, intercepted PPP DNS A queries receive a session-local address in **198.18.0.0/15** so RetroWeb knows the requested name before the TLS handshake, including for hostnames sharing an upstream address. Other TCP/UDP ports use the first upstream IPv4 address when available; unresolved names still work for intercepted web traffic but cannot be forwarded to arbitrary services. This affects all A lookups on intercepted profiles, not just HTTPS. DNSSEC validation and applications needing the original A records or multiple addresses are not supported on these profiles; use profile 3 to bypass rewriting and interception (DNS port 53 is still forwarded to the configured upstream resolver). TCP DNS, externally cached DNS, and hosts-file entries cannot supply this name mapping: SNI-capable clients can still use SNI, but non-SNI clients need a fresh UDP A lookup via PPP DNS. Synthetic addresses are session-local and their DNS replies use a zero-second TTL to discourage clients from caching them across reconnects. After upgrading from a build with longer TTLs, run `ipconfig /flushdns` once on XP and restart Messenger and the browser to clear old cached entries. Some applications may still cache independently or ignore the TTL; flush DNS and restart them if stale addresses persist. HTTPS interception covers destination port 443; disabling interception rejects captured port 443 instead of tunneling it. Profile 3 bypasses that capture, but XP's old TLS typically cannot connect directly to modern HTTPS servers.

The CA permits RetroWeb to impersonate sites to that client, and client-facing TLS 1.0/SSLv3 and legacy ciphers are insecure. Use a trusted, isolated retro network and protect the CA private key. This setup modernizes the upstream connection; it does not make XP or its browser safe for sensitive accounts or general Internet use.

### 2. Built-In SMTP / POP3 / IMAP4rev1 Servers + Authentic 1998 Webmail & Signup
Register a free retro e-mail address directly in the browser and use it **both** in authentic 1998 webmail UIs (with embedded archived 1998 GIF graphics) **and** in real vintage desktop mail clients (**Outlook Express**, **Eudora**, **Netscape Messenger**, **Claris Emailer**):
- **MSN Hotmail (`@hotmail.com`)**: `http://www.hotmail.com/` & `http://lc2.law5.hotmail.passport.com/cgi-bin/login`
- **America Online — AOL NetMail (`@aol.com`)**: `http://www.aol.com/netmail` & `http://netmail.aol.com/` (*"You've Got Mail!"*)
- **Prodigy Internet Personal Mail (`@prodigy.net`)**: `http://www.prodigy.com/mail` & `http://mail.prodigy.net/`
- **MindSpring PostOffice (`@mindspring.com`)**: `http://www.mindspring.com/mail` & `http://mail.mindspring.com/`
- **Live Mail Ports**:
  - **SMTP**: `0.0.0.0:2525` (plus `:25` when permitted) — `HELO`/`EHLO`, `AUTH PLAIN`/`LOGIN`, cross-provider local delivery, and `echo@hotmail.com` / `echo@aol.com` / `echo@prodigy.net` auto-responder bots.
  - **POP3**: `0.0.0.0:1110` (plus `:110` when permitted) — `USER`/`PASS`, `STAT`, `LIST`, `UIDL`, `RETR`, `TOP`, `DELE`.
  - **IMAP4rev1**: `0.0.0.0:1143` (plus `:143` when permitted) — `LOGIN`, `LIST`, `SELECT`, `FETCH`/`UID FETCH`, `STORE`, `APPEND`, `EXPUNGE`.

#### External mail and messenger servers over PPP

In Studio's **Control Panel**, enable **Allow external e-mail servers over PPP**
(`ppp_external_mail_enabled = true`) and/or **Allow external messenger servers over PPP**
(`ppp_external_messenger_enabled = true`). Both default to off, preserving legacy
port-wide interception on the profiles that use it. Reconnect PPP after saving.

- Mail: SMTP/POP3/IMAP on Hotmail, AOL/AIM, Prodigy, MindSpring, Yahoo and the
  RetroWeb gateway (including provider subdomains and legacy aliases) still
  reach the local service. Other hosts use ordinary TCP forwarding, including
  on the standard plaintext mail ports. The option also enables scoped mail
  interception on the HTTP-only PPP profile. Submission and encrypted mail
  ports such as 465, 587, 993 and 995 are not downgraded or TLS-terminated.
- Native messenger: original MSN Messenger, AIM and Xfire hostnames on ports
  1863, 5190 and 25999 respectively still reach the local service. Other hosts,
  such as third-party MSN servers, use normal TCP forwarding. The original
  hostname-specific HTTP Messenger/Passport routes are unchanged.
- With a SOCKS5 pool, external connections go through that pool; a failed proxy
  does not fall back to direct Internet or to a local emulation. **Retro services
  only** (or an empty SOCKS pool) takes precedence and keeps the plaintext mail
  and native messenger ports internal on intercepted PPP profiles. Raw PPP
  profiles continue to bypass service interception.

Provider detection uses PPP's session-local UDP DNS A mapping described above.
Use the configured PPP DNS resolver and reconnect/flush cached DNS after changes.
An explicit connection to `10.3.3.1` remains local; other IP-only connections
(or names resolved via TCP DNS or a hosts file) have no provider identity and
are forwarded when the corresponding option is enabled. Vintage mail software
may not support the TLS or authentication modern providers require; forwarding
preserves the original protocol without upgrading it.

### MSN and e-mail chatbots

In Studio's **Control Panel**, enter a bot e-mail address and its **Chat Completions LLM URL**, then choose **Add / Update Bot**. The default is `http://localhost:5001` on the computer running RetroWeb, not the vintage VM. You can supply a model name if your service requires one. RetroWeb appends `/v1/chat/completions` to a base URL; you can also enter `/v1` or a full chat-completions endpoint. Configure an endpoint that accepts the standard `messages` request and returns `choices[0].message.content`. The endpoint must be reachable from the RetroWeb host; API keys are not supported in this first version.

Register a normal local mail account, add the bot address as an MSN contact, and start a conversation; or send a message to that address from the local account via webmail or SMTP. Replies arrive asynchronously. Mail bots only reply to registered local senders. Existing local account addresses and built-in echo/postmaster addresses cannot be used for bots. Changes are saved in `data/bots.json` under the configured data directory. Brief conversation histories are isolated by sender, bot, and transport, kept only in memory, and cleared on restart. Messenger history is also scoped to the individual switchboard conversation: closing it resets that chat's LLM context, and reopening starts fresh without affecting email or other conversations. A lost connection or session timeout also resets it. Persistent memory is not yet implemented.

Optionally upload a PNG character card in Control Panel when saving a bot, or use **Upload / replace card** on an existing bot. PNG files containing V1/V2 `chara` or V3 `ccv3` metadata are accepted (V3 takes priority when both are present), including PNG/ZIP hybrids with extra data after the PNG image. Uploads are limited to 15 MiB; extra trailing ZIP data is ignored. The character name, description, personality, scenario, example dialogue, greeting as context, character system prompt, and post-history instructions are used; the greeting is not automatically sent. `{{char}}` and `{{user}}` are expanded using the character name and sender address. A card's `{{original}}` is replaced with the transport's default instruction. MSN's format/emoticon instruction is always retained even if a card supplies its own system prompt. Creator notes are not sent to the model. The PNG artwork is not yet used as an MSN display picture.

Embedded character lorebooks scan the current and recent messages (default six messages, maximum 25 available history messages). Enabled entries support constant entries, keyword matching, case sensitivity, selective secondary keys, before/after placement, priority and insertion order, regex keys, and bounded recursive matching. Token budgets are approximated as four characters per token and capped; recursive activation is limited to 16 passes. The active entries are recalculated each turn and expire as the triggering messages leave the scan window. V3 decorators, extra assets, nonbasic V3 macros, alternate-greeting selection and separate/global lorebooks are not supported; V3 imports show a warning. Character images and extensions are not sent to the LLM. A card is stored in `bots.json`; replacing or removing one clears that bot's in-memory conversations.

**Privacy:** message text, temporary conversation history, character descriptions, card instructions and activated lore are sent to the configured service. Use only a trusted endpoint and network; plain HTTP is unencrypted. Protect access to Studio and set an admin token if the network is not trusted. The endpoint is not authenticated by RetroWeb, and the legacy mail/Messenger protocols are not secure for sensitive conversations.

### 3. Proxy-Only Browservice Clone on Virtual Port `:88`
- Accessible via the forward proxy or directly over routed PPP at `http://<any-domain>:88/` (never exposed as an open LAN port, analogous to ProtoWeb `:1999`).
- Runtime auto-detection: prefers **Microsoft Edge WebView2** (`msedgewebview2.exe`) on Windows, or falls back to system **Edge / Chrome / Chromium** on Linux/macOS via pure-Rust Chrome DevTools Protocol (CDP) WebSockets — zero embedded CEF bloat.
- **Plain-text clipboard** — Gecko-based Netscape clients with XMLHttpRequest and native textarea shortcuts can use Ctrl+C, Ctrl+X and Ctrl+V, or Ctrl+Insert and Shift+Insert. Copy waits for the server selection during the keypress. If selection input is still pending, retry after it settles. A cancelled local cut leaves the remote text intact. The Netscape 4 image-map fallback lacks the interactive clipboard.
- **Native Browser Address Bar Sync**: Clicking links inside the rendered `:88` viewport navigates the retro browser's real address bar (`http://new-host:88/new-path`), with both XHR/Image JS event forwarding and HTML 3.2 `<img ismap>` fallback.
- **Backend idle cleanup:** Each client window's backend target closes after approximately 30 seconds without client requests or transfer progress. Images and downloads count, including acknowledged bytes over routed PPP; the modern page's own background network activity does not. A completely stalled or disconnected transfer is not kept alive indefinitely. When *all* clients have been inactive for 10 minutes (measured from the last client activity, not the tab closure), the backend process stops. A new launch uses a fresh isolated profile, so browser cookies and sessions are reset. Other open clients prevent the browser-wide shutdown. Windows WebView2 controller cleanup is implemented but should be verified on the actual Windows host; the automated browser test uses Linux Chromium.

### 4. Six Classic Emulated 1990s Startpages + Live RSS News Wire
- **MSN.com** (`http://www.msn.com/`), **Yahoo!** (`http://www.yahoo.com/`), **Google! Beta** (`http://www.google.com/`), **Prodigy Internet** (`http://www.prodigy.com/`), **AOL.COM** (`http://www.aol.com/`), and **MindSpring** (`http://www.mindspring.com/`, `"Best ISP" -- 1998 PC World` navy & gold layout with authentic 1998 GIFs).
- Backed by 7 live RSS/Atom/JSON feeds + Open-Meteo Weather Desk + full-text HTML 3.2 article reader.

### 5. Dynamic Pages & RetroScript
Create hot-reloaded sites in `data/dynamic/<site>/site.toml` with HTML/CGI templates, optional RetroScript programs, cached JSON/text/RSS/Atom sources, the shared news and weather services, site-local persistent records and account/session helpers. The bundled `http://sim.retroweb.org/` community portal includes a live radio directory and generated PLS playlists, news search, weather, a JSON data monitor, sign-in and forum, and a text export. See [RetroScript reference](assets/dynamic/RETROSCRIPT.md) for the language and security model. The compiled `LegacySiteApp` interface remains available.

### 6. On-Demand Legacy PHP Sites with Docker Compose
- RetroWeb seeds `data/dockers/_example-php54/` with a PHP 5.4 + Apache + MariaDB starter Compose project. Copy it to `data/dockers/<domain>/`, put the site files in `site/`, and change the example passwords.
- The domain panel can explicitly assign a discovered Compose project. With Auto selected, a folder whose name matches the requested domain (or its `www.` alias) is used automatically.
- On the first request, RetroWeb publishes the configured web service on an available **loopback-only host port**, preserves the requested `Host` header, and proxies requests through it. The WebPortal forwards forms/cookies and rewrites relative links and redirects. After 10 idle minutes, RetroWeb runs `docker compose down`; the project's bind-mounted `data/` files are preserved.
- Projects must contain `compose.yaml` (or `docker-compose.yaml` / `.yml`). Optional `retroweb.toml` selects the Compose service and its container port; defaults are service `web`, port `80`. RetroWeb overrides that service's static host-port mappings, so Compose v2.24.4 or newer is required. Docker Compose must be installed on the RetroWeb host. On Windows, RetroWeb checks `docker.exe` and Docker Desktop's standard install path; set `RETROWEB_DOCKER_CLI` to the full `docker.exe` path if it is installed elsewhere or is missing from RetroWeb's `PATH`.
- **Security:** Compose projects are administrator-controlled host code and can request privileged Docker access or mount host paths. PHP 5.4 and MariaDB 10.1 are obsolete; use an isolated trusted network, change the sample credentials, and do not expose the stack directly to the Internet.

---

## Quick Start

```bash
# Build fat multi-arch (x86_64 + aarch64) Cosmopolitan APE -> bin/retroweb.com
./build-ape.sh --release

# Start proxy (:8080), Studio, Browservice (:88), and SMTP/POP3/IMAP mail servers
./bin/retroweb.com run -c config.toml

# Inspect status, pipeline order, mail accounts & Browservice backend
./bin/retroweb.com status
```

### Configuration and upgrades

RetroWeb uses one authoritative configuration file: `config.toml`, or the TOML
file selected with `-c`. Both startup settings and live Web UI settings are in
that file. Web UI saves preserve unrelated top-level fields and unchanged
comments; stop RetroWeb before editing the file manually, then restart it.

On the first launch after upgrading from the two-file layout, RetroWeb merges
explicitly saved fields from `data/runtime_state.json` into the selected TOML
file. Saved Web UI values win for overlapping settings, while TOML-only values
are retained. The existing explicit TOML hybrid dial-plan override retains its
precedence during migration. The old JSON is backed up as
`runtime_state.json.migrated` (with a numbered suffix when needed), and is
no longer read once migration is recorded in TOML. An invalid legacy file is
reported rather than silently discarded. The admin password is stored as
`admin_token` in TOML, including an explicit empty value when removed. Treat
both the configuration and migration backup as private: they may contain
credentials.

Use a separate data directory for each independent installation/configuration.
Other data files (caches, accounts, databases and telemetry) are not configuration
and remain in `data/`.

### MSN.com, February 2000 style

The MSN startpage uses a table-based layout inspired by the Internet Archive's
a February 2000 MSN homepage.
Headlines and article pages still come from the configured live RSS sources;
select a category on the left to filter them. Weather remains live when the
weather service is reachable, and reports unavailable rather than inventing a
forecast when it is not. Your configured local sites, search and webmail links
remain available.

When a feed supplies a story image, RetroWeb attempts to download it and convert
it to a small GIF for older browsers. Some feeds have no images; some image
servers block requests, redirect them, or supply unsupported formats, so a
picture is not guaranteed. Image requests are limited to public HTTP(S)
destinations on standard ports, with no redirects, and are only available for
IDs belonging to cached feed articles. Existing cached articles without image
metadata continue to load and acquire image metadata on a subsequent successful
feed refresh.

**Security:** SSLv3 and 40-bit export cryptography are obsolete and insecure.
The main proxy listens on all interfaces by default; the old TLS support is
inside the RetroWeb process and is not an isolation boundary. Restrict access
to a trusted network, and disable SSLv3/export support when not needed. The
unknown-host wildcard fallback may not be accepted by all browsers, even when
the root CA is trusted.

The MSN homepage's sign-in form submits to RetroWeb's existing emulated
Hotmail account handler (not Microsoft's real Hotmail service). Like the
original-era HTTP webmail, passwords submitted over HTTP are unencrypted;
use only a trusted network and do not reuse a real-world password. The date
in the MSN masthead follows the RetroWeb server's local clock and timezone.

`search.msn.com` is now an MSN-styled emulated search page. It uses RetroWeb's
local sites, configured RSS headlines and live Wikipedia search, rather than
claiming to query the discontinued historical MSN Search service. Shopping,
Money and other historical channel links use searches until dedicated channel
implementations exist. The period Amazon advertisement is an archived, static
placeholder, not an active ad. MSN stories have their own MSN-themed reader;
other portals retain their own existing behavior.

### Windows XP and newer: MSN 2003 homepage

MSN.com chooses its homepage per request from the browser's User-Agent. A
browser identifying Windows NT 5.1 (XP) or newer receives the February 2003
MSN layout; Windows 2000, earlier Windows versions, non-Windows systems, and
unknown or missing User-Agents retain the 2000 layout. Detection depends on
what the browser reports (compatibility modes or spoofed User-Agents can change
the result); it does not inspect the RetroWeb host's operating system.

Both variants use the same live RSS, image thumbnails, weather, search backend,
emulated Hotmail login and proxy/web-portal modes. MSN Search and MSN's article
reader use corresponding 2000 or 2003 visual layouts based on the same browser
User-Agent detection as the homepage. The search
index and shopping channels remain RetroWeb emulations rather than the
original discontinued services. The 2003 banner advertisements are historical
static placeholders, not active offers. Dates and weather are current when
available; no live stock quote is claimed.
The 2003 header's Hotmail tab opens the emulated Hotmail service directly;
My MSN personalization is not implemented. The IE6 default start page at
`www.microsoft.com/isapi/redir.dll` with `ar=msnhome` redirects to the MSN
homepage; other Microsoft redirector targets are unaffected. Successful Hotmail
sign-ins redirect to the inbox, with a session cookie and URL token for clients
that do not accept cookies.

Hotmail chooses its mailbox appearance per request: Windows XP and newer receive
a recreated MSN Hotmail web mailbox inspired by the supplied screenshot; older
and compatible older clients receive the Explorer-inspired mailbox using original
mail.mar graphics. Very old or unrecognized browsers retain the simpler original
1999 view. Both views use the same local accounts and messages. The
Explorer COM-dependent original was recreated with ordinary links and forms;
unsupported features are not simulated.

The XP-and-newer Hotmail recreation uses mail icons converted from the 2003 MSN 9
Gold disc's native MSN Mail resources. It is not an original copy of the separate
Hotmail website. Its bulk delete, junk, move and mark-unread controls operate on
the actual local mailbox; the unread filter uses JavaScript with plain-link
fallback. Calendar and Contacts are not implemented.

For Explorer-style mail on compatible pre-XP clients, the existing 2001-style
`mail.mar` header/tabs and compose layout are retained; the read-message icon
comes from the Gold disc, and the inbox's supported bulk commands follow its
mail toolbar. This is a compatible HTML reconstruction, not the original native
MSN 9 client or a pixel-perfect reproduction. The disc's separate Flash tour
and theme XML were used as references. IE 2/3, Netscape 4 and unrecognized
clients still receive the simpler fallback. Both views share the same account
and messages.


## BBS setup and operation

SIP and serial callers share the same accounts, message base, uploads and doors
under `data/bbs/` and `data/bbs-doors/`. Each call gets the lowest free
positive node number; nodes are released when the session ends. The same
account cannot be online twice. If a previous SIP build created
`data/bbs/bbs/` and `data/bbs/bbs-doors/`, stop RetroWeb and manually reconcile
those files with the canonical directories (back up both before merging).

Set the advertised telephone number in `data/bbs/settings.toml`, for example
`phone_number = "+31 30 123 4567"`. This changes the banner and About screen for
new callers, not the SIP provider, dial-plan routes or legacy number 5.
Configure those separately.

### Concurrent DOS doors

Existing doors are exclusive per game, not per BBS: different games can run
at the same time, but two private staged copies of one legacy game would lose
updates. For a game that supports multiple nodes and DOS file locking, opt in
per installation in its `door.toml`:

```toml
name = "My multi-node game"
executable = "START.BAT"
multi_user = true
arguments = ["{node}", "{dropfile}"]
drop_file = "DOOR.SYS"

[node_files]
"NODE{node}.DAT" = "NODE.TPL"
```

The example arguments and template must match the game's own setup. Each
caller has a separate DOSEMU VM, COM1, private C: drive with a drop file,
and shared E: drive pointing directly at the installed game. The game starts
in E:\; use E: for shared files and C: for per-caller drop files. DOOR.SYS
contains the actual node and stable account number. DORINFO1.DEF remains
COM1-specific. The optional text template (here NODE.TPL) is expanded on
first use of each node; {node} and {dropfile} can be used in both arguments
and template contents. Existing node configs are never overwritten. Adjust
the game-specific configuration and its maximum node count as necessary.
Changes to game files are live (no copy-back). Back up saves; the game
itself must correctly implement concurrent access. Do not mix multiple
RetroWeb server processes using the same data directory.

Shared mode uses the bundled updated DOSEMU2 backend on Windows and Linux.
RetroWeb itself coordinates DOS share modes and byte-range locks between node
processes through an authenticated loopback lock broker. Closing a guest
connection releases its locks even on crashes. The separate DOS VMs are
necessary because ordinary DOS doors are not themselves multi-session
servers. They all run from the same installation, not copies of the game.
Rebuild an older companion with `bash tools/dosemu/build-ape.sh --force` before
building RetroWeb; outdated companions are refused in shared mode.


```text
RetroWeb BBS — accounts, uploads and art gallery

INSTALL: Replace retroweb.com while keeping your current data directory and
configuration. Existing messages, callers, door installations, saves and
sysop-customized artwork are not discarded. New account records are separate:
existing public handles are NOT automatically accounts and must sign up.

Connect through RetroWeb's virtual modem and dial 5 (or +1 202 555 0144).
Use matching 8-N-1 speeds in RetroWeb, the terminal and its dialer. Adjust
banner_delay_ms in data/bbs/settings.toml if the dialer needs time to close.
RIPterm may change port speed to match the modem's CONNECT result.

LOGIN: Every caller chooses L to log in or N to sign up. Handles are 3-24
ASCII letters, digits, spaces, underscores or dashes; handle comparison is
case-insensitive. Passwords are 6-64 printable ASCII characters and are not
host-echoed. RIP terminals get clickable controls; keyboard selection works in
all modes. Account hashes use a random salt and PBKDF2-HMAC-SHA256. Accounts
are stored in data/bbs/accounts.json; back this file up. There is currently no
built-in password reset or account administration interface.

SECURITY: The serial link is NOT encrypted. Anyone with access to it or to the
host, terminal, DOSBox or terminal capture can observe passwords and uploads.
RIPterm's local echo can also expose a password: disable local echo while
logging in. Do not reuse sensitive passwords. Restrict access to the data
directory, keep backups, and treat uploaded files and art as untrusted.

MAIN MENU: R read, P post, D doors, F file vault, A art gallery, N news,
C callers, V display/sound, I information (keyboard), G goodbye. RIP graphics
are auto-detected if the terminal answers the query; late complete answers at
the login choice are also recognized. V permits manual display selection.

RIP THEME: RIP callers see the new RetroWeb desktop by default: click an app
tile to open its window, and use its buttons (or the letter keys) to navigate.
Door games, files, and gallery entries are full-width named buttons, with
Previous, Next, and Close controls; message and bulletin windows are paged.
The Message Base also has a Compose button. Unmodified DOS doors and ANSI art
still switch to their native terminal display, and XMODEM still uses the
terminal's transfer function.
In RIP mode choose **V / Setup**, then toggle **RIP Classic** on or off.
The theme is saved separately for each BBS account and restored after login;
existing accounts default to Desktop until they choose otherwise. The login
screen appears before the BBS knows which account is calling, so it uses the
desktop theme. Click the username or password box to edit it; Enter moves to
the next field and submits the last field. An unregistered username switches
the form to account creation and adds a password confirmation; check the name
carefully before creating the account. Some
RIP terminals reserve Tab for their own button navigation; use Enter or the
mouse in that case. ANSI and plain-text menus are unchanged. The existing classic
`data/bbs/art/main.rip` and any sysop edits are preserved; the independently
editable desktop artwork is seeded once as `data/bbs/art/desktop.rip`.

UPLOADS: In the File Vault choose U, enter a filename and its exact byte size,
then start an XMODEM CRC SEND in your terminal. XMODEM does not carry the
original byte length; the supplied length is used to remove block padding.
Allowed names contain letters, digits, dot, dash or underscore and have at
most 64 characters; path separators, leading/trailing dots and Windows device
names are rejected. Maximum file size is 16 MiB; the pending area is limited to
100 files / 256 MiB. Incomplete/cancelled transfers are removed. Existing names
are not intentionally overwritten. Uploads go to data/bbs/uploads-pending/ and
are NOT public. Inspect a file, then manually move it to data/bbs/files/ to
approve it. Downloads use XMODEM checksum or CRC.

RIPterm XMODEM limitation: in the DOSBox TCP-nullmodem test setup the terminal
reported Offline and aborted transfers with "Lost carrier during transfer".
This affects both uploads and downloads, and its cause has not been established.
The upload receiver and download sender passed separate automated serial
protocol tests, but successful file transfer with this RIPterm setup is NOT
verified. On a real or virtual COM link, check the carrier-detect (DCD) signal
and terminal status if a transfer fails; do not assume the program is fixed by
changing it.

ART GALLERY: Manually copy downloaded, extracted art-pack directories or ZIP
files to data/bbs/gallery/. No third-party artwork is bundled or downloaded.
The gallery scans up to four subdirectory levels, at most 1000 artworks, and
reads .ANS, .ASC, .NFO, .DIZ, .XB and .XBIN (max 1 MiB per artwork). ZIPs are
read in place, not extracted. ANSI control sequences are restricted to common
color and cursor controls; SAUCE and comment trailers are omitted from output.
Long artwork is displayed in pages. Artwork and terminal capabilities vary;
accurate reproduction of every art pack is not guaranteed.

XBin is decoded to ANSI/CP437 for ordinary terminals. Custom XBin palettes and
fonts are approximated using the terminal's standard colors and font; control
character glyphs cannot be represented faithfully. Bright backgrounds may blink.
Images wider than 80 columns are displayed as successive vertical panels. The
viewer warns about these limitations. The terminal needs ANSI/CP437 support.
RIP graphics are temporarily switched off while viewing art, then restored.

Other files: data/bbs/bulletins.txt, data/bbs/files/, data/bbs/messages.json,
data/bbs/callers.log, data/bbs/art/ and data/bbs/settings.toml. Initial stock
art is installed if missing or migrated only if it exactly matches an older
shipped default; edits are preserved. Existing settings need not be replaced.
ANSI Music remains opt-in. DOS doors are described in the DOS doors section of the Control Panel.
The included generated illustration and screen layouts are original to this
project. The Blocktronics art files used in testing are not redistributed.

ARTWORK UPDATE: The welcome ANSI and main RIP computer illustration are
original pixel art drawn directly with the EGA palette in a 4:3 composition.
Their sampling respects text-cell and EGA pixel proportions. An existing
byte-for-byte stock image is upgraded; customized artwork is preserved.

```

## Phone numbers

In Studio, open **Proxy & Vintage Setup → Phone Numbers** to add, edit, or delete a dial number. Select a Telnet host and optional port (default 23), an interactive console command (Windows 10 1809+ or Linux, ANSI/CP437 terminal, 80x25), or a host program using stdin/stdout pipes. On Windows console mode runs an executable with arguments directly; on Linux it runs a shell command. Commands run with RetroWeb’s user permissions. The Telnet connection is unencrypted. Changes restart the virtual modem and disconnect the current call. Built-in numbers 1–5 and the BBS aliases remain reserved. Existing custom program routes are preserved. While online, pause for at least one second, type `+++` without Enter, and pause another second to enter modem command mode; then use `ATH` or `ATZ` to hang up, or `ATO` to return online. For text/console calls a virtual null-modem can also disconnect when the caller drops DTR if its driver maps that signal to the RetroWeb port’s DSR; unsupported or permanently low DSR is ignored. PPP uses LCP termination/timeout instead because some PPP dialers toggle DTR during setup.

Unassigned dial numbers can be redirected in **Phone Numbers** using separate
serial and SIP fallback boxes. The defaults are serial `1` (shaped PPP) and
SIP empty (404). For example, setting the SIP fallback to `1` lets an ATA caller
dial an otherwise unassigned number such as `345847` to reach extension 1.
Known built-in and custom numbers are unaffected. A blank or unassigned
fallback destination rejects the call; a fallback is followed only once.

### Cisco SPA / Linksys PAP2T automatic Line 1 provisioning

Open **Proxy & Vintage Setup → SIP Dial-Up Gateway**. Enable and save the SIP
server. The shared XML profile is intended for SPA112, PAP2T and compatible
Cisco/Linksys flat-profile ATA firmware; no specific model or firmware is
required by the endpoint.

- **No adapter accounts:** choose **Generic Line 1 provisioning URL**, or use
  `http://<retroweb-host>:8080/_ata/provision/default.xml` (substitute your
  actual HTTP port). This creates an anonymous `retroweb` SIP user and blank
  password; the generic profile becomes unavailable when any account exists.
- **Saved adapter account:** configure the Studio admin password, save an
  adapter account, then click **Provision Line 1** next to it. Copy the complete
  URL into an available provisioning Profile Rule on the ATA and request a
  resync. The URL is reusable and private; it supplies the selected saved
  username and password without putting them in the URL. **Rotate URL** issues
  a replacement, and **Revoke URL** invalidates it. Removing an account also
  revokes its link. Use separate usernames for multiple registered adapters.

For other ATA models, click **Recommended settings** next to the saved adapter
account, or beside the generic provisioning button if no accounts are set.
The guide lists the current host and SIP port, account username (use the password
already configured; it is not exposed by the status API), the preferred G.711
law based on the saved modem DSP setting, and recommended NAT, echo, fax, jitter,
modem, call-waiting and dial-plan settings. Apply these manually to the modem
line only. The `(x0.)` dial plan is Cisco/Linksys syntax; other ATAs may use a
different syntax for the equivalent digit-passing rule.

The profile derives its SIP server from the HTTP request's Host, not a
hardcoded IP; it uses the configured SIP listen port, not the HTTP port. For
HTTP/1.0 requests without Host it uses the local address of the connection.
Only Line 1 fields are emitted: proxy/registration, account credentials and
modem-friendly G.711 µ-law, no silence suppression or echo cancellation, no
call waiting or three-way calling, and no fax-mode switching. Global settings,
regional settings, the existing dial plan, provisioning rules and Line 2 are
not included. If another provider provisions the ATA, use a separate profile
rule if supported; do not overwrite that provider's rule. Check that the
existing Line 1 dial plan permits RetroWeb's internal extensions.

Profiles can be retrieved by remote ATAs as well as LAN devices. Creating,
rotating and revoking private URLs requires an authenticated LAN operator.
Each private URL contains a cryptographically random 256-bit capability;
anyone with that URL can retrieve its SIP account password. Use HTTPS through
an existing TLS reverse proxy if the ATA supports it, or a trusted VPN/network;
plain HTTP exposes the URL and password to anyone able to observe the traffic.
Never publish the URL; keep reverse-proxy access logs private or redact this
path there as well. The token is stored in `config.toml`, is omitted from
status responses and is redacted from RetroWeb's request log. The generic
profile contains no account secrets. Actual ATA model/firmware handling of
individual fields may vary; unrecognized fields should not be necessary for
the core SIP profile.

### SIP modem speeds

**Automatic** detects RetroWeb Native and then offers V.92 (up to 56,000
downstream / 48,000 upstream), V.90 or conventional modes through V.8
negotiation. Explicit **V.92** and **V.90** tiers skip the Native probe.
A transcoding provider can corrupt V.8 PCM selection or PCM training;
if a particular route fails, select the V.34 33,600 or 19,200 tier, which
does not offer PCM. 
In SIP Settings, select the corresponding **PCM modem modes** for incoming
calls; selecting V.92 or V.90 sets the full rate ceilings, which can then
be lowered manually. Existing incoming settings remain unchanged until
selected. Outbound PCM has an independent receive gain (1000 per mille
by default, unity / 0 dB); changing it does not affect the answerer or
explicit conventional tiers. Actual carrier rates depend on the peer and the line, not the
PPP traffic shaping profile.

### Multilink PPP (MLPPP)

For SIP phone numbers, **MLPPP links** is optional. Leave it empty (or
set it to 1) for the existing transparent modem, including an operating
system's own MLPPP negotiation over separately dialled calls. Set it to
2–8 for RetroWeb to dial that many independent SIP/modem links and bond
them into one upstream RFC 1990 PPP bundle. The local client still uses
ordinary PPP; its dial-up connection must allow PAP. RetroWeb uses those
temporary PPP credentials on each upstream link (PAP or CHAP-MD5), not
the SIP provider credentials. The upstream ISP must support MLPPP; its
actual modem line rates, link availability and the local serial baud
determine aggregate speed. This setting is for PPP services, not BBS or
game protocols. A peer that rejects MLPPP does not become an ordinary
direct-network connection.

Incoming PPP calls automatically enter MLPPP negotiation only when the
caller requests the MRRU option. Ordinary PPP still behaves as before.
The first member of an inbound bundle chooses a nonempty PAP username
and password; subsequent members must match those credentials and the
endpoint discriminator (if present), as well as the same service and
egress policy. This is per-bundle credential matching, not an ISP account
database: choose a unique, hard-to-guess password, since PAP is not
encrypted on the modem link. Each bundle shares one IPCP/NAT session,
and members can leave independently. The stored credential verifier and
temporary application-owned credential buffers are erased on disconnect;
no PPP credentials are written to settings or logs. Bundles are limited
to eight active links, and follow the existing proxy/DoH policy.

### Hybrid PPP and BBS extensions (1 and 2)

The two built-in main extensions accept normal PPP or a terminal call by
default, through both the serial modem and the SIP modem. PPP clients
initiate LCP after CONNECT as usual; if no valid LCP request arrives within
12 seconds, the terminal is offered the BBS. Silent callers receive one LCP
probe after three seconds for clients that wait for the server to initiate
PPP. A late valid LCP request can still take over the same carrier during
BBS login, before authentication. Log in and choose **X — Start PPP Internet
session** to switch the same carrier to PPP. Extension 5 remains BBS-only.

PPP clients can use PAP username `noproxy` (case-insensitive) to request
the same policy as extension 3 when dialling 1, or extension 4 when dialling
2. This removes proxy and mail interception, keeps the corresponding
shaped/unshaped profile, and still obeys the configured egress/SOCKS
policy. If raw networking is unavailable, the login is refused rather
than silently using proxy access. Other usernames, or clients that decline
PAP, keep the normal profile. Single-link PPP does not require an account;
multilink continues to require matching nonempty credentials, and
different passwords on the shared `noproxy` login create separate bundles.

To revert to PPP-only behavior, set the following in `config.toml`:

```toml
dial_plan.hybrid_main_numbers = false
```

The default is true. The old top-level `modem_hybrid_main_numbers` spelling
is still read for compatibility and converted on the next save. Explicit
dial-plan routes still override the built-in numbers.

### Pass a SIP call through to a VoIP number

A number in the phone book with destination type **SIP call (VoIP)** is
reached two different ways, and RetroWeb picks between them by itself from
where the call arrived. There is no setting to choose, and no per-number
mode.

* A modem on the **serial port** is answered by RetroWeb's modem DSP. The
  DSP dials the destination and re-modulates: a genuine dial-up call out
  over VoIP, exactly as it has always worked.
* A call arriving on the **inbound SIP server** or an **external SIP line**
  is passed straight through. RetroWeb dials the same destination and joins
  the two legs at the audio, so the caller's own modem, adapter or softphone
  does the modulation and RetroWeb carries the samples in both directions
  without ever demodulating them.

This is what lets an external phone or modem reach a number in the phone
book. Because the passthrough copies RTP payloads unchanged, the codec the
caller offers is the codec the destination hears; RetroWeb does not
transcode, so a caller and a destination that cannot agree on G.711 mu-law
or A-law will not work, just as between two ordinary SIP proxies. The
bridge ends as soon as either side hangs up, and clears down both.

Only SIP-mapped numbers use passthrough. Internal numbers (including 1–5)
and local service or serial-device destinations retain the existing answering
modem behavior. Serial-originated calls are unchanged.

The bridge relays early media (including in-band ringing) and confirmed
media in both directions. It negotiates a common static G.711 codec across
both legs and refuses incompatible media rather than transcoding. RTP
datagrams retain their original payload, sequence, timestamp and SSRC;
RetroWeb does not inject synthetic audio or apply a playout buffer.

### Answer incoming SIP calls on a serial port

In Studio's **Phone Numbers**, add an internal number (for example
`1337`) with destination type **Serial modem (incoming calls)**. Enter a
local serial device (for example `COM3` on Windows or `/dev/ttyUSB0` on
Linux). Set **Serial baud** to the speed selected in the DOS game or BBS
(e.g. 9600 or 19200); all serial destinations use this setting, 8 data bits,
no parity, one stop bit. The port opens automatically while the phone-book
route exists, even without the separate virtual modem checkbox or an
external SIP account.

Dial `1337` on the built-in SIP server to reach the PC. To expose the same
extension to an external provider, set that line's **Attached number** to
`1337`. A second local Hayes modem can also dial the internal extension
directly. The legacy direct serial attachment on external lines remains
supported. All routes to the same port share one Hayes modem; a second
call, an unavailable port, or a port occupied by an outbound call gets
busy. A physical port must not also be owned by another application.

Connect the vintage PC using a null-modem cable or a virtual null-modem
pair. The serial modem accepts normal AT initialization commands while
idle. Set `ATS0=1` for auto-answer or wait for `RING` and send `ATA` for
manual answer. RetroWeb only returns `CONNECT` once the remote modem has
trained, then carries the raw serial bytes (including binary DOS game data)
in both directions. `NO CARRIER` follows a disconnect. During an active
call, the guard-time Hayes escape, `ATH`, and `ATO` work as on other modem
routes. The same port can dial out using the existing phone book.

For hardware carrier detection, the null-modem cable/driver must route
RetroWeb's DTR output to the PC's DCD input (often tied to DSR) and the PC's
DTR to RetroWeb's DSR. A three-wire cable does not carry these signals:
use the text result codes instead. RetroWeb does not emulate a separate
physical RI signal or RTS/CTS flow control. For games that assume the
modem's DTE speed equals the configured serial speed, match the baud rates
on both ends. The modem's actual negotiated line speed can be different.

### Searching cached pages

RetroWeb builds a compact, disk-backed search index in the background for eligible cached HTML and local-site pages. Google, MSN and the other startpage search interfaces use it automatically. The Control Panel shows indexing progress and database size. See Cached-page search for coverage, privacy safeguards, storage behavior and limitations.

### Shared cache body deduplication

ProtoWeb, Wayback and raw-live automatically reuse byte-identical response
bodies through filesystem hard links, while keeping their URL, era, browser and
HTTP metadata separate. They share an advisory SQLite index in
`data/cache/.body-dedup.sqlite3`; it stores paths and hashes, not response
content, and can be rebuilt. Updating or evicting an entry does not change or
remove another entry's body. If the filesystem does not support hard links,
normal independent cache files are used instead. Live response delivery is
independent of cache persistence: three write-behind workers on separate
runtimes process up to 288 queued entries (128 MiB of pending body data),
while fetching and serving continue concurrently. Same-key writes are ordered
and superseded entries are discarded. If the share is stalled or the queue
is full, optional cache writes can be skipped rather than blocking browsing.
Privacy invalidations remain ordered with writes. A separate low-priority
worker handles the advisory dedup index, hashes and hard links; raw-live budget
scans are coalesced, and idle backfill deduplicates existing data, including
legacy inline entries. Backfill processes at most one directory entry per idle
slice, saves file size/modification fingerprints and completed immutable leaf
cache-directory checkpoints in SQLite, and reuses a single connection per
active cache root. It does not rehash known bodies just to upgrade an old
index. Subsequent startups can skip completed unchanged directories. Busy
legacy entries receive bounded individual retries; queue overflow is coalesced
by path and, only in extreme cases, schedules an incremental catch-up of the
affected directories. No full cache rehash is scheduled by idle maintenance. Raw-live budget passes
are paced and separated by a cooldown; cache search also skips completed
unchanged cache directories and paces scan and reconciliation I/O. Studio
cache totals use persistent per-host directory checkpoints and a five-minute
automatic refresh interval; a manual refresh still updates changed hosts.

The three cache-maintenance SQLite databases use bounded memory writeback:
dedup records and directory checkpoints (128 pending records), prepared
search/ProtoWeb lookup records (64 records or 8 MiB), and host summaries
(64 hosts) are committed as batches, normally within five seconds or at a
completed scan/burst. Deduplication looks up pending digests and fingerprints
in RAM as well as the persistent index, and retains the SQLite page cache for
recent browsing bursts. The search worker also caches up to 4096 previous
ProtoWeb URL-variant lookups, including brief negative results, invalidated on
a variant-index commit. Exact body lookups do not need SQLite or a directory
walk. The write transactions do not enclose file reads, idle waits or scans;
rollback journaling is retained (no WAL on SMB). A crash can lose the current
advisory in-memory batch but not already committed records or saved response
bodies. Directory checkpoints are committed with their records and checked
against the current directory stamp before publishing; very recent coarse
timestamps are not checkpointed. Restart maintenance discovers unfinished
work in changed or uncheckpointed directories, not a full cache-body rehash.
The same limits apply irrespective of cache size. A graceful stop gives current
index batches a further bounded one-second opportunity to flush after cache
writers finish, without waiting for the maintenance backlog.

Cache reads are limited and time-bounded on the request path, and a graceful
exit gives pending writers up to five seconds to finish.

Local, Docker and dynamic site directory indexes refresh in the background,
so uncached asset requests do not repeatedly scan the data drive. Local
Studio, built-in portals and trusted archive routes do not need to read the
proxy policy file. Concurrent live egress requests share one in-flight policy
read; only arbitrary live Internet access fails closed if that read exceeds
500 ms. A stalled share can still delay access to files stored on it, but
optional cache work should not delay unrelated pages.

To force immediate, comprehensive compaction, stop RetroWeb and run
`retroweb dedup-cache` with the usual configuration (or
`./retroweb.com dedup-cache` for the portable binary). Existing ProtoWeb and
Wayback body files keep their locations. Legacy raw-live entries are migrated
from inline bodies to separate hashed body files; both formats are readable.
The cache remains private to this data directory; Browservice's profile,
locally edited sites and application databases are not modified. Do not edit
cache bodies in place because several entries may share the same file.

A downgrade to a RetroWeb build predating deduplication requires an independent
copy of the cache files (copy without preserving hard links), or a fresh cache
directory: older builds can overwrite a linked Wayback body in place and cannot
read the new split raw-live entries. The current build reads both legacy and
new formats.

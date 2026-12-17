# RetroWeb Dynamic Legacy Website Framework (`data/dynamic/`)

Drop a folder `data/dynamic/<site_name>/` with a `site.toml` and 1990s HTML / `.phtml` / `.pls`
templates to simulate dynamic legacy sites backed by modern live HTTPS JSON APIs — or implement
`crate::dynamic_sites::LegacySiteApp` in Rust for full custom CGI/playlist logic (e.g. `shoutcast.com`).

## Example `site.toml`
```toml
name = "SHOUTcast Directory Demo"
domains = ["shoutcast.example", "*.shoutcast.example"]

[[sources]]
name = "stations"
url = "https://de1.api.radio-browser.info/json/stations/topclick/25"
ttl_secs = 300
limit = 25

[[routes]]
path = "/index.phtml"
template = "index.phtml"
content_type = "text/html"
```

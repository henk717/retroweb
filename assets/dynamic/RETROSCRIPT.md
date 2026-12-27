# Dynamic Pages / RetroScript

RetroWeb serves operator-authored sites from `data/dynamic/<site>/site.toml`. No
Docker, separate webserver, or recompilation is required. Start at
`http://sim.retroweb.org/`: the bundled, editable community portal demonstrates
forms, live RSS and weather, arbitrary JSON, local accounts, a forum, radio
directory and generated Winamp PLS and text exports. The seed files are never
overwritten on startup; copy the demo to a different directory and change its
domains to make your own site. Existing declarative TOML/templates still work.

## Manifest

```toml
name = "My portal"
domains = ["portal.example", "*.portal.example"]
rss = true       # optional: same configured news wire as the built-in portals
weather = true   # optional: same location + weather cache as the built-in portals

[[sources]]
name = "directory"
url = "https://api.example.org/search?q={{params.q}}"
format = "json"   # json (default), text, rss, atom
json_pointer = "/results"
ttl_secs = 300
limit = 50

[[routes]]
path = "/"
template = "index.html"
script = "index.rws"  # optional RetroScript
content_type = "text/html"

[[routes]]
path = "/directory.cgi"
template = "directory.txt"
script = "directory.rws"
content_type = "text/plain"
# download = "directory.txt" # optionally set a safe attachment filename
```

Sources are cached, with stale disk fallback when the endpoint fails. Source
URLs must have a literal operator-chosen HTTP(S) authority; parameter substitutions
are URL-encoded, not executable, and cannot change the hostname. Redirects are
not followed; use the final endpoint. Declare up to eight sources, each capped at
1 MiB. Sources can be internal if deliberately configured by the operator;
never configure a URL that forwards a visitor's password or other secrets.
A missing source is null. Use an RSS source for custom feeds, or `rss=true`
to reuse the configured portal feeds without crawling them again.

Each route may select its own template, content type and script. The script runs
before rendering. Set `redirect` to a same-site absolute path (for example
`let redirect = "/forum.cgi";`) to return a redirect instead of the template. Templates use escaped `{{field}}`, `{{#each array}}...{{/each}}`,
`{{#if field}}...{{/if}}`, `{{this}}`, `{{root.field}}`, `{{urlencode field}}`,
and explicitly unescaped `{{raw field}}` (use raw only for trusted text or
non-HTML output). Array indexes are zero-based; `_index` in loops is one-based.
Validate user-provided links with `http_url` before using them in href/src.

## Language

RetroScript is a small, interpreted scripting language with no native
execution, SQL strings, file access or arbitrary network calls. It supports
variables, arrays, objects, function calls, branching, loops, arithmetic,
comparisons, and short-circuit boolean operators. Statements end in semicolons;
blocks use braces. Use `//` or `#` for line comments.

```javascript
let results = [];
for item in directory {
    if contains(lower(item.title), lower(query.q)) {
        let results = push(results, item);
    }
}
let count = len(results);
let heading = concat("Found ", count, " matching entries");
```

Assignments use `let` or `set`; variables use dot paths (including array
indexes). Arrays use `[a, b]`, objects use `{title: item.title, url: item.url}`.
Use `if condition { ... } else { ... }`, `for item in array { ... }`, or
function call statements. Operators include `== != < <= > >= + - * / && || !`.
The same runtime can also consume JSON programs for machine-generated code:
a program is an array of statements, variable expressions are
`{"var":"path.to.value"}`, call expressions are `{"call":"function","args":[...]}`,
and statements use `set/value`, `if/then/else`, `for/in/do`, or `do`.
Variables can be re-assigned, loops can be nested and functions
composed. `query`, `form`, `params` (query precedence), `method`, `host`, `path`,
`user`, `csrf` and `can_write` are read-only request data. The optional
`rss` array contains NewsArticle records, `weather` has location, temp_c,
condition, wind_kmh, forecast (day/high/low/condition tuples), and
`weather_city` contains the selected city. Every named source is available as
a variable.

| Function | Arguments / result |
|---|---|
| eq, ne, gt, lt, ge, le | two values; equality, inequality, numeric comparisons |
| and, or, not | truthiness (short circuit) |
| concat, trim, lower, contains, len | text and array operations |
| add, sub, mul, div | numeric operations |
| split, replace, match | split(text, delimiter), replace(text, old, new), bounded regex match list(text, regex) |
| json, pointer, get | parse text JSON, JSON pointer, object key or array index |
| push, take | append(array, value) or take(array, count); returns a new array |
| http_url | validated HTTP(S) URL or null |
| now | Unix seconds |
| db_get | collection, key; value or null |
| db_list | collection, optional count (max 100), optional offset; latest records as {key,value} |
| db_put | collection, key, value; insert or replace, returns key |
| db_append | collection, value; random key |
| db_delete | collection, key; boolean |
| register, login | username, password; boolean; successful operation rotates session |
| logout | rotate session, clear current user |

## Forms, state and accounts

Every scripted route has its own site's SQLite storage, separate from RetroWeb's
mail/BBS accounts and other dynamic sites. Records are arbitrary JSON, so
forums, profiles, guestbooks, directories and counters are ordinary collections.
Writes and authentication operations require POST and a valid CSRF token:
include `<input type="hidden" name="_csrf" value="{{csrf}}">` in each POST form,
check `can_write`, and check `user` before making authenticated changes.
Only your script decides authorization; don't let anonymous visitors delete
arbitrary records, for instance. Passwords are never stored in plaintext:
PBKDF2-HMAC-SHA256 with a random salt is used. Sessions are random, hashed in
the database, expire after seven days server-side and are rotated on login/logout.
Cookies are HttpOnly and scoped to the site path in the modern portal.

An account is local to this dynamic site, not a RetroWeb admin account. Use
unique demo credentials, not real passwords. Vintage plain HTTP is not secure
against network observers; the portal also has a shared browser origin and
is not an isolation boundary against other site scripts. Use separate forward
proxy domains on a trusted network for accounts, and treat installed site
templates/scripts as operator-controlled. This is a retro-site application
runtime, not a hardened public multi-tenant web hosting service.

Scripts have limits on steps, nesting, values, password operations, login attempts, concurrent requests, rows and
records; database operations are transactional. A failed runtime operation
rolls back changes and reports a generic error to visitors, with details logged
server-side. Copy the site's SQLite database when making backups. Do not serve
that database or other private files as a static site.

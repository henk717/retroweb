RetroWeb PHP 5.4 Compose example
================================

This starter is copied to data/dockers/_example-php54 on first run.
Copy the folder to a domain name, for example:

  data/dockers/phpnukesite.com/

Then place the application files in site/ and select that folder for the domain
in the RetroWeb Web Panel (or use the matching domain folder for auto-routing).

Compose service `web` must listen on container port 80 unless retroweb.toml is
changed. RetroWeb will publish it on an available loopback-only host port while
running and replace the example static ports mapping. It brings the Compose
project down after 10 minutes without requests routed to it.

Persistent state is stored under this folder's data/ directory. Compose `down`
removes the containers/network but does not delete these bind-mounted files.
The database is MariaDB 10.1 and the PHP image is the legacy PHP 5.4 Apache
image. These versions are end-of-life: use only on an isolated trusted network,
change the example passwords, and never expose these containers directly to the
Internet. Docker Compose v2.24.4 or later is required for the port override.

The sample site/ directory is intentionally minimal. PHP-Nuke and eyeOS may
require additional PHP extensions or patches; add them to Dockerfile as needed.

# Security

Please report a problem privately with **Report a vulnerability** on the
[Security page](https://github.com/blackshrub/wigwag/security) of this repository. Do not open a public issue for it. Say which version you
used and how to repeat it, with made-up phone numbers.

Fixes go into the newest version.

## What Wigwag promises

- Every route needs a key, except `/health`, the description of the API and links that carry their own secret. There is no default password.
- A key can be limited to devices, to kinds of work and in time.
- Secrets are kept in files that only the user running Wigwag can read.
- Logs hold no phone numbers, message text or keys.
- Files are not fetched from addresses inside your own network, unless you name the host in `WIGWAG_MEDIA_HOSTS`.

## What it cannot do

The data folder holds the keys of your numbers, not encrypted. Whoever can read it can read and write as you. Protect it.
A file from `wigwag backup` is sealed with its password, one from `wigwag export` is not. The keys of your numbers never leave through the API. Put a proxy with HTTPS in front of Wigwag when it is reachable from outside.

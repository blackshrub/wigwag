# Help build Wigwag

You need no phone and no WhatsApp number. The tests bring their own pretend WhatsApp.

## Start

```sh
cargo test -p wigwag                          # about three minutes the first time, seconds after that
./scripts/build.sh quick                      # a program to try things with
./target/release/wigwag --demo                # the gateway with a pretend WhatsApp
cargo fmt && cargo clippy --all-targets -- -D warnings
```

`ffmpeg` has to be installed for the tests that convert sound and video.

## Where things are

| Folder | What is in it |
| --- | --- |
| `src/ops/` | The operations. One description makes the route, the OpenAPI line and the MCP tool |
| `src/engine/` | The side that talks to WhatsApp, and the pretend one in `fake.rs`. Only these files know the library |
| `src/gowa/` | GOWA's routes and fields, translated to our operations |
| `src/moves/` | Readers for the folders of other gateways |
| `tests/it/` | Tests of whole flows: a message, a crash, a blast, a call |
| `bench/` | The measurements behind every claim about speed |
| `vendor/` | The WhatsApp library, with tables made by `scripts/protocol-tables.mjs` |

## Good places to start

- **You run another gateway.** Write a reader in `src/moves/` for its folder. `src/moves/gowa.rs` is the example.
- **You have a spare number.** Link it and tell us what differs from `--demo`. This helps more than anything else right now.
- **You like interfaces.** The dashboard is in `web/`. Say where you got stuck in it.
- **You speak another client library.** Run its examples against `--demo` and report what breaks.
- **You doubt a number.** Run the scripts in `bench/` on your machine and send the result, also when we lose.

## What we ask

- One subject per pull request, with a test that fails without it.
- A claim about speed comes with the command that measured it.
- A route that GOWA has keeps GOWA's fields and codes.
- Made-up phone numbers only, in tests, issues and logs.
- Nothing that hides automation from WhatsApp, and no cryptography of our own.
- Plain English in the interface, the errors and the documents.

Big changes are easier when we talk first, so open an issue with what you want to do. Security problems go
through [SECURITY.md](SECURITY.md).

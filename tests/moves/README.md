# Folders of other gateways

Made-up numbers, so the tests can move a real folder without a phone.

- `whatsmeow/` is a Go program that uses whatsmeow itself. It makes three numbers that write to each other and to a group,
  and leaves five messages unread. `go run . <folder>` writes `whatsapp.db` and `sealed.json`.
- `gowa/` is what GOWA 10.9.0 made of that folder when it started on it without a network, with a short history added.
  The databases are kept as text (`sqlite3 whatsapp.db .dump`), and `env` is its `.env`.
- `gowa/tables/` holds the empty tables of older releases, one file for each different storage, named after the first
  release that has it. `node scripts/try-move.mjs <version...>` makes them. `scripts/watch-whatsapp.mjs` does it for every
  new release.
- `wuzapi/main.sql` is what WuzAPI 1.1.2 made of an empty folder without a network. `users.sql` adds made-up users and a
  short history. The tests add the keys of `gowa/` to it.

- `postgres/` holds the tables that GOWA 10.9.0, WuzAPI 1.1.2 and Evolution Go 0.7.3 made in an empty PostgreSQL 15 without a
  network, with the same made-up numbers in them (`pg_dump --inserts`). Evolution Go makes its key tables at the first link, so
  those come from GOWA, which uses the same version of them. The test needs a server that it may fill:
  `WIGWAG_TEST_POSTGRES=postgres://postgres:password@127.0.0.1:5432 cargo test --lib keys_from_postgres`.

`src/engine/moved.rs` opens the unread messages with the keys that moved. `tests/it/moves.rs` moves the whole folder.
A test in `src/engine/moved.rs` also fills the tables of every older release with the made-up numbers and moves them.

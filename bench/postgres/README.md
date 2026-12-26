# Which PostgreSQL client?

`wigwag move` reads the tables of another gateway once, then never needs PostgreSQL again. It asks a handful of questions, in one
transaction that cannot write, and copies the rows into a temporary SQLite file.

```sh
cargo run --release --features crate -- 'postgres://user:password@host:5432/database?sslmode=disable' <table>
```

## Results, 26 December 2026

200,000 messages of GOWA (107 MB) from PostgreSQL 15 into SQLite in memory, on a busy 64 core server. Middle of five rounds.

| Client | Time | Packages it adds | Size of this bench |
| --- | --- | --- | --- |
| **Ours, `src/moves/postgres.rs`** | 0.77 s | 0 | 3.1 MB |
| `postgres` 0.19 | 1.04 s | 11 | 4.5 MB |

## Decision

Ours, 385 lines. The copy needs text and numbers in the form SQLite takes, and the server already sends them that way when it is asked
in the simple form. It logs in with SCRAM, MD5, a plain password or none, with TLS or without, and each of these was tried against a
real server. It does not write and does not pool, so a job that needs either should take the crate.

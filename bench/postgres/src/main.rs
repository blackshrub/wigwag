//! Copies one table of a PostgreSQL server into SQLite, the way `wigwag move` does, with our reader or with the
//! `postgres` crate. Usage: postgres-bench <address> <table>
#[allow(dead_code)]
#[path = "../../../src/moves/postgres.rs"]
mod own;
mod tls;

use std::time::Instant;

use rusqlite::types::Value;

fn target(columns: usize) -> (rusqlite::Connection, String) {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    let names: Vec<_> = (0..columns).map(|n| format!("c{n}")).collect();
    db.execute_batch(&format!("CREATE TABLE t ({}); BEGIN", names.join(", "))).unwrap();
    (db, format!("INSERT INTO t VALUES ({})", vec!["?"; columns].join(", ")))
}

fn ours(address: &str, table: &str) -> usize {
    let address = own::Address::parse(address).unwrap();
    let mut server = own::Server::connect(&address).unwrap();
    let (mut rows, into) = (0, std::cell::OnceCell::new());
    server
        .ask(
            &format!("SELECT * FROM {table}"),
            |columns| {
                into.set(target(columns.len())).ok();
                Ok(())
            },
            |values| {
                let (db, insert) = into.get().unwrap();
                rows += db.prepare_cached(insert)?.execute(rusqlite::params_from_iter(values))?;
                Ok(())
            },
        )
        .unwrap();
    rows
}

#[cfg(feature = "crate")]
fn theirs(address: &str, table: &str) -> usize {
    use postgres::fallible_iterator::FallibleIterator;
    use postgres::types::Type;
    let mut server = postgres::Client::connect(address, postgres::NoTls).unwrap();
    let mut found = server.query_raw::<_, i32, _>(&format!("SELECT * FROM {table}"), []).unwrap();
    let (mut rows, mut into) = (0, None);
    while let Some(row) = found.next().unwrap() {
        let (db, insert) = into.get_or_insert_with(|| target(row.len()));
        let values = (0..row.len()).map(|n| match *row.columns()[n].type_() {
            Type::BOOL => row.get::<_, Option<bool>>(n).map_or(Value::Null, Value::from),
            Type::INT4 => row.get::<_, Option<i32>>(n).map_or(Value::Null, Value::from),
            Type::INT8 => row.get::<_, Option<i64>>(n).map_or(Value::Null, Value::from),
            Type::BYTEA => row.get::<_, Option<Vec<u8>>>(n).map_or(Value::Null, Value::from),
            Type::TIMESTAMPTZ => row
                .get::<_, Option<std::time::SystemTime>>(n)
                .map_or(Value::Null, |t| Value::from(t.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64)),
            _ => row.get::<_, Option<String>>(n).map_or(Value::Null, Value::from),
        });
        rows += db.prepare_cached(insert).unwrap().execute(rusqlite::params_from_iter(values)).unwrap();
    }
    rows
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [address, table] = &args[..] else { panic!("postgres-bench <address> <table>") };
    let programs: &[(&str, fn(&str, &str) -> usize)] = &[
        ("our reader", ours),
        #[cfg(feature = "crate")]
        ("postgres crate", theirs),
    ];
    for round in 1..=5 {
        for (name, copy) in programs {
            let start = Instant::now();
            let rows = copy(address, table);
            println!("round {round}  {name:<15} {rows} rows in {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);
        }
    }
}

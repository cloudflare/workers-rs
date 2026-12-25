use crate::Env;
use worker::*;

use crate::sql::{self, SqlStorageValue};

/// A simple SQLite-backed counter stored in Durable Object storage.
#[durable_object]
pub struct SqlCounter {
    sql: SqlStorage,
    storage: DurableObjectStorage,
}

impl DurableObject for SqlCounter {
    type Env = Env;

    fn new(state: DurableObjectState, _env: Env) -> SqlCounter {
        let storage = state.storage();
        let sql = storage.sql();
        sql::exec(
            &sql,
            "CREATE TABLE IF NOT EXISTS counter(value INTEGER);",
            None,
        )
        .expect("create table");
        Self { sql, storage }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let url = req.url_parsed()?;
        let path = url.path();

        if let Some(case) = path.strip_prefix("/transaction-sync/") {
            self.handle_transaction_sync(case)
        } else if path.contains("/set-large/") {
            self.handle_set_large_value(&url)
        } else {
            self.handle_increment()
        }
    }
}

impl SqlCounter {
    /// Runs one `try_transaction_sync` case against an empty table, reporting the
    /// result and the rows that were committed.
    fn handle_transaction_sync(&self, case: &str) -> Result<Response> {
        let sql = &self.sql;
        let storage = &self.storage;
        sql::exec(sql, "CREATE TABLE IF NOT EXISTS txn(v TEXT);", None)?;
        sql::exec(sql, "DELETE FROM txn;", None)?;
        let insert =
            |v: &str| sql::exec(sql, "INSERT INTO txn(v) VALUES (?);", vec![v.into()]).map(|_| ());

        // Borrowed mutably by the closures: they are not `'static`.
        let mut ran = 0;
        let result: Result<String> = match case {
            "commit" => storage.try_transaction_sync(|| {
                insert("a")?;
                ran += 1;
                Ok("committed".to_string())
            }),
            "rollback" => storage.try_transaction_sync(|| {
                insert("a")?;
                ran += 1;
                Err("rolled back".into())
            }),
            "sql-error" => storage.try_transaction_sync(|| {
                insert("a")?;
                ran += 1;
                sql::exec(sql, "NOT SQL", None)?;
                Ok("unreachable".to_string())
            }),
            // The inner transaction is a savepoint: its rollback keeps the outer writes.
            "nested-inner-rollback" => storage.try_transaction_sync(|| {
                insert("a")?;
                let inner: Result<()> = storage.try_transaction_sync(|| {
                    insert("b")?;
                    ran += 1;
                    Err("inner".into())
                });
                insert("c")?;
                Ok(format!("inner: {}", inner.unwrap_err()))
            }),
            "nested-outer-rollback" => storage.try_transaction_sync(|| {
                insert("a")?;
                storage.try_transaction_sync(|| {
                    ran += 1;
                    insert("b")
                })?;
                Err("outer".into())
            }),
            _ => return Response::builder().error("unknown case", 404),
        };

        #[derive(serde::Deserialize)]
        struct Row {
            v: String,
        }
        let rows: Vec<Row> =
            sql::to_array(&sql::exec(sql, "SELECT v FROM txn ORDER BY v;", None)?)?;
        let rows: Vec<String> = rows.into_iter().map(|r| r.v).collect();
        let result = match result {
            Ok(value) => format!("ok: {value}"),
            Err(err) => format!("err: {err}"),
        };
        Response::builder().ok(format!("{result}; ran={ran}; rows={}", rows.join(",")))
    }

    fn handle_increment(&self) -> Result<Response> {
        #[derive(serde::Deserialize)]
        struct Row {
            value: i32,
        }

        let rows: Vec<Row> = sql::to_array(&sql::exec(
            &self.sql,
            "SELECT value FROM counter LIMIT 1;",
            None,
        )?)?;
        let current = rows.first().map_or(0, |r| r.value);
        let next = current + 1;

        sql::exec(&self.sql, "DELETE FROM counter;", None)?;
        sql::exec(
            &self.sql,
            "INSERT INTO counter(value) VALUES (?);",
            vec![next.into()],
        )?;

        Response::builder().ok(format!("SQL counter is now {next}"))
    }

    fn handle_set_large_value(&self, url: &url::Url) -> Result<Response> {
        let path = url.path();
        let value_str = path.split("/set-large/").nth(1).unwrap_or("0");

        let large_value: i64 = value_str
            .parse()
            .map_err(|_| Error::from("Invalid number format"))?;

        let safe_value = match SqlStorageValue::try_from_i64(large_value) {
            Ok(value) => value,
            Err(e) => {
                return Response::builder().ok(format!(
                    "Error: Cannot store value {large_value} - {e}. JavaScript safe range is ±9007199254740991"
                ));
            }
        };

        sql::exec(&self.sql, "DELETE FROM counter;", None)?;
        sql::exec(
            &self.sql,
            "INSERT INTO counter(value) VALUES (?);",
            vec![safe_value],
        )?;

        Response::builder().ok(format!("Successfully stored large value: {large_value}"))
    }
}

/// Route handler that proxies a request to our SqlCounter Durable Object with id derived from the
/// path `/sql-counter/{name}` (so every name gets its own instance).
pub async fn handle_sql_counter(
    req: Request,
    env: Env,
    _data: super::SomeSharedData,
) -> Result<Response> {
    let uri = req.url_parsed()?;
    let mut segments = uri.path_segments().unwrap();
    let _ = segments.next();
    let name = segments.next().unwrap_or("default");

    let remaining_path: Vec<&str> = segments.collect();
    let full_path = if remaining_path.is_empty() {
        "https://fake-host/".to_string()
    } else {
        format!("https://fake-host/{}", remaining_path.join("/"))
    };

    let namespace = env.sql_counter();
    let stub = namespace.get(&namespace.id_from_name(name)?)?;
    stub.fetch_with_str(&full_path).await
}

use worker::{
    durable_object, wasm_bindgen, DurableObject, Env, Request, Response, Result, SqlStorage, State,
    Storage,
};

/// A simple SQLite-backed counter stored in Durable Object storage.
///
/// Each Durable Object instance owns its own private SQLite database.  We keep a
/// single table `counter` with one row that stores the current value.
#[durable_object]
pub struct SqlCounter {
    sql: SqlStorage,
    storage: Storage,
}

impl DurableObject for SqlCounter {
    fn new(state: State, _env: Env) -> Self {
        let storage = state.storage();
        let sql = storage.sql();
        // Create table if it does not exist.  Note: `exec` is synchronous.
        sql.exec("CREATE TABLE IF NOT EXISTS counter(value INTEGER);", None)
            .expect("create table");
        Self { sql, storage }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let url = req.url()?;
        let path = url.path();

        // Parse path to determine action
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
    /// Runs one `transaction_sync` case against an empty table, reporting the result and
    /// the rows that were committed.
    fn handle_transaction_sync(&self, case: &str) -> Result<Response> {
        let sql = &self.sql;
        let storage = &self.storage;
        sql.exec("CREATE TABLE IF NOT EXISTS txn(v TEXT);", None)?;
        sql.exec("DELETE FROM txn;", None)?;
        let insert = |v: &str| {
            sql.exec("INSERT INTO txn(v) VALUES (?);", vec![v.into()])
                .map(|_| ())
        };

        // Borrowed mutably by the closures: they are not `'static`.
        let mut ran = 0;
        let result: Result<String> = match case {
            "commit" => storage.transaction_sync(|| {
                insert("a")?;
                ran += 1;
                Ok("committed".to_string())
            }),
            "rollback" => storage.transaction_sync(|| {
                insert("a")?;
                ran += 1;
                Err("rolled back".into())
            }),
            "sql-error" => storage.transaction_sync(|| {
                insert("a")?;
                ran += 1;
                sql.exec("NOT SQL", None)?;
                Ok("unreachable".to_string())
            }),
            // The inner transaction is a savepoint: its rollback keeps the outer writes.
            "nested-inner-rollback" => storage.transaction_sync(|| {
                insert("a")?;
                let inner: Result<()> = storage.transaction_sync(|| {
                    insert("b")?;
                    ran += 1;
                    Err("inner".into())
                });
                insert("c")?;
                Ok(format!("inner: {}", inner.unwrap_err()))
            }),
            "nested-outer-rollback" => storage.transaction_sync(|| {
                insert("a")?;
                storage.transaction_sync(|| {
                    ran += 1;
                    insert("b")
                })?;
                Err("outer".into())
            }),
            _ => return Response::error("unknown case", 404),
        };

        #[derive(serde::Deserialize)]
        struct Row {
            v: String,
        }
        let rows: Vec<Row> = sql
            .exec("SELECT v FROM txn ORDER BY v;", None)?
            .to_array()?;
        let rows: Vec<String> = rows.into_iter().map(|r| r.v).collect();
        let result = match result {
            Ok(value) => format!("ok: {value}"),
            Err(err) => format!("err: {err}"),
        };
        Response::ok(format!("{result}; ran={ran}; rows={}", rows.join(",")))
    }

    fn handle_increment(&self) -> Result<Response> {
        // Read current value (if any)
        #[derive(serde::Deserialize)]
        struct Row {
            value: i32,
        }

        let rows: Vec<Row> = self
            .sql
            .exec("SELECT value FROM counter LIMIT 1;", None)?
            .to_array()?;
        let current = rows.first().map_or(0, |r| r.value);
        let next = current + 1;

        // Upsert new value – simplest way: delete and insert again.
        self.sql.exec("DELETE FROM counter;", None)?;
        self.sql
            .exec("INSERT INTO counter(value) VALUES (?);", vec![next.into()])?;

        Response::ok(format!("SQL counter is now {next}"))
    }

    fn handle_set_large_value(&self, url: &worker::Url) -> Result<Response> {
        // Extract the large value from the path /set-large/{value}
        let path = url.path();
        let value_str = path.split("/set-large/").nth(1).unwrap_or("0");

        // Parse the value as i64
        let large_value: i64 = value_str
            .parse()
            .map_err(|_| worker::Error::from("Invalid number format"))?;

        // Use try_from_i64 to safely create SqlStorageValue
        let safe_value = match worker::SqlStorageValue::try_from_i64(large_value) {
            Ok(value) => value,
            Err(e) => {
                return Response::ok(format!(
                    "Error: Cannot store value {large_value} - {e}. JavaScript safe range is ±9007199254740991"
                ));
            }
        };

        // Store the safe value
        self.sql.exec("DELETE FROM counter;", None)?;
        self.sql
            .exec("INSERT INTO counter(value) VALUES (?);", vec![safe_value])?;

        Response::ok(format!("Successfully stored large value: {large_value}"))
    }
}

#[worker::send]
/// Route handler that proxies a request to our SqlCounter Durable Object with id derived from the
/// path `/sql-counter/{name}` (so every name gets its own instance).
pub async fn handle_sql_counter(
    req: Request,
    env: Env,
    _data: super::SomeSharedData,
) -> Result<Response> {
    let uri = req.url()?;
    let mut segments = uri.path_segments().unwrap();
    // skip "sql-counter"
    let _ = segments.next();
    let name = segments.next().unwrap_or("default");

    // Build the remaining path for the durable object request
    let remaining_path: Vec<&str> = segments.collect();
    let full_path = if remaining_path.is_empty() {
        "https://fake-host/".to_string()
    } else {
        format!("https://fake-host/{}", remaining_path.join("/"))
    };

    let namespace = env.durable_object("SQL_COUNTER")?;
    let stub = namespace.id_from_name(name)?.get_stub()?;
    stub.fetch_with_str(&full_path).await
}

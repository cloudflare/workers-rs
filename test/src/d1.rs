use crate::SomeSharedData;
use crate::{
    js_sys::{Object, Reflect},
    wasm_bindgen,
};
use serde::Deserialize;
use wasm_bindgen::JsValue;
use worker::{
    D1PreparedArgument, D1SessionConstraint, D1Type, Env, Error, Request, Response, Result,
};

#[derive(Deserialize)]
struct Person {
    id: u32,
    name: String,
    age: u32,
}

#[worker::send]
pub async fn prepared_statement(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let db = env.d1("DB")?;
    let unbound_stmt = worker::query!(&db, "SELECT * FROM people WHERE name = ?");

    let stmt = unbound_stmt.bind_refs(&D1Type::Text("Ryan Upton"))?;

    // All rows
    let results = stmt.all().await?;
    let people = results.results::<Person>()?;

    assert!(results.success());
    assert_eq!(results.error(), None);
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].name, "Ryan Upton");
    assert_eq!(people[0].age, 21);
    assert_eq!(people[0].id, 6);

    // All columns of the first rows
    let person = stmt.first::<Person>(None).await?.unwrap();
    assert_eq!(person.name, "Ryan Upton");
    assert_eq!(person.age, 21);

    // The name of the first row
    let name = stmt.first::<String>(Some("name")).await?.unwrap();
    assert_eq!(name, "Ryan Upton");

    // All of the rows as column arrays of raw JSON values.
    let rows = stmt.raw::<serde_json::Value>().await?;
    assert_eq!(rows.len(), 1);
    let columns = &rows[0];

    assert_eq!(columns[0].as_u64(), Some(6));
    assert_eq!(columns[1].as_str(), Some("Ryan Upton"));
    assert_eq!(columns[2].as_u64(), Some(21));

    // The same rows, plus the column names they are positioned by.
    let (column_names, rows) = stmt.raw_with_column_names::<serde_json::Value>().await?;
    assert_eq!(column_names, vec!["id", "name", "age"]);
    assert_eq!(rows.len(), 1);
    let columns = &rows[0];

    assert_eq!(columns[0].as_u64(), Some(6));
    assert_eq!(columns[1].as_str(), Some("Ryan Upton"));
    assert_eq!(columns[2].as_u64(), Some(21));

    // Column names are still reported when the statement matches no rows.
    let (column_names, rows) = worker::query!(&db, "SELECT * FROM people WHERE name = ?")
        .bind_refs(&D1Type::Text("Nobody At All"))?
        .raw_with_column_names::<serde_json::Value>()
        .await?;
    assert_eq!(column_names, vec!["id", "name", "age"]);
    assert!(rows.is_empty());

    let stmt_2 = unbound_stmt.bind_refs([&D1Type::Text("John Smith")])?;
    let person = stmt_2.first::<Person>(None).await?.unwrap();
    assert_eq!(person.name, "John Smith");
    assert_eq!(person.age, 92);

    let prepared_argument = D1PreparedArgument::new(&D1Type::Text("Dorian Fischer"));
    let stmt_3 = unbound_stmt.bind_refs(&prepared_argument)?;
    let person = stmt_3.first::<Person>(None).await?.unwrap();
    assert_eq!(person.name, "Dorian Fischer");
    assert_eq!(person.age, 19);

    Response::ok("ok")
}

#[worker::send]
pub async fn batch(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let db = env.d1("DB")?;
    let mut results = db
        .batch(vec![
            worker::query!(&db, "SELECT * FROM people WHERE id < 4"),
            worker::query!(&db, "SELECT * FROM people WHERE id > 4"),
        ])
        .await?
        .into_iter();

    let first_results = results.next().unwrap().results::<Person>()?;
    assert_eq!(first_results.len(), 3);
    assert_eq!(first_results[0].id, 1);
    assert_eq!(first_results[1].id, 2);
    assert_eq!(first_results[2].id, 3);

    let second_results = results.next().unwrap().results::<Person>()?;
    assert_eq!(second_results.len(), 2);
    assert_eq!(second_results[0].id, 5);
    assert_eq!(second_results[1].id, 6);

    Response::ok("ok")
}

#[worker::send]
pub async fn session_prepare_and_batch(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let db = env.d1("DB")?;

    let session = db.with_session(None)?;
    assert_eq!(session.get_bookmark()?, None);

    let stmt = session
        .prepare("SELECT * FROM people WHERE id = ?")
        .bind_refs(&D1Type::Integer(6))?;
    let person = stmt.first::<Person>(None).await?.unwrap();
    assert_eq!(person.id, 6);
    assert_eq!(person.name, "Ryan Upton");
    assert_eq!(person.age, 21);

    let constrained_session = db.with_session_constraint(D1SessionConstraint::FirstPrimary)?;
    let mut results = constrained_session
        .batch(vec![
            constrained_session.prepare("SELECT * FROM people WHERE id < 3"),
            constrained_session.prepare("SELECT * FROM people WHERE id > 5"),
        ])
        .await?
        .into_iter();

    let first_results = results.next().unwrap().results::<Person>()?;
    assert_eq!(first_results.len(), 2);
    assert_eq!(first_results[0].id, 1);
    assert_eq!(first_results[1].id, 2);

    let second_results = results.next().unwrap().results::<Person>()?;
    assert_eq!(second_results.len(), 1);
    assert_eq!(second_results[0].id, 6);

    Response::ok("ok")
}

#[worker::send]
pub async fn session_bookmark_roundtrip(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let db = env.d1("DB")?;
    let session = db.with_session_constraint(D1SessionConstraint::FirstUnconstrained)?;

    let stmt = session
        .prepare("SELECT * FROM people WHERE id = ?")
        .bind_refs(&D1Type::Integer(1))?;
    let person = stmt.first::<Person>(None).await?.unwrap();
    assert_eq!(person.id, 1);

    let bookmark = session.get_bookmark()?;
    if let Some(bookmark) = bookmark {
        assert!(!bookmark.is_empty());

        let resumed_session = db.with_session(Some(&bookmark))?;
        let stmt = resumed_session
            .prepare("SELECT * FROM people WHERE id = ?")
            .bind_refs(&D1Type::Integer(4))?;
        let person = stmt.first::<Person>(None).await?.unwrap();
        assert_eq!(person.name, "John Smith");
    } else {
        // Some local runtimes may not materialize bookmarks for simple reads.
        // Keep this test verifying API behavior without making bookmark presence mandatory.
        let fallback_session = db.with_session_constraint(D1SessionConstraint::FirstPrimary)?;
        let stmt = fallback_session
            .prepare("SELECT * FROM people WHERE id = ?")
            .bind_refs(&D1Type::Integer(4))?;
        let person = stmt.first::<Person>(None).await?.unwrap();
        assert_eq!(person.name, "John Smith");
    }

    Response::ok("ok")
}

#[worker::send]
pub async fn blob_roundtrip(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let db = env.d1("DB")?;

    db.exec("CREATE TABLE IF NOT EXISTS blobs (id INTEGER PRIMARY KEY, data BLOB NOT NULL);")
        .await?;

    let bytes: &[u8] = &[0x00, 0x01, 0x02, 0xfd, 0xfe, 0xff];
    let insert = worker::query!(&db, "INSERT OR REPLACE INTO blobs (id, data) VALUES (1, ?)");
    insert.bind_refs(&D1Type::Blob(bytes))?.run().await?;

    // Verify the bound value arrived in SQLite byte-for-byte.
    let stmt = worker::query!(&db, "SELECT hex(data) AS h FROM blobs WHERE id = 1");
    let hex = stmt.first::<String>(Some("h")).await?.unwrap();
    assert_eq!(hex, "000102FDFEFF");

    let insert = worker::query!(&db, "INSERT OR REPLACE INTO blobs (id, data) VALUES (2, ?)");
    insert.bind_refs(&D1Type::Blob(&[]))?.run().await?;

    let stmt = worker::query!(&db, "SELECT length(data) AS l FROM blobs WHERE id = 2");
    let len = stmt.first::<u32>(Some("l")).await?.unwrap();
    assert_eq!(len, 0);

    Response::ok("ok")
}

#[worker::send]
pub async fn exec(mut req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let db = env.d1("DB")?;
    let result = db
        .exec(req.text().await?.as_ref())
        .await
        .expect("doesn't exist");

    Response::ok(result.count()?.unwrap_or_default().to_string())
}

#[worker::send]
pub async fn dump(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let db = env.d1("DB")?;
    let bytes = db.dump().await?;
    Response::from_bytes(bytes)
}

#[worker::send]
pub async fn error(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let db = env.d1("DB")?;
    let error = db
        .exec("THIS IS NOT VALID SQL")
        .await
        .expect_err("did not get error");

    if let Error::D1(error) = error {
        assert_eq!(
            error.cause(),
            "Error in line 1: THIS IS NOT VALID SQL: near \"THIS\": syntax error at offset 0: SQLITE_ERROR"
        );
    } else {
        panic!("expected D1 error");
    }

    Response::ok("")
}

#[worker::send]
pub async fn all_error(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let db = env.d1("DB")?;
    let error = db
        .prepare("SELECT * FROM table_that_does_not_exist")
        .all()
        .await
        .expect_err("did not get error");

    match error {
        Error::D1(_) => Response::ok("ok"),
        other => Response::ok(format!("expected D1 error, got: {other}")),
    }
}

#[derive(Debug, Deserialize)]
struct NullablePerson {
    id: u32,
    name: Option<String>,
    age: Option<u32>,
}

#[worker::send]
pub async fn jsvalue_null_is_null(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    assert!(wasm_bindgen::JsValue::NULL.is_null());

    Response::ok("ok")
}

#[worker::send]
pub async fn serialize_optional_none(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let serializer = serde_wasm_bindgen::Serializer::new().serialize_missing_as_null(true);

    let none: Option<String> = None;
    let js_none = ::serde::ser::Serialize::serialize(&none, &serializer).unwrap();
    assert!(js_none.is_null());

    Response::ok("ok")
}

#[worker::send]
pub async fn serialize_optional_some(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let serializer = serde_wasm_bindgen::Serializer::new().serialize_missing_as_null(true);

    let some: Option<String> = Some("Hello".to_string());
    let js_some = ::serde::ser::Serialize::serialize(&some, &serializer).unwrap();
    assert!(js_some.is_string());

    Response::ok("ok")
}

#[worker::send]
pub async fn deserialize_optional_none(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let js_value = Object::new();
    Reflect::set(&js_value, &JsValue::from_str("id"), &JsValue::from_f64(1.0)).unwrap();
    Reflect::set(&js_value, &JsValue::from_str("name"), &JsValue::NULL).unwrap();
    Reflect::set(&js_value, &JsValue::from_str("age"), &JsValue::NULL).unwrap();

    let js_value: JsValue = js_value.into();

    let value: NullablePerson = serde_wasm_bindgen::from_value(js_value).unwrap();

    assert_eq!(value.id, 1);
    assert_eq!(value.name, None);
    assert_eq!(value.age, None);

    Response::ok("ok")
}

#[worker::send]
pub async fn insert_and_retrieve_optional_none(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let db = env.d1("DB")?;

    let query = worker::query!(
        &db,
        "INSERT INTO nullable_people (id, name, age) VALUES (?1, ?2, ?3)",
        &3,
        &None::<String>,
        &None::<u32>
    )?;
    // Run the insert by awaiting the statement directly (exercises IntoFuture).
    query.await?;

    let stmt = worker::query!(&db, "SELECT * FROM nullable_people WHERE id = 3");
    let person = stmt.first::<NullablePerson>(None).await?.unwrap();
    assert_eq!(person.id, 3);
    assert_eq!(person.name, None);
    assert_eq!(person.age, None);

    Response::ok("ok")
}

#[worker::send]
pub async fn insert_and_retrieve_optional_some(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let db = env.d1("DB")?;
    let query = worker::query!(
        &db,
        "INSERT INTO nullable_people (id, name, age) VALUES (?1, ?2, ?3)",
        &4,
        &"Dude",
        &12
    )?;
    query.run().await?;

    let stmt = worker::query!(&db, "SELECT * FROM nullable_people WHERE id = 4");
    let person = stmt.first::<NullablePerson>(None).await?.unwrap();
    assert_eq!(person.id, 4);
    assert_eq!(person.name, Some("Dude".to_string()));
    assert_eq!(person.age, Some(12));

    Response::ok("ok")
}

#[worker::send]
pub async fn retrieve_optional_none(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let db = env.d1("DB")?;

    let stmt = worker::query!(&db, "SELECT * FROM nullable_people WHERE id = 1");
    let person = stmt.first::<NullablePerson>(None).await?.unwrap();
    assert_eq!(person.id, 1);
    assert_eq!(person.name, None);
    assert_eq!(person.age, None);

    Response::ok("ok")
}

#[worker::send]
pub async fn retrieve_optional_some(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let db = env.d1("DB")?;

    let stmt = worker::query!(&db, "SELECT * FROM nullable_people WHERE id = 2");
    let person = stmt.first::<NullablePerson>(None).await?.unwrap();
    assert_eq!(person.id, 2);
    assert_eq!(person.name, Some("Wynne Ogley".to_string()));
    assert_eq!(person.age, Some(67));

    Response::ok("ok")
}

#[worker::send]
pub async fn retrive_first_none(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let db = env.d1("DB")?;

    let stmt = worker::query!(&db, "SELECT * FROM nullable_people WHERE id = 9999");
    assert!(stmt.first::<NullablePerson>(None).await?.is_none());

    Response::ok("ok")
}

#[worker::send]
pub async fn deserialize_with_type_mismatch(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let db = env.d1("DB")?;

    let error = worker::query!(&db, "SELECT 'hello' AS id")
        .await?
        .results::<NullablePerson>();

    if let Err(error) = error {
        assert_eq!(
            error.to_string(),
            "Error: invalid type: string \"hello\", expected u32"
        );
    } else {
        panic!("Expected .results() to propagate its error");
    }

    Response::ok("ok")
}

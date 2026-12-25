use super::SomeSharedData;
use crate::Env;
use blake2::Blake2b512;
use blake2::Digest;
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsCast;
use worker::*;

use crate::util::query;

/// `worker::FormEntry`, over the generated `File | string` union.
enum FormEntry {
    Field(String),
    File(File),
}

/// `get` and `getAll` each have their own `File | string` union.
macro_rules! form_entry_from {
    ($($union:ident),*) => {$(
        impl From<$union> for FormEntry {
            fn from(value: $union) -> Self {
                match value {
                    $union::File(file) => Self::File(file),
                    $union::String(text) => Self::Field(text),
                }
            }
        }
    )*};
}
form_entry_from!(FormDataGetResult, FormDataGetAllResult);

pub async fn handle_formdata_name(
    req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let form = req.form_data().await?;
    const NAME: &str = "name";
    let bad_request = Response::builder().error("Bad Request", 400);

    if !form.has(NAME) {
        return bad_request;
    }

    let names: Vec<String> = form
        .get_all(NAME)
        .into_iter()
        .map(|entry| match FormEntry::from(entry) {
            FormEntry::Field(s) => s,
            FormEntry::File(f) => f.name(),
        })
        .collect();
    if names.len() > 1 {
        return Response::builder().from_json(&serde_json::json!({ "names": names }));
    }

    if let Some(value) = form.get(NAME).map(FormEntry::from) {
        match value {
            FormEntry::Field(v) => Response::builder().from_json(&serde_json::json!({ NAME: v })),
            FormEntry::File(_) => bad_request,
        }
    } else {
        bad_request
    }
}

#[derive(Deserialize, Serialize)]
struct FileSize {
    name: String,
    size: u32,
}

pub async fn handle_formdata_file_size(
    req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let form = req.form_data().await?;

    if let Some(entry) = form.get("file").map(FormEntry::from) {
        return match entry {
            FormEntry::File(file) => {
                let kv: KvNamespace = env.file_sizes();

                let b = file.bytes().await?.to_vec();
                let record = FileSize {
                    name: file.name(),
                    size: u32::try_from(b.len()).unwrap(),
                };

                let mut hasher = Blake2b512::new();
                hasher.update(&b);
                let hash = hasher.finalize();
                let key = hex::encode(&hash[..]);

                let val = serde_json::to_string(&record)?;
                kv.put(&key, &val).await?;

                let keys: Vec<serde_json::Value> = kv
                    .list()
                    .await?
                    .keys()
                    .into_iter()
                    .map(|key| serde_json::json!({ "name": key.name(), "expiration": key.expiration().map(|e| *e) }))
                    .collect();
                Response::builder().from_json(&keys)
            }
            FormEntry::Field(_) => Response::builder().error("Bad Request", 400),
        };
    }

    Response::builder().error("Bad Request", 400)
}

pub async fn handle_formdata_file_size_hash(
    req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let uri = req.url_parsed()?;
    let mut segments = uri.path_segments().unwrap();
    let hash = segments.nth(1);
    if let Some(hash) = hash {
        let kv = env.file_sizes();
        return match kv.get(hash).await? {
            Some(val) => {
                let val: FileSize = serde_json::from_str(&val)?;
                Response::builder().from_json(&val)
            }
            None => Response::builder().error("Not Found", 404),
        };
    }

    Response::builder().error("Bad Request", 400)
}

pub async fn handle_is_secret(req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let form = req.form_data().await?;
    if let Some(secret) = form.get("secret").map(FormEntry::from) {
        match secret {
            FormEntry::Field(name) => {
                return Response::builder().ok(env.secret(&name).unwrap_or_default());
            }
            FormEntry::File(_) => return Response::builder().error("Bad Request", 400),
        };
    }

    Response::builder().error("Bad Request", 400)
}

async fn upload(req: &Request) -> Result<File> {
    match req.form_data().await?.get("upload") {
        Some(FormDataGetResult::File(file)) => Ok(file),
        _ => Err("no file field `upload`".into()),
    }
}

pub async fn handle(req: Request, segments: &[&str]) -> Result<Response> {
    let body = match segments {
        ["get"] => match req.form_data().await?.get(query(&req, "name")?) {
            Some(FormDataGetResult::String(text)) => format!("string:{text}"),
            Some(FormDataGetResult::File(file)) => {
                format!("file:{}:{}:{}", file.name(), file.type_(), file.size())
            }
            None => "null".to_owned(),
        },
        ["file-text"] => upload(&req).await?.text().await?,
        ["file-bytes"] => hex::encode(upload(&req).await?.bytes().await?.to_vec()),
        ["entries"] => req
            .form_data()
            .await?
            .entries()
            .into_iter()
            .map(|entry| {
                let (name, value) = entry.into_tuple();
                match value.dyn_into::<File>() {
                    Ok(file) => format!("{name}=file:{}", file.name()),
                    Err(value) => {
                        format!("{name}=string:{}", value.as_string().unwrap_or_default())
                    }
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        ["build"] => {
            let blob = Blob::new_with_bits(&[
                BlobBits::String("ab".to_owned()),
                BlobBits::String("c".to_owned()),
            ])?;
            let file = File::new(
                Some(&[FileBits::Blob(blob), FileBits::String("d".to_owned())]),
                "f.txt",
            )?;
            let form = FormData::new();
            form.append("k", "v");
            form.append_with_blob("k", &file);
            let mut values = Vec::new();
            for value in form.get_all("k") {
                values.push(match value {
                    FormDataGetAllResult::String(text) => format!("string:{text}"),
                    FormDataGetAllResult::File(file) => {
                        format!("file:{}:{}", file.name(), file.text().await?)
                    }
                });
            }
            values.join(",")
        }
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}

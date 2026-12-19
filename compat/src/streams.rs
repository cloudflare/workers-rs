use std::cell::Cell;

use js_sys::{Function, JsOption, JsString, Promise, Uint8Array, Undefined};
use wasm_bindgen::JsCast;
use worker::*;

const CHUNKS: [&str; 3] = ["one", "two", "three"];

type Source<R> = Function<fn(ReadableStreamDefaultController<R>) -> JsOption<Promise<Undefined>>>;
type Transform = Function<
    fn(JsString, TransformStreamDefaultController<JsString>) -> JsOption<Promise<Undefined>>,
>;

/// A stream whose source's `start` enqueues every chunk and closes.
fn from_start(chunks: [&'static str; 3]) -> Result<ReadableStream<JsString>> {
    let start: Source<JsString> = Function::once(
        move |controller: ReadableStreamDefaultController<JsString>| {
            for chunk in chunks {
                controller
                    .enqueue_with_chunk(JsString::from(chunk))
                    .expect("could not enqueue a start chunk");
            }
            controller.close().expect("could not close after start");
            JsOption::new()
        },
    );
    let source = UnderlyingSource::builder_typed().start(&start).build();
    ReadableStream::new_with_underlying_source(&source)
}

/// Reads a stream of strings to its end with a reader.
async fn read_all(stream: &ReadableStream<JsString>) -> Result<String> {
    let reader = stream.get_reader()?;
    let mut chunks = Vec::new();
    loop {
        let chunk = reader.read().await?;
        if chunk.done() {
            return Ok(chunks.join(","));
        }
        chunks.push(chunk.value().map(String::from).unwrap_or_default());
    }
}

pub async fn handle(segments: &[&str]) -> Result<Response> {
    let body = match segments {
        ["source-start"] => read_all(&from_start(CHUNKS)?).await?,
        ["source-pull"] => {
            let next = Cell::new(0);
            let pull: Source<JsString> = Function::from_fn(
                move |controller: ReadableStreamDefaultController<JsString>| {
                    match CHUNKS.get(next.get()) {
                        Some(chunk) => {
                            controller
                                .enqueue_with_chunk(JsString::from(*chunk))
                                .expect("could not enqueue a pulled chunk");
                            next.set(next.get() + 1);
                        }
                        None => controller
                            .close()
                            .expect("could not close after the last pull"),
                    }
                    JsOption::new()
                },
            );
            let source = UnderlyingSource::builder_typed().pull(&pull).build();
            read_all(&ReadableStream::new_with_underlying_source(&source)?).await?
        }
        ["transform"] => {
            let transform: Transform = Function::from_fn(
                |chunk: JsString, controller: TransformStreamDefaultController<JsString>| {
                    controller
                        .enqueue_with_chunk(chunk.to_upper_case())
                        .expect("could not enqueue the transformed chunk");
                    JsOption::new()
                },
            );
            let transformer = Transformer::builder_typed().transform(&transform).build();
            let upper = TransformStream::new_with_transformer(&transformer)?;
            let piped = from_start(CHUNKS)?.pipe_to(&upper.writable());
            let chunks = read_all(&upper.readable()).await?;
            piped.await?;
            chunks
        }
        ["tee"] => {
            let (a, b) = from_start(CHUNKS)?.tee()?.into_tuple();
            format!("{}|{}", read_all(&a).await?, read_all(&b).await?)
        }
        ["body"] => {
            let start: Source<Uint8Array> =
                Function::once(|controller: ReadableStreamDefaultController<Uint8Array>| {
                    for line in ["first chunk\n", "second chunk\n"] {
                        controller
                            .enqueue_with_chunk(Uint8Array::from(line.as_bytes()))
                            .expect("could not enqueue a body chunk");
                    }
                    controller.close().expect("could not close the body");
                    JsOption::new()
                });
            let source = UnderlyingSource::builder_typed().start(&start).build();
            let stream = ReadableStream::new_with_underlying_source(&source)?;
            return Ok(Response::new_with_readable_stream(&stream)?);
        }
        ["encoder"] => {
            let encoder = TextEncoderStream::new()?;
            let body: ReadableStream<Uint8Array> =
                from_start(["one ", "two ", "three"])?.pipe_through(encoder.unchecked_ref())?;
            return Ok(Response::new_with_readable_stream(&body)?);
        }
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}

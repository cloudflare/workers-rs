Read and write request and response bodies as streams, without holding the
whole body in memory.

# Read a body

[`Request::bytes_stream`](crate::Request::bytes_stream) and
[`Response::bytes_stream`](crate::Response::bytes_stream) return the body as a
[`ByteStream`](crate::ByteStream), a Rust `Stream` of `Result<Vec<u8>>` chunks.
They return `None` when there is no body.

```rust,no_run
use futures_util::TryStreamExt;
use worker::*;

async fn count_bytes(req: Request) -> Result<usize> {
    let Some(mut body) = req.bytes_stream() else {
        return Ok(0);
    };
    let mut total = 0;
    while let Some(chunk) = body.try_next().await? {
        total += chunk.len();
    }
    Ok(total)
}
```

Dropping a `ByteStream` that has been read from cancels the underlying stream.
[`ByteStream::into_inner`](crate::ByteStream::into_inner) gives the JavaScript
`ReadableStream` back instead.

# Write a body from Rust

[`ResponseInitBuilder::from_stream`](crate::ResponseInitBuilder::from_stream)
sends any `TryStream` of byte chunks as the response body. Chunks can be
anything that converts into `Vec<u8>`, such as `String` or `Vec<u8>`.

```rust,no_run
use futures_util::{stream, StreamExt, TryStreamExt};
use worker::*;

#[event(fetch)]
async fn fetch(req: Request, _env: js_sys::Object, _ctx: ExecutionContext) -> Result<Response> {
    // Upper-case the request body as it arrives.
    let Some(mut body) = req.bytes_stream() else {
        return Response::builder().ok("");
    };
    // Read the first chunk before returning; see the note below.
    let first = body.try_next().await?;
    let upper = stream::iter(first.map(Ok))
        .chain(body)
        .map_ok(|chunk| chunk.to_ascii_uppercase());
    Response::builder()
        .header("content-type", "text/plain")?
        .from_stream(upper)
}

fn numbers() -> Result<Response> {
    let lines = stream::iter((1..=3).map(|n| Ok::<_, Error>(format!("{n}\n"))));
    Response::builder().from_stream(lines)
}
```

**Note:** in this release, a response body made from the request's
`ByteStream` must read from it before the handler returns. A `ByteStream`
takes its reader on its first read, and a response body is first read after
the handler returns, by which time the runtime has locked the unread request
body: the response then fails with "This ReadableStream is currently locked to
a reader". Reading the first chunk in the handler, as above, avoids this. To
forward a body unchanged, pass the JavaScript stream on instead
([Pass a body through](#pass-a-body-through)).

An error from the stream errors the response body; the client sees a
truncated response.

[`readable_stream_from`](crate::readable_stream_from) does the same conversion
and returns the JavaScript `ReadableStream`, for APIs that take one, such as
`KvNamespace::put_stream`. `R2Bucket::put` needs a stream of known length, so
for R2 pipe the stream through a [`FixedLengthStream`](crate::FixedLengthStream)
of the body's length:

```rust,no_run
use futures_util::stream;
use wasm_bindgen::convert::Upcast;
use worker::*;

async fn upload(bucket: &R2Bucket) -> Result<()> {
    let chunks = stream::iter(["hello ", "world"].map(|s| Ok::<_, Error>(s.to_owned())));
    let body = readable_stream_from(chunks);
    // The total length, in bytes, must be known up front.
    let fixed = FixedLengthStream::new(11.0)?;
    // Piping starts at once; the upload reads what it writes.
    let body: &ReadableStream = body.upcast();
    let piped = body.pipe_to(&fixed.writable());
    bucket.put("greeting", &fixed.readable()).await?;
    piped.await?;
    Ok(())
}
```

# Pass a body through

To forward a body without reading it in Rust, pass the JavaScript stream on.
Nothing is copied through WebAssembly memory.

```rust,no_run
use worker::*;

async fn proxy(url: &str) -> Result<Response> {
    let upstream = Fetch::from(url).send().await?;
    let (builder, body) = upstream.into_parts();
    builder.header("x-proxied", "1")?.body(body)
}
```

[`Response::into_parts`](crate::Response::into_parts) splits a response into
a builder with its status and headers and the body stream, because a
JavaScript `Response` can't be changed in place.

# Long-lived streams

A stream can wait between chunks, for example to send server-sent events:

```rust,no_run
use std::time::Duration;
use futures_util::stream;
use worker::*;

fn events() -> Result<Response> {
    let ticks = stream::unfold(0u32, |n| async move {
        Delay::from(Duration::from_secs(1)).await;
        Some((Ok::<_, Error>(format!("data: {n}\n\n")), n + 1))
    });
    Response::builder()
        .header("content-type", "text/event-stream")?
        .from_stream(ticks)
}
```

Use [`ExecutionContext::spawn`](crate::ExecutionContext::spawn) for work that
must finish even if the client goes away; a response stream stops when the
client disconnects.

<!-- TODO: PR #1229 (open, not on this branch) changes from_stream to write
through an IdentityTransformStream and read with a BYOB reader. With it, a
from_stream stream is only dropped at its next write after the client
disconnects, and the new `from_live_stream` / `live_readable_stream_from` drop
it at once. When #1229 lands, document: use `from_live_stream` for event
streams and long polls. Also document that chunk boundaries can be merged. -->

# Under the `http` feature

With the `http` feature, a handler can take
[`HttpRequest`](crate::HttpRequest) (`http::Request<ByteStream>`) and return
`http::Response<B>` for any `http_body::Body`, such as axum's body. The
request body is the same `ByteStream`.

use std::any::Any;
use std::future::{poll_fn, Future};
use std::pin::{pin, Pin};
use std::task::{Context, Poll};

use futures_util::{Stream, StreamExt, TryStream, TryStreamExt};
use js_sys::{ArrayBuffer, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::{
    Error, IdentityTransformStream, ReadableStream, ReadableStreamByobReader,
    ReadableStreamDefaultReader, ReadableStreamReadResult, Request, Response, ResponseInitBuilder,
    Result, WritableStreamDefaultWriter,
};

/// A `ReadableStream` of bytes as a Rust `Stream` of chunks; also the body type of
/// `http::Request`/`http::Response` under the `http` feature, where a request without a
/// body is the empty stream.
///
/// The JS stream is kept as it was given and only locked to a reader on the first poll,
/// so `into_inner()` hands the original object back rather than re-wrapping the Rust side
/// as a new `ReadableStream`. Dropping a `ByteStream` that was polled cancels the stream,
/// as a dropped body should; `into_inner()` only releases the reader's lock, so a
/// consumer can continue from the chunks not yet read.
///
/// A byte stream (such as a request or fetch body) is read with a BYOB reader into one
/// reused 64 KiB buffer, so a read takes whatever has arrived up to that size; any other
/// stream is read chunk by chunk.
#[derive(Debug)]
pub struct ByteStream {
    raw: Option<ReadableStream<Uint8Array>>,
    reader: Option<Reader>,
    pending: Option<JsFuture<ReadableStreamReadResult<Uint8Array>, Error>>,
    /// The BYOB buffer, handed back by each read for the next.
    buffer: Option<ArrayBuffer>,
    done: bool,
}

/// The most bytes one read of a byte stream returns.
const READ_CHUNK: u32 = 64 * 1024;

#[derive(Debug)]
enum Reader {
    Byob(ReadableStreamByobReader),
    Default(ReadableStreamDefaultReader<Uint8Array>),
}

impl Reader {
    fn release_lock(&self) {
        let _ = match self {
            Reader::Byob(reader) => reader.release_lock(),
            Reader::Default(reader) => reader.release_lock(),
        };
    }

    async fn cancel(self) {
        let _ = match self {
            Reader::Byob(reader) => JsFuture::from(reader.cancel()).await,
            Reader::Default(reader) => JsFuture::from(reader.cancel()).await,
        };
    }
}

// SAFETY: single-threaded target; see `crate::send`.
#[cfg(not(target_feature = "atomics"))]
unsafe impl Send for ByteStream {}

impl ByteStream {
    /// A stream that is already at its end.
    pub fn empty() -> Self {
        Self {
            raw: None,
            reader: None,
            pending: None,
            buffer: None,
            done: true,
        }
    }

    /// Back to the JS `ReadableStream` this was made from, releasing the reader's lock;
    /// `None` for the empty stream.
    pub fn into_inner(mut self) -> Option<ReadableStream<Uint8Array>> {
        self.pending = None;
        if let Some(reader) = self.reader.take() {
            reader.release_lock();
        }
        self.raw.take()
    }

    /// The JS stream if nothing was read from it yet, else the stream itself.
    fn into_unread(mut self) -> std::result::Result<ReadableStream<Uint8Array>, Self> {
        match (&self.reader, self.done) {
            (None, false) => Ok(self.raw.take().expect("a stream not at its end has one")),
            _ => Err(self),
        }
    }
}

impl From<ReadableStream<Uint8Array>> for ByteStream {
    fn from(stream: ReadableStream<Uint8Array>) -> Self {
        Self {
            raw: Some(stream),
            reader: None,
            pending: None,
            buffer: None,
            done: false,
        }
    }
}

/// A stream of unknown chunk type is read as bytes, e.g. a KV or R2 value.
impl From<ReadableStream> for ByteStream {
    fn from(stream: ReadableStream) -> Self {
        stream.unchecked_into::<ReadableStream<Uint8Array>>().into()
    }
}

impl Drop for ByteStream {
    fn drop(&mut self) {
        if let Some(reader) = self.reader.take() {
            wasm_bindgen_futures::spawn_local(reader.cancel());
        }
    }
}

impl ByteStream {
    fn poll_read(&mut self, cx: &mut Context<'_>) -> Poll<Result<Option<Vec<u8>>>> {
        if self.reader.is_none() {
            let Some(raw) = self.raw.as_ref() else {
                return Poll::Ready(Ok(None));
            };
            // Only byte streams have a BYOB reader; for any other, getReader throws.
            let reader = match raw.get_reader_byob() {
                Ok(reader) => Reader::Byob(reader),
                Err(_) => match raw.get_reader() {
                    Ok(reader) => Reader::Default(reader),
                    Err(e) => return Poll::Ready(Err(e.into())),
                },
            };
            self.reader = Some(reader);
        }
        if self.pending.is_none() {
            let read = match self.reader.as_ref().expect("reader acquired above") {
                Reader::Byob(reader) => {
                    let buffer = self
                        .buffer
                        .take()
                        .unwrap_or_else(|| ArrayBuffer::new(READ_CHUNK as usize));
                    let view = Uint8Array::new_with_byte_offset_and_length(&buffer, 0, READ_CHUNK);
                    reader.read(view)
                }
                Reader::Default(reader) => reader.read(),
            };
            self.pending = Some(JsFuture::from(read));
        }
        let pending = self.pending.as_mut().expect("read started above");
        let result = futures_util::ready!(Pin::new(pending).poll(cx));
        self.pending = None;
        let result = result?;
        let chunk = result.value();
        if let (Some(chunk), Some(Reader::Byob(_))) = (&chunk, &self.reader) {
            // The read transferred the buffer into the returned view; the next read reuses it.
            self.buffer = Some(chunk.buffer());
        }
        Poll::Ready(Ok(match chunk {
            _ if result.done() => None,
            Some(chunk) => Some(chunk.to_vec()),
            None => Some(Vec::new()),
        }))
    }
}

impl Stream for ByteStream {
    type Item = Result<Vec<u8>>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        let item = match futures_util::ready!(this.poll_read(cx)) {
            Ok(Some(chunk)) => Some(Ok(chunk)),
            Ok(None) => None,
            // The platform rejects pending reads with "aborted" when the other side goes
            // away; that is the end of the stream, not an error.
            Err(Error::Js(crate::JsException::Error(e))) if e.message() == "aborted" => None,
            Err(Error::Js(crate::JsException::Other(value))) if value == "aborted" => None,
            Err(e) => Some(Err(e)),
        };
        if !matches!(item, Some(Ok(_))) {
            this.done = true;
            this.reader = None;
        }
        Poll::Ready(item)
    }
}

#[cfg(feature = "http")]
impl http_body::Body for ByteStream {
    type Data = bytes::Bytes;
    type Error = Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>>>> {
        self.poll_next(cx)
            .map_ok(|chunk| http_body::Frame::data(bytes::Bytes::from(chunk)))
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }
}

/// The most bytes [`readable_stream_from`] gathers from a Rust stream into one write.
///
/// Each write costs a promise and a pass through the platform's stream and HTTP layers,
/// whatever its size, so small chunks that are ready together go out as one.
const WRITE_CHUNK: usize = 64 * 1024;

/// Turns a Rust byte stream into a JS `ReadableStream` of `Uint8Array` chunks,
/// the form `BodyInit` names; errors reject the read.
///
/// The stream is the readable side of an `IdentityTransformStream`, written from Rust.
/// Chunks the Rust stream has ready at once are gathered into writes of up to 64 KiB;
/// a chunk that is not ready yet never holds back what is already gathered. Each write
/// is awaited before the next, so the producer can run about one 64 KiB write ahead of
/// the reader. When the reader cancels, the Rust stream is dropped. An unread
/// [`ByteStream`] whose JS stream is not locked is not read in Rust at all: its JS
/// stream is piped into the `IdentityTransformStream`, which the platform does on its
/// own, and for less than passing that stream on as is.
pub fn readable_stream_from<S>(stream: S) -> ReadableStream<Uint8Array>
where
    S: TryStream + 'static,
    S::Ok: Into<Vec<u8>>,
    S::Error: Into<Error>,
{
    let mut slot = Some(stream);
    if let Some(bytes) = (&mut slot as &mut dyn Any).downcast_mut::<Option<ByteStream>>() {
        match bytes.take().map(ByteStream::into_unread) {
            Some(Ok(raw)) if !raw.locked() => return piped(raw),
            // A locked stream cannot be piped: `pipeTo` would reject without touching the
            // destination, leaving the body open. Read in Rust, the failed `getReader`
            // errors the body instead.
            Some(Ok(raw)) => *bytes = Some(ByteStream::from(raw)),
            Some(Err(polled)) => *bytes = Some(polled),
            None => {}
        }
    }
    let stream = slot
        .expect("only taken when returned")
        .into_stream()
        .map(|chunk| chunk.map(Into::into).map_err(Into::into));
    // Neither can fail on the Workers runtime: the class is a global there, and a new
    // stream is unlocked.
    let identity = IdentityTransformStream::new().expect("IdentityTransformStream exists");
    let writer = identity
        .writable()
        .get_writer()
        .expect("a new stream is unlocked");
    wasm_bindgen_futures::spawn_local(write_all(stream, writer));
    identity.readable().unchecked_into()
}

/// `raw`, which must not be locked, piped into a new `IdentityTransformStream`, whose
/// readable side is returned.
fn piped(raw: ReadableStream<Uint8Array>) -> ReadableStream<Uint8Array> {
    let identity = IdentityTransformStream::new().expect("IdentityTransformStream exists");
    let done = raw.pipe_to(identity.writable().unchecked_ref());
    // Both streams are unlocked, so the pipe starts, and its errors reach the reader
    // through the stream; this only handles the promise.
    wasm_bindgen_futures::spawn_local(async move {
        let _ = JsFuture::from(done).await;
    });
    identity.readable().unchecked_into()
}

/// Writes the chunks of `stream` to `writer`, gathered as [`readable_stream_from`] says,
/// then closes it, or aborts it with the stream's error.
async fn write_all(
    stream: impl Stream<Item = Result<Vec<u8>>>,
    writer: WritableStreamDefaultWriter,
) {
    let mut stream = pin!(stream);
    // One buffer for the whole stream; it is only touched again once its write resolved.
    let mut gathered: Vec<u8> = Vec::new();
    // A chunk that did not fit after what was gathered, written next.
    let mut carry: Option<Vec<u8>> = None;
    loop {
        let mut end = None;
        loop {
            let next = if let Some(chunk) = carry.take() {
                Some(Ok(chunk))
            } else if gathered.is_empty() {
                stream.next().await
            } else {
                // Polled with this task's own waker, so a chunk that is not ready yet wakes
                // the task as any await would, whatever the stream does with its wakers.
                match poll_fn(|cx| Poll::Ready(stream.as_mut().poll_next(cx))).await {
                    Poll::Ready(next) => next,
                    Poll::Pending => break,
                }
            };
            let chunk = match next {
                Some(Ok(chunk)) => chunk,
                Some(Err(e)) => {
                    end = Some(Err(e));
                    break;
                }
                None => {
                    end = Some(Ok(()));
                    break;
                }
            };
            if chunk.is_empty() {
                continue;
            }
            if gathered.is_empty() && chunk.len() >= WRITE_CHUNK {
                // Large enough on its own: written from where it is, without a copy.
                if write(&writer, &chunk).await.is_err() {
                    return;
                }
            } else if gathered.len() + chunk.len() > WRITE_CHUNK {
                carry = Some(chunk);
                break;
            } else {
                if gathered.capacity() == 0 {
                    gathered.reserve_exact(WRITE_CHUNK);
                }
                gathered.extend_from_slice(&chunk);
                if gathered.len() == WRITE_CHUNK {
                    break;
                }
            }
        }
        if !gathered.is_empty() {
            if write(&writer, &gathered).await.is_err() {
                return;
            }
            gathered.clear();
        }
        match end {
            None => {}
            Some(Ok(())) => {
                let _ = JsFuture::from(writer.close()).await;
                return;
            }
            Some(Err(e)) => {
                let _ = JsFuture::from(writer.abort_with_reason(&JsValue::from(e))).await;
                return;
            }
        }
    }
}

/// Writes `bytes` and waits for the write to finish; an error means the reader is gone.
async fn write(writer: &WritableStreamDefaultWriter, bytes: &[u8]) -> Result<()> {
    // SAFETY: the view is handed to `write()` before anything can allocate (and so grow
    // memory), and `bytes` is neither changed nor freed until the write has resolved. The
    // platform copies the bytes inside `write()` in any case.
    let view = unsafe { Uint8Array::view(bytes) };
    JsFuture::from(writer.write_with_chunk(JsValue::from(view))).await
}

impl Request {
    /// The body as a byte stream, if there is one.
    pub fn bytes_stream(&self) -> Option<ByteStream> {
        self.body().map(ByteStream::from)
    }
}

impl Response {
    /// The body as a byte stream, if there is one.
    pub fn bytes_stream(&self) -> Option<ByteStream> {
        self.body().map(ByteStream::from)
    }
}

impl ResponseInitBuilder {
    /// A response whose body is streamed from a Rust `Stream` of byte chunks.
    pub fn from_stream<S>(self, stream: S) -> Result<Response>
    where
        S: TryStream + 'static,
        S::Ok: Into<Vec<u8>>,
        S::Error: Into<Error>,
    {
        Ok(Response::new_with_readable_stream_and_init(
            Some(&readable_stream_from(stream)),
            &self.build(),
        )?)
    }
}

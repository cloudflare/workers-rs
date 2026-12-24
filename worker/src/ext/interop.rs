//! `http` crate interop. The generated `Request`/`Response` convert to and from
//! `http::Request`/`http::Response` with `ByteStream` as the body, so a `#[event(fetch)]`
//! handler can be written over the `http` types.
//!
//! What has no `http` equivalent rides in the extensions: `AbortSignal` and
//! `IncomingRequestCfProperties` on a request, `WebSocket` on a response.
//!
//! The conversions back to the platform types are generic over any `http_body::Body`,
//! which is what `#[event(fetch)]` relies on; a `ByteStream` body (the type the other
//! direction produces) is recognised by downcast and its original `ReadableStream` is
//! handed straight back, so a round trip never re-wraps a stream, and a body that is
//! already in memory is sent as a buffer rather than a stream.

use std::any::Any;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use futures_util::{stream, Stream, StreamExt};
use http::{HeaderMap, StatusCode, Version};
use http_body::Body;
use js_sys::Uint8Array;
use pin_project::pin_project;

use crate::{
    readable_stream_from, AbortSignal, ByteStream, Error, FromRequest, Headers,
    IncomingRequestCfProperties, IntoResponse, ReadableStream, Request, RequestInit, Response,
    Result, WebSocket,
};

pub type HttpRequest = http::Request<ByteStream>;
pub type HttpResponse = http::Response<ByteStream>;

type BoxError = Box<dyn std::error::Error>;

impl From<http::Error> for Error {
    fn from(error: http::Error) -> Self {
        Error::Rust(error.to_string())
    }
}

impl From<http::status::InvalidStatusCode> for Error {
    fn from(error: http::status::InvalidStatusCode) -> Self {
        Error::Rust(error.to_string())
    }
}

fn version(protocol: &str) -> Version {
    match protocol {
        "HTTP/0.9" => Version::HTTP_09,
        "HTTP/1.0" => Version::HTTP_10,
        "HTTP/2" => Version::HTTP_2,
        "HTTP/3" => Version::HTTP_3,
        _ => Version::HTTP_11,
    }
}

impl TryFrom<Request> for HttpRequest {
    type Error = Error;

    fn try_from(req: Request) -> Result<Self> {
        let mut builder = http::Request::builder()
            .uri(req.url())
            .method(req.method().as_str())
            .extension(req.signal());
        if let Some(headers) = builder.headers_mut() {
            *headers = HeaderMap::try_from(&req.headers())?;
        }
        if let Some(cf) = req.cf() {
            builder = builder.version(version(&cf.http_protocol())).extension(cf);
        }
        let body = req.body().map_or_else(ByteStream::empty, ByteStream::from);
        Ok(builder.body(body)?)
    }
}

impl<B> TryFrom<http::Request<B>> for Request
where
    B: Body<Data = Bytes> + 'static,
    B::Error: Into<BoxError>,
{
    type Error = Error;

    fn try_from(mut req: http::Request<B>) -> Result<Self> {
        let mut init = RequestInit::<IncomingRequestCfProperties>::builder_typed()
            .method(req.method().as_str())
            .headers_with_headers(&Headers::try_from(req.headers())?);
        if let Some(signal) = req.extensions_mut().remove::<AbortSignal>() {
            init = init.signal(&signal);
        }
        if let Some(cf) = req.extensions_mut().remove::<IncomingRequestCfProperties>() {
            init = init.cf(cf);
        }
        let uri = req.uri().to_string();
        init = match js_body(req.into_body()) {
            Some(JsBody::Buffered(data)) => init.body_with_buffer(&data[..]),
            Some(JsBody::Stream(stream)) => init.body_with_readable_stream(&stream),
            None => init,
        };
        Ok(Request::new_with_str_and_init(&uri, &init.build())?)
    }
}

impl TryFrom<Response> for HttpResponse {
    type Error = Error;

    fn try_from(res: Response) -> Result<Self> {
        let mut builder = http::Response::builder().status(StatusCode::from_u16(res.status())?);
        if let Some(headers) = builder.headers_mut() {
            *headers = HeaderMap::try_from(&res.headers())?;
        }
        if let Some(ws) = res.web_socket() {
            builder = builder.extension(ws);
        }
        let body = res.body().map_or_else(ByteStream::empty, ByteStream::from);
        Ok(builder.body(body)?)
    }
}

impl<B> TryFrom<http::Response<B>> for Response
where
    B: Body<Data = Bytes> + 'static,
    B::Error: Into<BoxError>,
{
    type Error = Error;

    fn try_from(mut res: http::Response<B>) -> Result<Self> {
        let mut init = Response::builder()
            .status(res.status().as_u16())
            .headers_with_headers(&Headers::try_from(res.headers())?);
        if let Some(ws) = res.extensions_mut().remove::<WebSocket>() {
            init = init.web_socket(&ws);
        }
        match js_body(res.into_body()) {
            Some(JsBody::Buffered(data)) => Ok(Response::new_with_buffer_and_init(
                &data[..],
                &init.build(),
            )?),
            Some(JsBody::Stream(stream)) => init.body(Some(stream)),
            None => init.empty(),
        }
    }
}

impl FromRequest for HttpRequest {
    fn from_request(req: Request) -> Result<Self> {
        req.try_into()
    }
}

impl<B> IntoResponse for http::Response<B>
where
    B: Body<Data = Bytes> + 'static,
    B::Error: Into<BoxError>,
{
    fn into_response(self) -> Result<Response> {
        self.try_into()
    }
}

/// How an `http` body crosses into JS.
enum JsBody {
    /// The whole body was already in memory, so it is sent as one buffer, which also
    /// gives it a `Content-Length`. It crosses as `&[u8]` to a `slice = "copy"`
    /// argument, which the binding copies out of wasm memory before the constructor
    /// runs, so JS never holds a view that a later allocation could invalidate.
    Buffered(Bytes),
    Stream(ReadableStream<Uint8Array>),
}

/// The JS body for an `http` body: a `ByteStream`'s own `ReadableStream`, otherwise
/// what [`probe`] finds; `None` when the body is empty.
fn js_body<B>(body: B) -> Option<JsBody>
where
    B: Body<Data = Bytes> + 'static,
    B::Error: Into<BoxError>,
{
    let mut slot = Some(body);
    if let Some(bytes) = (&mut slot as &mut dyn Any).downcast_mut::<Option<ByteStream>>() {
        return bytes.take()?.into_inner().map(JsBody::Stream);
    }
    match probe(slot?) {
        Probed::Empty => None,
        Probed::Buffered(data) => Some(JsBody::Buffered(data)),
        Probed::Stream(stream) => Some(JsBody::Stream(readable_stream_from(stream))),
    }
}

/// An `http` body as far as it can be read without waiting.
enum Probed<S> {
    Empty,
    /// A single data frame and then the end.
    Buffered(Bytes),
    /// Anything else, with the frames already read still at its front.
    Stream(S),
}

/// Polls `body` with a no-op waker, so that the common case of an in-memory body (a
/// `String`, `Vec<u8>` or `Json` response) needs no JS `ReadableStream`, with its pull
/// callback and a promise per chunk. A body that is not ready, has more than one data
/// frame or fails falls back to a stream that replays what was read here; it is then
/// polled again with a real waker, which replaces the no-op one.
fn probe<B>(body: B) -> Probed<impl Stream<Item = Result<Bytes>> + 'static>
where
    B: Body<Data = Bytes> + 'static,
    B::Error: Into<BoxError>,
{
    if body.is_end_stream() {
        return Probed::Empty;
    }
    let mut cx = Context::from_waker(Waker::noop());
    let mut rest = Box::pin(BodyStream { inner: body });
    let first = match rest.as_mut().poll_next(&mut cx) {
        Poll::Ready(Some(first)) => first,
        Poll::Ready(None) => return Probed::Empty,
        Poll::Pending => return Probed::Stream(replay([None, None], rest)),
    };
    let first = match first {
        Ok(data) if rest.inner.is_end_stream() => return Probed::buffered(data),
        Ok(data) => data,
        // The error ends the JS stream, so there is nothing to read after it.
        Err(e) => return Probed::Stream(replay([Some(Err(e)), None], rest)),
    };
    let second = match rest.as_mut().poll_next(&mut cx) {
        Poll::Ready(None) => return Probed::buffered(first),
        Poll::Ready(second) => second,
        Poll::Pending => None,
    };
    Probed::Stream(replay([Some(Ok(first)), second], rest))
}

/// `rest` with the items already polled from it in front.
fn replay<S: Stream>(read: [Option<S::Item>; 2], rest: S) -> impl Stream<Item = S::Item> {
    stream::iter(read.into_iter().flatten()).chain(rest)
}

impl<S> Probed<S> {
    fn buffered(data: Bytes) -> Self {
        if data.is_empty() {
            Self::Empty
        } else {
            Self::Buffered(data)
        }
    }
}

/// An `http_body::Body`'s data frames as a `Stream`; trailers end it.
#[pin_project]
struct BodyStream<B> {
    #[pin]
    inner: B,
}

impl<B> Stream for BodyStream<B>
where
    B: Body<Data = Bytes>,
    B::Error: Into<BoxError>,
{
    type Item = Result<Bytes>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let frame = match futures_util::ready!(self.project().inner.poll_frame(cx)) {
            Some(Ok(frame)) => frame,
            Some(Err(e)) => return Poll::Ready(Some(Err(Error::Rust(e.into().to_string())))),
            None => return Poll::Ready(None),
        };
        Poll::Ready(frame.into_data().ok().map(Ok))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use futures_util::FutureExt;
    use http_body::Frame;

    use super::*;

    enum Step {
        Data(&'static [u8]),
        Trailers,
        Err,
        Pending,
    }

    /// A body that plays back `steps`, one per poll, and only reports its end through
    /// `is_end_stream` when `eager` is set.
    struct Scripted {
        steps: VecDeque<Step>,
        eager: bool,
    }

    fn body(steps: impl IntoIterator<Item = Step>, eager: bool) -> Scripted {
        Scripted {
            steps: steps.into_iter().collect(),
            eager,
        }
    }

    impl Body for Scripted {
        type Data = Bytes;
        type Error = &'static str;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<std::result::Result<Frame<Bytes>, &'static str>>> {
            Poll::Ready(match self.steps.pop_front() {
                None => None,
                Some(Step::Data(data)) => Some(Ok(Frame::data(Bytes::from_static(data)))),
                Some(Step::Trailers) => Some(Ok(Frame::trailers(HeaderMap::new()))),
                Some(Step::Err) => Some(Err("boom")),
                Some(Step::Pending) => return Poll::Pending,
            })
        }

        fn is_end_stream(&self) -> bool {
            self.eager && self.steps.is_empty()
        }
    }

    type Polled = Option<Option<std::result::Result<Bytes, String>>>;

    /// The next item without waiting; `None` when the stream is pending.
    fn next(stream: &mut (impl Stream<Item = Result<Bytes>> + Unpin)) -> Polled {
        let item = stream.next().now_or_never()?;
        Some(item.map(|item| item.map_err(|e| e.to_string())))
    }

    fn data(data: &'static [u8]) -> Polled {
        Some(Some(Ok(Bytes::from_static(data))))
    }

    fn stream_of(scripted: Scripted) -> impl Stream<Item = Result<Bytes>> + Unpin {
        match probe(scripted) {
            Probed::Stream(stream) => stream,
            _ => panic!("expected a stream"),
        }
    }

    #[test]
    fn empty() {
        for scripted in [
            body([], true),
            body([], false),
            body([Step::Data(b"")], true),
            body([Step::Data(b"")], false),
            body([Step::Trailers], false),
        ] {
            assert!(matches!(probe(scripted), Probed::Empty));
        }
    }

    #[test]
    fn single_frame() {
        for scripted in [
            body([Step::Data(b"hello")], true),
            body([Step::Data(b"hello")], false),
            body([Step::Data(b"hello"), Step::Trailers], false),
        ] {
            match probe(scripted) {
                Probed::Buffered(data) => assert_eq!(data, "hello"),
                _ => panic!("expected a buffered body"),
            }
        }
    }

    #[test]
    fn frames_keep_their_order() {
        let mut stream = stream_of(body(
            [Step::Data(b"one"), Step::Data(b"two"), Step::Data(b"three")],
            true,
        ));
        assert_eq!(next(&mut stream), data(b"one"));
        assert_eq!(next(&mut stream), data(b"two"));
        assert_eq!(next(&mut stream), data(b"three"));
        assert_eq!(next(&mut stream), Some(None));
    }

    #[test]
    fn pending_falls_back_to_a_stream() {
        let mut stream = stream_of(body([Step::Pending, Step::Data(b"later")], true));
        assert_eq!(next(&mut stream), data(b"later"));
        assert_eq!(next(&mut stream), Some(None));

        let mut stream = stream_of(body(
            [
                Step::Data(b"first"),
                Step::Pending,
                Step::Pending,
                Step::Data(b"second"),
            ],
            true,
        ));
        assert_eq!(next(&mut stream), data(b"first"));
        assert_eq!(next(&mut stream), None);
        assert_eq!(next(&mut stream), data(b"second"));
        assert_eq!(next(&mut stream), Some(None));
    }

    #[test]
    fn errors_are_kept() {
        let mut stream = stream_of(body([Step::Err], false));
        assert_eq!(next(&mut stream), Some(Some(Err("boom".into()))));

        let mut stream = stream_of(body([Step::Data(b"first"), Step::Err], false));
        assert_eq!(next(&mut stream), data(b"first"));
        assert_eq!(next(&mut stream), Some(Some(Err("boom".into()))));
    }
}

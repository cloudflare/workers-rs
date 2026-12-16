use std::{
    pin::Pin,
    task::{Context, Poll, Waker},
};
use wasm_bindgen::JsCast;
use wasm_streams::readable::IntoStream;

use crate::Error;
use bytes::Bytes;
use futures_util::TryStream;
use futures_util::TryStreamExt;
use futures_util::{stream::FusedStream, Stream, StreamExt};
use http_body::{Body as HttpBody, Frame};
use js_sys::Uint8Array;
use wasm_bindgen::JsValue;

#[derive(Debug)]
pub struct Body(Option<IntoStream<'static>>);

unsafe impl Sync for Body {}
unsafe impl Send for Body {}

impl Body {
    pub fn new(stream: web_sys::ReadableStream) -> Self {
        Self(Some(
            wasm_streams::ReadableStream::from_raw(stream.unchecked_into()).into_stream(),
        ))
    }

    pub fn into_inner(self) -> Option<web_sys::ReadableStream> {
        self.0
            .map(|s| wasm_streams::ReadableStream::from_stream(s).into_raw())
    }

    pub fn empty() -> Self {
        Self(None)
    }

    /// Create a `Body` using a [`Stream`](futures_util::stream::Stream)
    pub fn from_stream<S>(stream: S) -> Result<Self, crate::Error>
    where
        S: TryStream + 'static,
        S::Ok: Into<Vec<u8>>,
        S::Error: std::fmt::Debug,
    {
        let js_stream = stream
            .map_ok(|item| -> Vec<u8> { item.into() })
            .map_ok(|chunk| Uint8Array::from(chunk.as_slice()).into())
            .map_err(|err| crate::Error::RustError(format!("{err:?}")))
            .map_err(|e| wasm_bindgen::JsValue::from(e.to_string()));

        let stream = wasm_streams::ReadableStream::from_stream(js_stream);
        let stream: web_sys::ReadableStream = stream.into_raw().dyn_into().unwrap();

        Ok(Self::new(stream))
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = Error;

    #[inline]
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        if let Some(ref mut stream) = &mut self.0 {
            stream
                .poll_next_unpin(cx)
                .map_ok(|buf| {
                    let bytes = Bytes::from(Uint8Array::from(buf).to_vec());
                    Frame::data(bytes)
                })
                .map_err(Error::Internal)
        } else {
            Poll::Ready(None)
        }
    }

    #[inline]
    fn size_hint(&self) -> http_body::SizeHint {
        // `Stream::size_hint` counts chunks rather than bytes, so the length of a
        // live stream is unknown.
        match self.0 {
            Some(_) => http_body::SizeHint::new(),
            None => http_body::SizeHint::with_exact(0),
        }
    }

    fn is_end_stream(&self) -> bool {
        if let Some(ref stream) = self.0 {
            stream.is_terminated()
        } else {
            true
        }
    }
}

impl Stream for Body {
    type Item = Result<Bytes, Error>;

    #[inline]
    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.poll_frame(cx).map(|o| {
            if let Some(r) = o {
                match r {
                    Ok(f) => {
                        if f.is_data() {
                            let b = f.into_data().unwrap();
                            Some(Ok(b))
                        } else {
                            // Not sure how to handle trailers in Stream
                            None
                        }
                    }
                    Err(_) => Some(Err(Error::RustError("Error polling body".to_owned()))),
                }
            } else {
                None
            }
        })
    }
}

enum BufferedItem {
    Data(Bytes),
    Error,
}

/// Result of synchronously probing an [`http_body::Body`] so empty and single-chunk bodies
/// bypass allocating a JS `ReadableStream`.
pub(crate) enum ImmediateBody<B> {
    Empty,
    Single(Bytes),
    Stream(BodyStream<B>),
}

impl<B: http_body::Body<Data = Bytes>> ImmediateBody<B> {
    pub(crate) fn from_body(body: B) -> Self {
        if body.is_end_stream() {
            return Self::Empty;
        }

        let mut body = Box::pin(body);
        let mut cx = Context::from_waker(Waker::noop());

        match body.as_mut().poll_frame(&mut cx) {
            Poll::Ready(None) => Self::Empty,
            Poll::Ready(Some(Ok(frame))) => {
                let Ok(first) = frame.into_data() else {
                    return Self::Empty;
                };

                if body.is_end_stream() {
                    return if first.is_empty() {
                        Self::Empty
                    } else {
                        Self::Single(first)
                    };
                }

                match body.as_mut().poll_frame(&mut cx) {
                    Poll::Ready(None) => {
                        if first.is_empty() {
                            Self::Empty
                        } else {
                            Self::Single(first)
                        }
                    }
                    Poll::Ready(Some(Ok(second_frame))) => match second_frame.into_data() {
                        Ok(second) => Self::Stream(BodyStream::with_buffered(
                            body,
                            BufferedItem::Data(first),
                            Some(BufferedItem::Data(second)),
                        )),
                        Err(_) => {
                            if first.is_empty() {
                                Self::Empty
                            } else {
                                Self::Single(first)
                            }
                        }
                    },
                    Poll::Ready(Some(Err(_))) => Self::Stream(BodyStream::with_buffered(
                        body,
                        BufferedItem::Data(first),
                        Some(BufferedItem::Error),
                    )),
                    Poll::Pending => Self::Stream(BodyStream::with_buffered(
                        body,
                        BufferedItem::Data(first),
                        None,
                    )),
                }
            }
            Poll::Ready(Some(Err(_))) => {
                Self::Stream(BodyStream::with_buffered(body, BufferedItem::Error, None))
            }
            Poll::Pending => Self::Stream(BodyStream::from_pinned(body)),
        }
    }
}

pub(crate) struct BodyStream<B> {
    inner: Pin<Box<B>>,
    buffered: [Option<BufferedItem>; 2],
    buffered_idx: usize,
}

impl<B> BodyStream<B> {
    fn from_pinned(inner: Pin<Box<B>>) -> Self {
        Self {
            inner,
            buffered: [None, None],
            buffered_idx: 2,
        }
    }

    fn with_buffered(
        inner: Pin<Box<B>>,
        first: BufferedItem,
        second: Option<BufferedItem>,
    ) -> Self {
        Self {
            inner,
            buffered: [Some(first), second],
            buffered_idx: 0,
        }
    }
}

impl<B: http_body::Body<Data = Bytes>> BodyStream<B> {
    fn poll_next_bytes(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Bytes, ()>>> {
        while self.buffered_idx < self.buffered.len() {
            let idx = self.buffered_idx;
            self.buffered_idx += 1;
            if let Some(item) = self.buffered[idx].take() {
                return Poll::Ready(Some(match item {
                    BufferedItem::Data(b) => Ok(b),
                    BufferedItem::Error => Err(()),
                }));
            }
        }

        if self.inner.is_end_stream() {
            return Poll::Ready(None);
        }

        self.inner.as_mut().poll_frame(cx).map(|o| {
            o.and_then(|r| match r {
                Ok(f) => f.into_data().ok().map(Ok),
                Err(_) => Some(Err(())),
            })
        })
    }
}

impl<B: http_body::Body<Data = Bytes>> Stream for BodyStream<B> {
    type Item = std::result::Result<JsValue, JsValue>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.poll_next_bytes(cx).map(|opt| {
            opt.map(|res| match res {
                Ok(b) => Ok(Uint8Array::from(b.as_ref()).into()),
                Err(()) => Err(JsValue::from_str("Error polling body")),
            })
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let hint = self.inner.size_hint();
        (hint.lower() as usize, hint.upper().map(|u| u as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::marker::PhantomPinned;
    use std::rc::Rc;

    enum Step {
        Data(&'static [u8]),
        Trailers,
        Err,
        Pending,
    }

    struct ScriptedBody {
        steps: VecDeque<Step>,
        report_end_stream: bool,
        polls: Rc<Cell<usize>>,
        _pinned: PhantomPinned,
    }

    impl ScriptedBody {
        fn new(
            steps: impl IntoIterator<Item = Step>,
            report_end_stream: bool,
        ) -> (Self, Rc<Cell<usize>>) {
            let polls = Rc::new(Cell::new(0));
            (
                Self {
                    steps: steps.into_iter().collect(),
                    report_end_stream,
                    polls: Rc::clone(&polls),
                    _pinned: PhantomPinned,
                },
                polls,
            )
        }
    }

    impl HttpBody for ScriptedBody {
        type Data = Bytes;
        type Error = &'static str;

        fn poll_frame(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
            // SAFETY: None of the fields are structurally pinned.
            let this = unsafe { self.get_unchecked_mut() };
            this.polls.set(this.polls.get() + 1);
            match this.steps.pop_front() {
                None => Poll::Ready(None),
                Some(Step::Data(b)) => Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b))))),
                Some(Step::Trailers) => {
                    Poll::Ready(Some(Ok(Frame::trailers(http::HeaderMap::new()))))
                }
                Some(Step::Err) => Poll::Ready(Some(Err("boom"))),
                Some(Step::Pending) => Poll::Pending,
            }
        }

        fn is_end_stream(&self) -> bool {
            self.report_end_stream && self.steps.is_empty()
        }
    }

    fn noop_cx() -> Context<'static> {
        Context::from_waker(Waker::noop())
    }

    #[test]
    fn immediate_body_empty_via_is_end_stream() {
        let (body, polls) = ScriptedBody::new([], true);
        assert!(matches!(
            ImmediateBody::from_body(body),
            ImmediateBody::Empty
        ));
        assert_eq!(polls.get(), 0);
    }

    #[test]
    fn immediate_body_empty_on_first_poll() {
        let (body, polls) = ScriptedBody::new([], false);
        assert!(matches!(
            ImmediateBody::from_body(body),
            ImmediateBody::Empty
        ));
        assert_eq!(polls.get(), 1);
    }

    #[test]
    fn immediate_body_empty_data_frame() {
        let (body, polls) = ScriptedBody::new([Step::Data(b"")], true);
        assert!(matches!(
            ImmediateBody::from_body(body),
            ImmediateBody::Empty
        ));
        assert_eq!(polls.get(), 1);

        let (body, polls) = ScriptedBody::new([Step::Data(b"")], false);
        assert!(matches!(
            ImmediateBody::from_body(body),
            ImmediateBody::Empty
        ));
        assert_eq!(polls.get(), 2);
    }

    #[test]
    fn immediate_body_trailers_only() {
        let (body, _) = ScriptedBody::new([Step::Trailers], false);
        assert!(matches!(
            ImmediateBody::from_body(body),
            ImmediateBody::Empty
        ));
    }

    #[test]
    fn immediate_body_single_frame_end_stream() {
        let (body, polls) = ScriptedBody::new([Step::Data(b"hello")], true);
        match ImmediateBody::from_body(body) {
            ImmediateBody::Single(bytes) => assert_eq!(bytes.as_ref(), b"hello"),
            _ => panic!("expected ImmediateBody::Single"),
        }
        assert_eq!(polls.get(), 1);
    }

    #[test]
    fn immediate_body_single_frame_then_none() {
        let (body, polls) = ScriptedBody::new([Step::Data(b"hello")], false);
        match ImmediateBody::from_body(body) {
            ImmediateBody::Single(bytes) => assert_eq!(bytes.as_ref(), b"hello"),
            _ => panic!("expected ImmediateBody::Single"),
        }
        assert_eq!(polls.get(), 2);
    }

    #[test]
    fn immediate_body_single_frame_then_trailers() {
        let (body, _) = ScriptedBody::new([Step::Data(b"hello"), Step::Trailers], false);
        match ImmediateBody::from_body(body) {
            ImmediateBody::Single(bytes) => assert_eq!(bytes.as_ref(), b"hello"),
            _ => panic!("expected ImmediateBody::Single"),
        }
    }

    #[test]
    fn immediate_body_multi_frame_preserves_order() {
        let (body, _) = ScriptedBody::new(
            [Step::Data(b"one"), Step::Data(b"two"), Step::Data(b"three")],
            true,
        );
        let ImmediateBody::Stream(mut stream) = ImmediateBody::from_body(body) else {
            panic!("expected ImmediateBody::Stream");
        };

        let mut cx = noop_cx();
        assert_eq!(
            stream.poll_next_bytes(&mut cx),
            Poll::Ready(Some(Ok(Bytes::from_static(b"one"))))
        );
        assert_eq!(
            stream.poll_next_bytes(&mut cx),
            Poll::Ready(Some(Ok(Bytes::from_static(b"two"))))
        );
        assert_eq!(
            stream.poll_next_bytes(&mut cx),
            Poll::Ready(Some(Ok(Bytes::from_static(b"three"))))
        );
        assert_eq!(stream.poll_next_bytes(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn immediate_body_pending_first() {
        let (body, _) = ScriptedBody::new([Step::Pending, Step::Data(b"later")], true);
        let ImmediateBody::Stream(mut stream) = ImmediateBody::from_body(body) else {
            panic!("expected ImmediateBody::Stream");
        };

        let mut cx = noop_cx();
        assert_eq!(
            stream.poll_next_bytes(&mut cx),
            Poll::Ready(Some(Ok(Bytes::from_static(b"later"))))
        );
        assert_eq!(stream.poll_next_bytes(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn immediate_body_ready_then_pending() {
        let (body, _) = ScriptedBody::new(
            [Step::Data(b"first"), Step::Pending, Step::Data(b"second")],
            true,
        );
        let ImmediateBody::Stream(mut stream) = ImmediateBody::from_body(body) else {
            panic!("expected ImmediateBody::Stream");
        };

        let mut cx = noop_cx();
        assert_eq!(
            stream.poll_next_bytes(&mut cx),
            Poll::Ready(Some(Ok(Bytes::from_static(b"first"))))
        );
        assert_eq!(
            stream.poll_next_bytes(&mut cx),
            Poll::Ready(Some(Ok(Bytes::from_static(b"second"))))
        );
        assert_eq!(stream.poll_next_bytes(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn immediate_body_pending_persists_until_ready() {
        let (body, _) =
            ScriptedBody::new([Step::Pending, Step::Pending, Step::Data(b"done")], true);
        let ImmediateBody::Stream(mut stream) = ImmediateBody::from_body(body) else {
            panic!("expected ImmediateBody::Stream");
        };

        let mut cx = noop_cx();
        assert_eq!(stream.poll_next_bytes(&mut cx), Poll::Pending);
        assert_eq!(
            stream.poll_next_bytes(&mut cx),
            Poll::Ready(Some(Ok(Bytes::from_static(b"done"))))
        );
        assert_eq!(stream.poll_next_bytes(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn immediate_body_error_preserved() {
        let (body, _) = ScriptedBody::new([Step::Err], false);
        let ImmediateBody::Stream(mut stream) = ImmediateBody::from_body(body) else {
            panic!("expected ImmediateBody::Stream");
        };

        let mut cx = noop_cx();
        assert_eq!(stream.poll_next_bytes(&mut cx), Poll::Ready(Some(Err(()))));
    }

    #[test]
    fn immediate_body_data_then_error_preserved() {
        let (body, _) = ScriptedBody::new([Step::Data(b"first"), Step::Err], false);
        let ImmediateBody::Stream(mut stream) = ImmediateBody::from_body(body) else {
            panic!("expected ImmediateBody::Stream");
        };

        let mut cx = noop_cx();
        assert_eq!(
            stream.poll_next_bytes(&mut cx),
            Poll::Ready(Some(Ok(Bytes::from_static(b"first"))))
        );
        assert_eq!(stream.poll_next_bytes(&mut cx), Poll::Ready(Some(Err(()))));
    }
}

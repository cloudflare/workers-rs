use std::{
    convert::TryFrom,
    pin::Pin,
    task::{Context, Poll},
};

use crate::Result;
use crate::{r2::js_object, Error};
use futures_util::FutureExt;
use js_sys::futures::JsFuture;
use js_sys::{
    Boolean as JsBoolean, Error as JsError, JsString, Number as JsNumber, Object as JsObject,
    Reflect, Uint8Array,
};
use std::convert::TryInto;
use std::io::Error as IoError;
use std::io::Result as IoResult;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    ReadableStream, ReadableStreamDefaultReader, WritableStream, WritableStreamDefaultWriter,
};

#[derive(Debug)]
pub struct SocketInfo {
    pub remote_address: Option<String>,
    pub local_address: Option<String>,
}

impl TryFrom<JsValue> for SocketInfo {
    type Error = Error;
    fn try_from(value: JsValue) -> Result<Self> {
        let remote_address_value =
            js_sys::Reflect::get(&value, &JsValue::from_str("remoteAddress"))?;
        let local_address_value = js_sys::Reflect::get(&value, &JsValue::from_str("localAddress"))?;
        Ok(Self {
            remote_address: remote_address_value.as_string(),
            local_address: local_address_value.as_string(),
        })
    }
}

#[derive(Debug, Default)]
enum Reading {
    #[default]
    None,
    Pending(JsFuture, ReadableStreamDefaultReader),
    Ready(Vec<u8>),
}

#[derive(Debug, Default)]
enum Writing {
    Pending(JsFuture, WritableStreamDefaultWriter, usize),
    #[default]
    None,
}

#[derive(Debug, Default)]
enum Closing {
    Pending(JsFuture),
    #[default]
    None,
}

/// A trait used to represent any viable Socket type that can be used in the Worker.
/// The only requirement is that it be convertible from a `worker_sys::Socket`.
pub trait FromSocket: std::marker::Sized {
    fn from_raw(
        socket: worker_sys::Socket,
    ) -> std::result::Result<Self, impl Into<Box<dyn std::error::Error>>>;
}

impl FromSocket for worker_sys::Socket {
    fn from_raw(
        socket: worker_sys::Socket,
    ) -> std::result::Result<Self, impl Into<Box<dyn std::error::Error>>> {
        Ok::<worker_sys::Socket, Error>(socket)
    }
}

impl From<worker_sys::Socket> for Socket {
    fn from(socket: worker_sys::Socket) -> Self {
        Socket::new(socket)
    }
}

impl FromSocket for Socket {
    fn from_raw(
        socket: worker_sys::Socket,
    ) -> std::result::Result<Self, impl Into<Box<dyn std::error::Error>>> {
        if socket.protocol().as_deref() == Some("udp") {
            return Err(Error::RustError(
                "received a UDP socket in a TCP connect handler".into(),
            ));
        }
        Ok::<Socket, Error>(Socket::new(socket))
    }
}

impl FromSocket for UdpSocket {
    fn from_raw(
        socket: worker_sys::Socket,
    ) -> std::result::Result<Self, impl Into<Box<dyn std::error::Error>>> {
        if socket.protocol().as_deref() != Some("udp") {
            return Err(Error::RustError(
                "received a non-UDP socket in a UDP connect handler".into(),
            ));
        }
        Ok(UdpSocket::new(socket))
    }
}

/// Represents a TCP socket connection.
///
/// Inbound sockets passed to an `#[event(connect)]` handler are closed by the runtime
/// when the handler returns. Any later reads or writes (e.g. from `wait_until`) will fail.
#[derive(Debug)]
pub struct Socket {
    inner: worker_sys::Socket,
    writable: WritableStream,
    readable: ReadableStream,
    write: Option<Writing>,
    read: Option<Reading>,
    close: Option<Closing>,
    close_on_drop: bool,
}

// This can only be done because workers are single threaded.
unsafe impl Send for Socket {}
unsafe impl Sync for Socket {}

impl Socket {
    pub(crate) fn new(inner: worker_sys::Socket) -> Self {
        let writable = inner.writable().unwrap();
        let readable = inner.readable().unwrap();
        Socket {
            inner,
            writable,
            readable,
            read: None,
            write: None,
            close: None,
            close_on_drop: true,
        }
    }

    /// Hands this inbound socket to the Node-style server listening on its
    /// local port, such as a Tokio `TcpListener` bound there, and resolves
    /// once the connection closes. Await it as the tail of the `connect`
    /// handler: the handler's completion closes the socket.
    pub async fn handle_as_node_connection(self) -> Result<()> {
        JsFuture::from(worker_sys::handle_as_node_connection(&self.inner)?).await?;
        Ok(())
    }

    /// Closes the TCP socket. Both the readable and writable streams are forcibly closed.
    /// Dropping the socket also closes it.
    pub async fn close(&mut self) -> Result<()> {
        JsFuture::from(self.inner.close()?).await?;
        Ok(())
    }

    /// This Future is resolved when the socket is closed
    /// and is rejected if the socket encounters an error.
    pub async fn closed(&self) -> Result<()> {
        JsFuture::from(self.inner.closed()?).await?;
        Ok(())
    }

    pub async fn opened(&self) -> Result<SocketInfo> {
        let value = JsFuture::from(self.inner.opened()?).await?;
        value.try_into()
    }

    /// Upgrades an insecure socket to a secure one that uses TLS,
    /// returning a new Socket. Note that in order to call this method,
    /// you must set [`secure_transport`](SocketOptions::secure_transport)
    /// to [`StartTls`](SecureTransport::StartTls) when initially
    /// calling [`connect`](connect) to create the socket.
    pub fn start_tls(mut self) -> Socket {
        self.close_on_drop = false;
        let inner = self.inner.start_tls().unwrap();
        Socket::new(inner)
    }

    pub fn builder() -> ConnectionBuilder {
        ConnectionBuilder::default()
    }

    fn handle_write_future(
        cx: &mut Context<'_>,
        mut fut: JsFuture,
        writer: WritableStreamDefaultWriter,
        len: usize,
    ) -> (Writing, Poll<IoResult<usize>>) {
        match fut.poll_unpin(cx) {
            Poll::Pending => (Writing::Pending(fut, writer, len), Poll::Pending),
            Poll::Ready(res) => {
                writer.release_lock();
                match res {
                    Ok(_) => (Writing::None, Poll::Ready(Ok(len))),
                    Err(e) => (Writing::None, Poll::Ready(Err(js_value_to_std_io_error(e)))),
                }
            }
        }
    }
}

fn js_value_to_std_io_error(value: JsValue) -> IoError {
    let s = if value.is_string() {
        value.as_string().unwrap()
    } else if let Some(value) = value.dyn_ref::<JsError>() {
        value.to_string().into()
    } else {
        format!("Error interpreting JsError: {value:?}")
    };
    IoError::other(s)
}
impl AsyncRead for Socket {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<IoResult<()>> {
        fn handle_future(
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
            mut fut: JsFuture,
            reader: ReadableStreamDefaultReader,
        ) -> (Reading, Poll<IoResult<()>>) {
            match fut.poll_unpin(cx) {
                Poll::Pending => (Reading::Pending(fut, reader), Poll::Pending),
                Poll::Ready(res) => match res {
                    Ok(value) => {
                        reader.release_lock();
                        let done: JsBoolean = match Reflect::get(&value, &JsValue::from("done")) {
                            Ok(value) => value.into(),
                            Err(error) => {
                                let msg = format!("Unable to interpret field 'done' in ReadableStreamDefaultReader.read(): {error:?}");
                                return (Reading::None, Poll::Ready(Err(IoError::other(msg))));
                            }
                        };
                        if done.is_truthy() {
                            (Reading::None, Poll::Ready(Ok(())))
                        } else {
                            let arr: Uint8Array = match Reflect::get(
                                &value,
                                &JsValue::from("value"),
                            ) {
                                Ok(value) => value.into(),
                                Err(error) => {
                                    let msg = format!("Unable to interpret field 'value' in ReadableStreamDefaultReader.read(): {error:?}");
                                    return (Reading::None, Poll::Ready(Err(IoError::other(msg))));
                                }
                            };
                            let data = arr.to_vec();
                            handle_data(buf, data)
                        }
                    }
                    Err(e) => {
                        reader.release_lock();
                        (Reading::None, Poll::Ready(Err(js_value_to_std_io_error(e))))
                    }
                },
            }
        }

        let (new_reading, poll) = match self.read.take().unwrap_or_default() {
            Reading::None => {
                let reader: ReadableStreamDefaultReader =
                    match self.readable.get_reader().dyn_into() {
                        Ok(reader) => reader,
                        Err(error) => {
                            let msg = format!(
                                "Unable to cast JsObject to ReadableStreamDefaultReader: {error:?}"
                            );
                            return Poll::Ready(Err(IoError::other(msg)));
                        }
                    };

                handle_future(cx, buf, JsFuture::from(reader.read()), reader)
            }
            Reading::Pending(fut, reader) => handle_future(cx, buf, fut, reader),
            Reading::Ready(data) => handle_data(buf, data),
        };
        self.read = Some(new_reading);
        poll
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<IoResult<usize>> {
        let (new_writing, poll) = match self.write.take().unwrap_or_default() {
            Writing::None => {
                let obj = JsValue::from(Uint8Array::from(buf));
                let writer: WritableStreamDefaultWriter = match self.writable.get_writer() {
                    Ok(writer) => writer,
                    Err(error) => {
                        let msg = format!("Could not retrieve Writer: {error:?}");
                        return Poll::Ready(Err(IoError::other(msg)));
                    }
                };
                Self::handle_write_future(
                    cx,
                    JsFuture::from(writer.write_with_chunk(&obj)),
                    writer,
                    buf.len(),
                )
            }
            Writing::Pending(fut, writer, len) => Self::handle_write_future(cx, fut, writer, len),
        };
        self.write = Some(new_writing);
        poll
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<IoResult<()>> {
        // Poll existing write future if it exists.
        let (new_writing, poll) = match self.write.take().unwrap_or_default() {
            Writing::Pending(fut, writer, len) => {
                let (writing, poll) = Self::handle_write_future(cx, fut, writer, len);
                // Map poll output to ()
                (writing, poll.map(|res| res.map(|_| ())))
            }
            writing => (writing, Poll::Ready(Ok(()))),
        };
        self.write = Some(new_writing);
        poll
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<IoResult<()>> {
        // An outstanding write owns the stream's writer lock. Finish it before
        // closing the WritableStream, as required by AsyncWrite::poll_shutdown.
        match self.as_mut().poll_flush(cx) {
            Poll::Ready(Ok(())) => {}
            pending_or_error => return pending_or_error,
        }
        fn handle_future(cx: &mut Context<'_>, mut fut: JsFuture) -> (Closing, Poll<IoResult<()>>) {
            match fut.poll_unpin(cx) {
                Poll::Pending => (Closing::Pending(fut), Poll::Pending),
                Poll::Ready(res) => match res {
                    Ok(_) => (Closing::None, Poll::Ready(Ok(()))),
                    Err(e) => (Closing::None, Poll::Ready(Err(js_value_to_std_io_error(e)))),
                },
            }
        }
        let (new_closing, poll) = match self.close.take().unwrap_or_default() {
            Closing::None => handle_future(cx, JsFuture::from(self.writable.close())),
            Closing::Pending(fut) => handle_future(cx, fut),
        };
        self.close = Some(new_closing);
        poll
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if self.close_on_drop {
            let _ = self.inner.close();
        }
    }
}

/// Represents an inbound UDP socket connection.
#[derive(Debug)]
pub struct UdpSocket {
    inner: worker_sys::Socket,
    receiver: UdpSocketReceiver,
    sender: UdpSocketSender,
}

/// The receiving half of an inbound UDP socket.
#[derive(Debug)]
pub struct UdpSocketReceiver {
    pending: Option<JsFuture>,
    reader: ReadableStreamDefaultReader,
}

/// The sending half of an inbound UDP socket.
#[derive(Debug)]
pub struct UdpSocketSender {
    writer: WritableStreamDefaultWriter,
}

unsafe impl Send for UdpSocket {}
unsafe impl Sync for UdpSocket {}

impl UdpSocket {
    fn new(inner: worker_sys::Socket) -> Self {
        let writer = inner.writable().unwrap().get_writer().unwrap();
        let reader = inner.readable().unwrap().get_reader().dyn_into().unwrap();
        Self {
            inner,
            receiver: UdpSocketReceiver {
                pending: None,
                reader,
            },
            sender: UdpSocketSender { writer },
        }
    }

    /// Receives one datagram, or `None` when the UDP flow has ended.
    pub async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
        self.receiver.recv().await
    }

    /// Sends one datagram.
    pub async fn send(&mut self, data: impl AsRef<[u8]>) -> Result<()> {
        self.sender.send(data).await
    }

    /// Returns independently borrowable receiving and sending halves.
    ///
    /// [`recv`](Self::recv) and [`send`](Self::send) both take `&mut self`, so they
    /// cannot run concurrently on a `UdpSocket`. The halves can be borrowed at the
    /// same time, allowing a datagram to be sent while a receive is pending.
    pub fn split(&mut self) -> (&mut UdpSocketReceiver, &mut UdpSocketSender) {
        (&mut self.receiver, &mut self.sender)
    }

    /// Closes the UDP socket. Dropping the socket also closes it.
    pub async fn close(&mut self) -> Result<()> {
        JsFuture::from(self.inner.close()?).await?;
        Ok(())
    }

    /// Resolves when the UDP socket is closed.
    pub async fn closed(&self) -> Result<()> {
        JsFuture::from(self.inner.closed()?).await?;
        Ok(())
    }

    /// Resolves when the UDP socket is opened.
    pub async fn opened(&self) -> Result<SocketInfo> {
        let value = JsFuture::from(self.inner.opened()?).await?;
        value.try_into()
    }
}

impl Drop for UdpSocket {
    fn drop(&mut self) {
        let _ = self.inner.close();
    }
}

impl UdpSocketReceiver {
    /// Receives one datagram, or `None` when the UDP flow has ended.
    pub async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
        if self.pending.is_none() {
            self.pending = Some(JsFuture::from(self.reader.read()));
        }
        let result = self.pending.as_mut().unwrap().await;
        self.pending = None;
        let value = result?;

        let done = Reflect::get(&value, &JsValue::from_str("done"))?
            .as_bool()
            .unwrap_or(false);
        if done {
            return Ok(None);
        }

        let value = Reflect::get(&value, &JsValue::from_str("value"))?;
        let datagram: Uint8Array = value.dyn_into().map_err(|value| {
            Error::RustError(format!(
                "UDP stream returned a non-Uint8Array value: {value:?}"
            ))
        })?;
        Ok(Some(datagram.to_vec()))
    }
}

impl UdpSocketSender {
    /// Sends one datagram.
    pub async fn send(&mut self, data: impl AsRef<[u8]>) -> Result<()> {
        let data = Uint8Array::from(data.as_ref());
        JsFuture::from(self.writer.write_with_chunk(&data)).await?;
        Ok(())
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod shutdown_tests {
    use super::*;
    use futures_util::{future::poll_fn, task::noop_waker_ref};
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen(inline_js = "
        export function pendingWriteSocket() {
            const fixture = { closed: false, bytes: [] };
            let started;
            fixture.started = new Promise(resolve => { started = resolve; });
            fixture.readable = new ReadableStream();
            fixture.writable = new WritableStream({
                write(chunk) {
                    fixture.bytes.push(...chunk);
                    return new Promise((resolve, reject) => {
                        fixture.resolve = resolve;
                        fixture.reject = reject;
                        started();
                    });
                },
                close() { fixture.closed = true; }
            });
            return fixture;
        }
        export async function waitForWrite(fixture) { await fixture.started; }
        export function finishWrite(fixture, fail) {
            if (fail) fixture.reject(new Error('write failed'));
            else fixture.resolve();
        }
        export function wasClosed(fixture) { return fixture.closed; }
        export function writtenBytes(fixture) { return new Uint8Array(fixture.bytes); }
    ")]
    extern "C" {
        #[wasm_bindgen(js_name = pendingWriteSocket)]
        fn pending_write_socket() -> JsValue;
        #[wasm_bindgen(js_name = waitForWrite)]
        async fn wait_for_write(fixture: &JsValue);
        #[wasm_bindgen(js_name = finishWrite)]
        fn finish_write(fixture: &JsValue, fail: bool);
        #[wasm_bindgen(js_name = wasClosed)]
        fn was_closed(fixture: &JsValue) -> bool;
        #[wasm_bindgen(js_name = writtenBytes)]
        fn written_bytes(fixture: &JsValue) -> Vec<u8>;
    }

    async fn start_write() -> (Socket, JsValue) {
        let fixture = pending_write_socket();
        let mut socket = Socket::new(fixture.clone().unchecked_into());
        let mut cx = Context::from_waker(noop_waker_ref());
        assert!(Pin::new(&mut socket)
            .poll_write(&mut cx, b"hello")
            .is_pending());
        wait_for_write(&fixture).await;
        assert!(socket.writable.locked());
        assert!(Pin::new(&mut socket).poll_shutdown(&mut cx).is_pending());
        assert!(!was_closed(&fixture));
        (socket, fixture)
    }

    #[wasm_bindgen_test]
    async fn shutdown_waits_for_pending_write() {
        let (mut socket, fixture) = start_write().await;
        finish_write(&fixture, false);
        poll_fn(|cx| Pin::new(&mut socket).poll_shutdown(cx))
            .await
            .unwrap();
        assert!(!socket.writable.locked());
        assert!(was_closed(&fixture));
        assert_eq!(written_bytes(&fixture), b"hello");
    }

    #[wasm_bindgen_test]
    async fn shutdown_propagates_pending_write_error() {
        let (mut socket, fixture) = start_write().await;
        finish_write(&fixture, true);
        let error = poll_fn(|cx| Pin::new(&mut socket).poll_shutdown(cx))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("write failed"));
        assert!(!was_closed(&fixture));
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod drop_tests {
    use super::*;
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen(inline_js = "
        export function udpLoopback() {
            let controller;
            return {
                readable: new ReadableStream({ start(c) { controller = c; } }),
                writable: new WritableStream({ write(bytes) {
                    if (!(bytes instanceof Uint8Array)) throw new TypeError();
                    if (bytes[0] === 42) throw new Error('write failed');
                    controller.enqueue(bytes);
                    if (!bytes.length) controller.close();
                }}),
                close() { return Promise.resolve(); }
            };
        }
        export function closeCountingSocket() {
            const fixture = { closes: 0 };
            fixture.readable = new ReadableStream();
            fixture.writable = new WritableStream();
            fixture.close = () => { fixture.closes++; return Promise.resolve(); };
            fixture.startTls = () => fixture.upgraded = closeCountingSocket();
            return fixture;
        }
        export function closeCount(fixture) { return fixture.closes; }
        export function upgradedSocket(fixture) { return fixture.upgraded; }
    ")]
    extern "C" {
        #[wasm_bindgen(js_name = udpLoopback)]
        fn udp_loopback() -> JsValue;
        #[wasm_bindgen(js_name = closeCountingSocket)]
        fn close_counting_socket() -> JsValue;
        #[wasm_bindgen(js_name = closeCount)]
        fn close_count(fixture: &JsValue) -> u32;
        #[wasm_bindgen(js_name = upgradedSocket)]
        fn upgraded_socket(fixture: &JsValue) -> JsValue;
    }

    #[wasm_bindgen_test]
    fn drop_closes_socket() {
        let fixture = close_counting_socket();
        let socket = Socket::new(fixture.clone().unchecked_into());
        assert_eq!(close_count(&fixture), 0);
        drop(socket);
        assert_eq!(close_count(&fixture), 1);
    }

    #[wasm_bindgen_test]
    fn start_tls_leaves_original_open() {
        let fixture = close_counting_socket();
        let tls = Socket::new(fixture.clone().unchecked_into()).start_tls();
        let upgraded = upgraded_socket(&fixture);
        assert_eq!(close_count(&fixture), 0);
        assert_eq!(close_count(&upgraded), 0);
        drop(tls);
        assert_eq!(close_count(&fixture), 0);
        assert_eq!(close_count(&upgraded), 1);
    }

    #[wasm_bindgen_test]
    async fn udp_preserves_cancelled_reads_and_empty_packets() {
        let mut socket = UdpSocket::new(udp_loopback().unchecked_into());
        let (rx, tx) = socket.split();
        {
            let mut read = Box::pin(rx.recv());
            assert!(futures_util::poll!(read.as_mut()).is_pending());
        }
        tx.send([0, 255]).await.unwrap();
        tx.send([]).await.unwrap();
        assert_eq!(rx.recv().await.unwrap(), Some(vec![0, 255]));
        assert_eq!(rx.recv().await.unwrap(), Some(vec![]));
        assert_eq!(rx.recv().await.unwrap(), None);
        assert!(tx.send([42]).await.is_err());
    }

    #[wasm_bindgen_test]
    fn drop_closes_udp_socket() {
        let fixture = close_counting_socket();
        let socket = UdpSocket::new(fixture.clone().unchecked_into());
        assert_eq!(close_count(&fixture), 0);
        drop(socket);
        assert_eq!(close_count(&fixture), 1);
    }
}

/// Secure transport options for outbound TCP connections.
#[derive(Debug, Clone)]
pub enum SecureTransport {
    /// Do not use TLS.
    Off,
    /// Use TLS.
    On,
    /// Do not use TLS initially, but allow the socket to be upgraded to
    /// use TLS by calling [`Socket.start_tls`](Socket::start_tls).
    StartTls,
}

/// Used to configure outbound TCP connections.
#[derive(Debug, Clone)]
pub struct SocketOptions {
    /// Specifies whether or not to use TLS when creating the TCP socket.
    pub secure_transport: SecureTransport,
    /// Defines whether the writable side of the TCP socket will automatically
    /// close on end-of-file (EOF). When set to false, the writable side of the
    /// TCP socket will automatically close on EOF. When set to true, the
    /// writable side of the TCP socket will remain open on EOF.
    pub allow_half_open: bool,
}

impl Default for SocketOptions {
    fn default() -> Self {
        SocketOptions {
            secure_transport: SecureTransport::Off,
            allow_half_open: false,
        }
    }
}

/// The host and port that you wish to connect to.
#[derive(Debug, Clone)]
pub struct SocketAddress {
    /// The hostname to connect to. Example: `cloudflare.com`.
    pub hostname: String,
    /// The port number to connect to. Example: `5432`.
    pub port: u16,
}

#[derive(Default, Debug, Clone)]
pub struct ConnectionBuilder {
    options: SocketOptions,
}

impl ConnectionBuilder {
    /// Create a new `ConnectionBuilder` with default settings.
    pub fn new() -> Self {
        ConnectionBuilder {
            options: SocketOptions::default(),
        }
    }

    /// Set whether the writable side of the TCP socket will automatically
    /// close on end-of-file (EOF).
    pub fn allow_half_open(mut self, allow_half_open: bool) -> Self {
        self.options.allow_half_open = allow_half_open;
        self
    }

    // Specify whether or not to use TLS when creating the TCP socket.
    pub fn secure_transport(mut self, secure_transport: SecureTransport) -> Self {
        self.options.secure_transport = secure_transport;
        self
    }

    /// Open the connection to `hostname` on port `port`, returning a [`Socket`](Socket).
    pub fn connect(self, hostname: impl Into<String>, port: u16) -> Result<Socket> {
        let address: JsValue = js_object!(
            "hostname" => JsObject::from(JsString::from(hostname.into())),
            "port" => JsNumber::from(port)
        )
        .into();

        let options: JsValue = js_object!(
            "allowHalfOpen" => JsBoolean::from(self.options.allow_half_open),
            "secureTransport" => JsString::from(match self.options.secure_transport {
                SecureTransport::On => "on",
                SecureTransport::Off => "off",
                SecureTransport::StartTls => "starttls",
            })
        )
        .into();

        let inner = worker_sys::connect(address, options)?;
        Ok(Socket::new(inner))
    }
}

// Writes as much as possible to buf, and stores the rest in internal buffer
fn handle_data(buf: &mut ReadBuf<'_>, mut data: Vec<u8>) -> (Reading, Poll<IoResult<()>>) {
    let idx = buf.remaining().min(data.len());
    let store = data.split_off(idx);
    buf.put_slice(&data);
    if store.is_empty() {
        (Reading::None, Poll::Ready(Ok(())))
    } else {
        (Reading::Ready(store), Poll::Ready(Ok(())))
    }
}

#[cfg(feature = "tokio-postgres")]
/// Implements [`TlsConnect`](tokio_postgres::TlsConnect) for
/// [`Socket`](crate::Socket) to enable `tokio_postgres` connections
/// to databases using TLS.
pub mod postgres_tls {
    use super::Socket;
    use futures_util::future::{ready, Ready};
    use std::error::Error;
    use std::fmt::{self, Display, Formatter};
    use tokio_postgres::tls::{ChannelBinding, TlsConnect, TlsStream};

    /// Supply this to `connect_raw` in place of `NoTls` to specify TLS
    /// when using Workers.
    ///
    /// ```rust
    /// let config = tokio_postgres::config::Config::new();
    /// let socket = Socket::builder()
    ///     .secure_transport(SecureTransport::StartTls)
    ///     .connect("database_url", 5432)?;
    /// let _ = config.connect_raw(socket, PassthroughTls).await?;
    /// ```
    #[derive(Debug, Clone, Default)]
    pub struct PassthroughTls;

    #[derive(Debug)]
    /// Error type for PassthroughTls.
    /// Should never be returned.
    pub struct PassthroughTlsError;

    impl Error for PassthroughTlsError {}

    impl Display for PassthroughTlsError {
        fn fmt(&self, fmt: &mut Formatter<'_>) -> fmt::Result {
            fmt.write_str("PassthroughTlsError")
        }
    }

    impl TlsConnect<Socket> for PassthroughTls {
        type Stream = Socket;
        type Error = PassthroughTlsError;
        type Future = Ready<Result<Socket, PassthroughTlsError>>;

        fn connect(self, s: Self::Stream) -> Self::Future {
            let tls = s.start_tls();
            ready(Ok(tls))
        }
    }

    impl TlsStream for Socket {
        fn channel_binding(&self) -> ChannelBinding {
            ChannelBinding::none()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_handle_data() {
        let mut arr = vec![0u8; 32];
        let mut buf = ReadBuf::new(&mut arr);
        let data = vec![1u8; 32];
        let (reading, _) = handle_data(&mut buf, data);

        assert!(matches!(reading, Reading::None));
        assert_eq!(buf.remaining(), 0);
        assert_eq!(buf.filled().len(), 32);
    }

    #[test]
    fn test_handle_large_data() {
        let mut arr = vec![0u8; 32];
        let mut buf = ReadBuf::new(&mut arr);
        let data = vec![1u8; 64];
        let (reading, _) = handle_data(&mut buf, data);

        assert!(matches!(reading, Reading::Ready(store) if store.len() == 32));
        assert_eq!(buf.remaining(), 0);
        assert_eq!(buf.filled().len(), 32);
    }

    #[test]
    fn test_handle_small_data() {
        let mut arr = vec![0u8; 32];
        let mut buf = ReadBuf::new(&mut arr);
        let data = vec![1u8; 16];
        let (reading, _) = handle_data(&mut buf, data);

        assert!(matches!(reading, Reading::None));
        assert_eq!(buf.remaining(), 16);
        assert_eq!(buf.filled().len(), 16);
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod read_tests {
    use super::*;
    use futures_util::future::poll_fn;
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen(inline_js = "
        export function erroredSocket() {
            return {
                readable: new ReadableStream({
                    start(c) { c.error(new Error('connection reset')); }
                }),
                writable: new WritableStream(),
                close() { return Promise.resolve(); }
            };
        }
    ")]
    extern "C" {
        #[wasm_bindgen(js_name = erroredSocket)]
        fn errored_socket() -> JsValue;
    }

    #[wasm_bindgen_test]
    async fn read_after_an_error_returns_the_error_again() {
        let mut socket = Socket::new(errored_socket().unchecked_into());

        for _ in 0..2 {
            let mut bytes = [0; 8];
            let mut buf = ReadBuf::new(&mut bytes);
            let error = poll_fn(|cx| Pin::new(&mut socket).poll_read(cx, &mut buf))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("connection reset"), "{error}");
        }
    }
}

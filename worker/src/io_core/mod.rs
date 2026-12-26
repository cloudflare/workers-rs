//! The `io-core` feature: `Request`, `Response`, `Headers` and their bodies over workerd's
//! native Wasm I/O core (`wasmIo` in `cloudflare:workers`).
//!
//! On a workerd that serves the core, a fetch event reaches this module's
//! `wasm_io_fetch` export with a request handle and no JS objects. The request line and
//! headers are copied into Wasm memory when first read, the response goes back in one
//! `respond` call (or `respond_stream` plus writes for a streamed body), and bodies are
//! descriptors read and written through the core. A value becomes a real JS object only
//! when code reaches the generated bindings through `Deref` (or passes it to a JS API),
//! and from then on the JS object is the source of truth.
//!
//! Without the core (an older workerd, or the gate off), the `#[event(fetch)]` export
//! receives the JS `Request` as before and the same types run in JS mode.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsValue;

use crate::{Error, Result};

mod headers;
mod request;
mod response;

pub use headers::{HeaderEntry, HeaderStr, Headers};
pub use request::Request;
pub use response::{Response, ResponseInit, ResponseInitBuilder};

pub(crate) use response::{BodyStream, NativeBody};

// The core's imports. The numeric ones are the host's own functions, bound to one `WasmIo`
// (`imports()`), which wasm-bindgen links into the module directly since their i32 arguments
// need no conversion; addresses and lengths stay below 2 GiB. `io` is undefined when the
// runtime does not offer the core, and nothing below is called then.
#[wasm_bindgen(inline_js = "
import * as cfw from 'cloudflare:workers';
const io = cfw.wasmIo ? cfw.wasmIo.create() : undefined;
const f = io ? io.imports() : {};
const missing = () => -22;
export function io_available() { return io !== undefined; }
export function io_serve(exports) { io.bind(exports); io.serve(); }
export const io_request_method = f.request_method ?? missing;
export const io_request_url = f.request_url ?? missing;
export const io_request_headers = f.request_headers ?? missing;
export const io_request_body = f.request_body ?? missing;
export const io_respond = f.respond ?? missing;
export const io_respond_stream = f.respond_stream ?? missing;
export const io_respond_fd = f.respond_fd ?? missing;
export const io_read = f.read ?? missing;
export const io_write = f.write ?? missing;
export const io_close = f.close ?? missing;
export function io_request(r) { return io.request(r); }
export function io_respond_with(r, response) { io.respondWith(r, Promise.resolve(response)); }
export function io_env(r) { return io.env(r); }
export function io_ctx(r) { return io.ctx(r); }
export function io_readable(fd) { return io.readable(fd); }
")]
extern "C" {
    fn io_available() -> bool;
    fn io_serve(exports: &JsValue);
    #[wasm_bindgen(js_name = io_request_method)]
    fn raw_request_method(req: i32, dst: i32, cap: i32) -> i32;
    #[wasm_bindgen(js_name = io_request_url)]
    fn raw_request_url(req: i32, dst: i32, cap: i32) -> i32;
    #[wasm_bindgen(js_name = io_request_headers)]
    fn raw_request_headers(req: i32, dst: i32, cap: i32) -> i32;
    #[wasm_bindgen(js_name = io_request_body)]
    fn raw_request_body(req: i32) -> i32;
    #[wasm_bindgen(js_name = io_respond)]
    fn raw_respond(req: i32, status: i32, hdrs: i32, hdrs_len: i32, body: i32, len: i32) -> i32;
    #[wasm_bindgen(js_name = io_respond_stream)]
    fn raw_respond_stream(req: i32, status: i32, hdrs: i32, hdrs_len: i32, len: f64) -> i32;
    #[wasm_bindgen(js_name = io_respond_fd)]
    fn raw_respond_fd(req: i32, status: i32, hdrs: i32, hdrs_len: i32, fd: i32) -> i32;
    #[wasm_bindgen(js_name = io_read)]
    fn raw_read(fd: i32, dst: i32, cap: i32, token: i32) -> i32;
    #[wasm_bindgen(js_name = io_write)]
    fn raw_write(fd: i32, src: i32, len: i32, token: i32) -> i32;
    #[wasm_bindgen(js_name = io_close)]
    fn raw_close(handle: i32) -> i32;
    fn io_request(req: u32) -> crate::bindings::Request;
    fn io_respond_with(req: u32, response: &crate::bindings::Response);
    fn io_env(req: u32) -> JsValue;
    fn io_ctx(req: u32) -> JsValue;
    fn io_readable(fd: u32) -> crate::bindings::ReadableStream<js_sys::Uint8Array>;
}

// Typed wrappers over the raw imports: handles, addresses and lengths are u32 in Rust.
fn io_request_method(req: u32, dst: u32, cap: u32) -> i32 {
    raw_request_method(req as i32, dst as i32, cap as i32)
}
fn io_request_url(req: u32, dst: u32, cap: u32) -> i32 {
    raw_request_url(req as i32, dst as i32, cap as i32)
}
fn io_request_headers(req: u32, dst: u32, cap: u32) -> i32 {
    raw_request_headers(req as i32, dst as i32, cap as i32)
}
fn io_request_body(req: u32) -> i32 {
    raw_request_body(req as i32)
}
fn io_respond(req: u32, status: u32, hdrs: u32, hdrs_len: u32, body: u32, len: u32) -> i32 {
    raw_respond(req as i32, status as i32, hdrs as i32, hdrs_len as i32, body as i32, len as i32)
}
fn io_respond_stream(req: u32, status: u32, hdrs: u32, hdrs_len: u32, len: f64) -> i32 {
    raw_respond_stream(req as i32, status as i32, hdrs as i32, hdrs_len as i32, len)
}
fn io_respond_fd(req: u32, status: u32, hdrs: u32, hdrs_len: u32, fd: u32) -> i32 {
    raw_respond_fd(req as i32, status as i32, hdrs as i32, hdrs_len as i32, fd as i32)
}
fn io_read(fd: u32, dst: u32, cap: u32, token: u32) -> i32 {
    raw_read(fd as i32, dst as i32, cap as i32, token as i32)
}
fn io_write(fd: u32, src: u32, len: u32, token: u32) -> i32 {
    raw_write(fd as i32, src as i32, len as i32, token as i32)
}
fn io_close(handle: u32) -> i32 {
    raw_close(handle as i32)
}

const AGAIN: i32 = -11;
const CHUNK: usize = 64 * 1024;

fn code_error(op: &str, code: i32) -> Error {
    let what = match code {
        -1 => "absent",
        -5 => "I/O error",
        -9 => "bad handle",
        -14 => "out-of-bounds memory",
        -16 => "busy",
        -22 => "invalid argument",
        _ => "error",
    };
    Error::Rust(format!("wasm-io {op} failed: {what} ({code})"))
}

/// The request line or headers, copied into a buffer that grows to the length the host
/// reports.
fn read_text(req: u32, start: usize, f: fn(u32, u32, u32) -> i32) -> Vec<u8> {
    read_text_with(start, |ptr, cap| f(req, ptr, cap))
}

fn read_text_with(start: usize, mut f: impl FnMut(u32, u32) -> i32) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::with_capacity(start);
    loop {
        let cap = buf.capacity();
        let n = f(buf.as_mut_ptr() as u32, cap as u32);
        if n < 0 {
            return Vec::new();
        }
        let n = n as usize;
        if n <= cap {
            // SAFETY: the host wrote `n` bytes into the buffer's capacity.
            unsafe { buf.set_len(n) };
            return buf;
        }
        buf.reserve_exact(n);
    }
}

// ---------------------------------------------------------------------------------------------
// Completions

#[derive(Default)]
struct Slot {
    result: Option<i32>,
    waker: Option<Waker>,
}

thread_local! {
    static SLOTS: RefCell<HashMap<u32, Slot>> = RefCell::new(HashMap::new());
    static NEXT_TOKEN: Cell<u32> = const { Cell::new(1) };
    static HANDLER: RefCell<Option<Rc<Handler>>> = const { RefCell::new(None) };
}

fn token() -> u32 {
    NEXT_TOKEN.with(|n| {
        // Tokens cross as i32, so they stay positive.
        let t = n.get();
        n.set(if t >= i32::MAX as u32 { 1 } else { t + 1 });
        t
    })
}

/// The result the host delivers for `token` through `wasm_io_complete`.
struct Completion(u32);

impl Future for Completion {
    type Output = i32;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<i32> {
        let token = self.0;
        SLOTS.with(|slots| {
            let mut slots = slots.borrow_mut();
            let slot = slots.entry(token).or_default();
            if let Some(result) = slot.result {
                slots.remove(&token);
                Poll::Ready(result)
            } else {
                slot.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        SLOTS.with(|slots| slots.borrow_mut().remove(&self.0));
    }
}

/// Called by the host with the result of an operation that returned "would block".
#[no_mangle]
pub extern "C" fn wasm_io_complete(token: u32, result: i32) {
    let waker = SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let slot = slots.entry(token).or_default();
        slot.result = Some(result);
        slot.waker.take()
    });
    if let Some(waker) = waker {
        waker.wake();
    }
}

// ---------------------------------------------------------------------------------------------
// Descriptors

/// Reads up to `CHUNK` bytes from `fd`, appended to `buf`; 0 at the end.
pub(crate) async fn read_into(fd: u32, buf: &mut Vec<u8>) -> Result<usize> {
    loop {
        buf.reserve(CHUNK);
        let spare = buf.capacity() - buf.len();
        let tok = token();
        let dst = buf.spare_capacity_mut().as_mut_ptr() as u32;
        let n = io_read(fd, dst, spare as u32, tok);
        if n >= 0 {
            // SAFETY: the host wrote `n` bytes after the initialized part.
            unsafe { buf.set_len(buf.len() + n as usize) };
            return Ok(n as usize);
        }
        if n != AGAIN {
            return Err(code_error("read", n));
        }
        let done = Completion(tok).await;
        if done < 0 {
            return Err(code_error("read", done));
        }
    }
}

pub(crate) async fn read_all(fd: u32) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    let result = loop {
        match read_into(fd, &mut buf).await {
            Ok(0) => break Ok(buf),
            Ok(_) => {}
            Err(e) => break Err(e),
        }
    };
    io_close(fd);
    result
}

pub(crate) async fn write_all(fd: u32, mut bytes: &[u8]) -> Result<()> {
    while !bytes.is_empty() {
        let tok = token();
        let n = io_write(fd, bytes.as_ptr() as u32, bytes.len() as u32, tok);
        if n >= 0 {
            bytes = &bytes[n as usize..];
            continue;
        }
        if n != AGAIN {
            return Err(code_error("write", n));
        }
        let done = Completion(tok).await;
        if done < 0 {
            return Err(code_error("write", done));
        }
    }
    Ok(())
}

/// Closes the descriptor when dropped.
struct FdGuard(u32);

impl Drop for FdGuard {
    fn drop(&mut self) {
        close(self.0);
    }
}

/// The chunks read from `fd`, which is closed when the stream ends or is dropped.
pub(crate) fn fd_stream(fd: u32) -> BodyStream {
    Box::pin(futures_util::stream::try_unfold(
        Some(FdGuard(fd)),
        |guard| async move {
            let Some(guard) = guard else { return Ok(None) };
            let mut buf = Vec::new();
            match read_into(guard.0, &mut buf).await? {
                0 => Ok(None),
                _ => Ok(Some((buf, Some(guard)))),
            }
        },
    ))
}

pub(crate) fn close(handle: u32) {
    io_close(handle);
}

pub(crate) fn request_body(req: u32) -> Option<u32> {
    let fd = io_request_body(req);
    (fd > 0).then_some(fd as u32)
}

pub(crate) fn readable(fd: u32) -> crate::bindings::ReadableStream<js_sys::Uint8Array> {
    io_readable(fd)
}

// ---------------------------------------------------------------------------------------------
// Dispatch

type Handler = dyn Fn(Request, JsValue, JsValue) -> Pin<Box<dyn Future<Output = Response>>>;

/// Serves this instance's fetch events through the core when the runtime offers it;
/// otherwise does nothing and the `#[event(fetch)]` export serves them. Called once, from
/// a start function the `#[event(fetch)]` macro emits.
pub fn serve(handler: Box<Handler>) {
    if !io_available() {
        return;
    }
    HANDLER.with(|h| *h.borrow_mut() = Some(Rc::from(handler)));
    io_serve(&wasm_bindgen::exports());
}

/// Called by the host for each incoming request.
#[no_mangle]
pub extern "C" fn wasm_io_fetch(req: u32) -> i32 {
    let Some(handler) = HANDLER.with(|h| h.borrow().clone()) else {
        return -1;
    };
    let env = io_env(req);
    let ctx = io_ctx(req);
    let response = handler(Request::native(req), env, ctx);
    let task = Arc::new(Task {
        future: RefCell::new(Some(Box::pin(async move {
            send(req, response.await).await;
        }))),
        queued: Cell::new(false),
    });
    // Most handlers finish without waiting, so the first poll runs here.
    task.run();
    0
}

/// One request's handler and reply. Polled here first; a wake schedules the next poll
/// on wasm-bindgen-futures' microtask queue. The waker is real from the first poll, since
/// some futures keep the waker they were first polled with.
struct Task {
    future: RefCell<Option<Pin<Box<dyn Future<Output = ()>>>>>,
    queued: Cell<bool>,
}

// SAFETY: the target is single-threaded (see `crate::send`); `Waker` only requires these.
unsafe impl Send for Task {}
unsafe impl Sync for Task {}

impl Task {
    fn run(self: &Arc<Self>) {
        self.queued.set(false);
        let Some(mut future) = self.future.borrow_mut().take() else {
            return;
        };
        let waker = Waker::from(self.clone());
        if future
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
        {
            *self.future.borrow_mut() = Some(future);
        }
    }
}

impl Wake for Task {
    fn wake(self: Arc<Self>) {
        if self.queued.replace(true) {
            return;
        }
        wasm_bindgen_futures::spawn_local(async move { self.run() });
    }
}

fn encode_headers(list: &[(&str, &str)]) -> Vec<u8> {
    let size = list
        .iter()
        .map(|(n, v)| 8 + n.len() + v.len())
        .sum::<usize>();
    let mut out = Vec::with_capacity(size);
    for (name, value) in list {
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(&(value.len() as u32).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(value.as_bytes());
    }
    out
}

fn decode_headers(bytes: &[u8]) -> Vec<(String, String)> {
    let mut list = Vec::new();
    let mut rest = bytes;
    while rest.len() >= 8 {
        let n = u32::from_le_bytes(rest[0..4].try_into().unwrap()) as usize;
        let v = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
        rest = &rest[8..];
        if rest.len() < n + v {
            break;
        }
        list.push((
            String::from_utf8_lossy(&rest[..n]).into_owned(),
            String::from_utf8_lossy(&rest[n..n + v]).into_owned(),
        ));
        rest = &rest[n + v..];
    }
    list
}

async fn send(req: u32, response: Response) {
    let native = match response.into_native() {
        Ok(native) => native,
        Err(js) => {
            io_respond_with(req, &js);
            return;
        }
    };
    let hdrs = native.headers.with_list(|list| encode_headers(list));
    let (hp, hl) = (hdrs.as_ptr() as u32, hdrs.len() as u32);
    let status = native.status as u32;
    let result = match native.body {
        NativeBody::Empty => io_respond(req, status, hp, hl, 0, 0),
        NativeBody::Bytes(body) => {
            io_respond(req, status, hp, hl, body.as_ptr() as u32, body.len() as u32)
        }
        NativeBody::Fd(fd) => io_respond_fd(req, status, hp, hl, fd),
        NativeBody::Stream(mut stream) => {
            let fd = io_respond_stream(req, status, hp, hl, -1.0);
            if fd <= 0 {
                fd
            } else {
                drop(hdrs);
                pump(fd as u32, &mut stream).await;
                0
            }
        }
    };
    if result < 0 {
        crate::console_error!("{}", code_error("respond", result));
    }
}

async fn pump(fd: u32, stream: &mut response::BodyStream) {
    use futures_util::StreamExt;
    while let Some(chunk) = stream.next().await {
        let failed = match chunk {
            Ok(chunk) => write_all(fd, &chunk).await.err(),
            Err(e) => Some(e),
        };
        if let Some(e) = failed {
            crate::console_error!("response body: {e}");
            break;
        }
    }
    close(fd);
}

pub(crate) fn materialize_request(req: u32) -> crate::bindings::Request {
    io_request(req)
}

pub(crate) fn request_method(req: u32) -> String {
    let bytes = read_text(req, 16, io_request_method);
    String::from_utf8(bytes).unwrap_or_default()
}

pub(crate) fn request_url(req: u32) -> String {
    let bytes = read_text(req, 256, io_request_url);
    String::from_utf8_lossy(&bytes).into_owned()
}

pub(crate) fn request_headers(req: u32) -> headers::Store {
    headers::store_from_raw(read_text(req, 4096, io_request_headers))
}

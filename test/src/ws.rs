use super::SomeSharedData;
use futures_util::StreamExt;
use worker::{
    js_sys::futures::spawn_local, web_sys::BinaryType, Env, Request, Response, Result, WebSocket,
    WebSocketPair, WebsocketEvent,
};

pub async fn handle_websocket(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    // Accept / handle a websocket connection
    let pair = WebSocketPair::new()?;
    let server = pair.server;
    server.accept()?;

    let some_namespace_kv = env.kv("SOME_NAMESPACE")?;

    spawn_local(async move {
        let mut event_stream = server.events().expect("could not open stream");

        while let Some(event) = event_stream.next().await {
            match event.expect("received error in websocket") {
                WebsocketEvent::Message(msg) => {
                    if let Some(text) = msg.text() {
                        server.send_with_str(text).expect("could not relay text");
                    }
                }
                WebsocketEvent::Close(_) => {
                    server.close(Some(1000), None::<&str>).ok();
                    // Sets a key in a test KV so the integration tests can query if we
                    // actually got the close event. We can't use the shared dat a for this
                    // because miniflare resets that every request.
                    some_namespace_kv
                        .put("got-close-event", "true")
                        .unwrap()
                        .execute()
                        .await
                        .unwrap();
                }
            }
        }
    });

    Response::from_websocket(pair.client)
}

/// Echoes each binary message back as the bytes `MessageEvent::bytes` returned, or replies
/// with the text `"none"` when it returned `None`.
fn echo_bytes(server: WebSocket) {
    spawn_local(async move {
        let mut event_stream = server.events().expect("could not open stream");

        while let Some(Ok(event)) = event_stream.next().await {
            match event {
                WebsocketEvent::Message(msg) => match msg.bytes() {
                    Some(bytes) => server.send_with_bytes(bytes).expect("could not echo bytes"),
                    None => server.send_with_str("none").expect("could not send reply"),
                },
                WebsocketEvent::Close(_) => break,
            }
        }
    });
}

pub async fn handle_websocket_binary(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let pair = WebSocketPair::new()?;
    // `accept` must leave the socket receiving `ArrayBuffer`s even though the test worker
    // enables `websocket_standard_binary_type`, which makes `"blob"` the default.
    pair.server.accept()?;
    echo_bytes(pair.server);
    Response::from_websocket(pair.client)
}

pub async fn handle_websocket_blob(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let pair = WebSocketPair::new()?;
    pair.server.accept()?;
    // Opt back into `Blob` frames, which `MessageEvent::bytes` can't read synchronously.
    pair.server.as_ref().set_binary_type(BinaryType::Blob);
    echo_bytes(pair.server);
    Response::from_websocket(pair.client)
}

#[worker::send]
pub async fn handle_websocket_client(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let ws = WebSocket::connect("wss://echo.miniflare.mocks/".parse()?).await?;

    // It's important that we call this before we send our first message, otherwise we will
    // not have any event listeners on the socket to receive the echoed message.
    let mut event_stream = ws.events()?;

    ws.accept()?;
    ws.send_with_str("Hello, world!")?;

    while let Some(event) = event_stream.next().await {
        let event = event?;

        if let WebsocketEvent::Message(msg) = event {
            if let Some(text) = msg.text() {
                return Response::ok(text);
            }
        }
    }

    Response::error("never got a message echoed back :(", 500)
}

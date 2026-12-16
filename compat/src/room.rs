use wasm_bindgen::convert::Upcast;
use worker::*;

use crate::util::query;
use crate::ws::ask;
use crate::Env;

const TAG: &str = "tour";

#[durable_object(websocket)]
pub struct Room {
    state: DurableObjectState,
}

impl DurableObject for Room {
    type Env = Env;

    fn new(state: DurableObjectState, _env: Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, _req: Request) -> Result<Response> {
        let (client, server) = WebSocketPair::new()?.into();
        self.state.accept_web_socket_with_tags(&server, &[TAG])?;
        Response::builder().from_websocket(client)
    }

    async fn websocket_message(&self, ws: WebSocket, message: DataKind) -> Result<()> {
        let DataKind::String(text) = message else {
            return Ok(());
        };
        match text.as_str() {
            "count" => {
                let sockets = self.state.get_web_sockets()?;
                ws.send_with_str(format!("sockets={}", sockets.len()))
            }
            "tagged" => {
                let sockets = self.state.get_web_sockets_with_tag(TAG)?;
                ws.send_with_str(format!("tagged={}", sockets.len()))
            }
            "bye" => {
                ws.send_with_str("bye")?;
                ws.close_with_code_and_reason(Some(1000), "done")
            }
            _ => ws.send_with_str(format!("heard:{text}")),
        }
    }
}

pub async fn handle(req: Request, env: Env, segments: &[&str]) -> Result<Response> {
    let stub = env.room().get_by_name(query(&req, "name")?)?;
    match segments {
        ["join"] => {
            stub.fetch_with_request::<wasm_bindgen::JsValue>(req.upcast())
                .await
        }
        ["connect"] => {
            let headers = Headers::new()?;
            headers.set("upgrade", "websocket")?;
            let init = RequestInit::builder()
                .headers_with_headers(&headers)
                .build();
            let res = stub.fetch_with_str_and_init(req.url(), &init).await?;
            let ws = res
                .web_socket()
                .ok_or_else(|| Error::from("the object did not upgrade"))?;
            ws.accept()?;
            let reply = ask(&ws, "hello").await?;
            Response::builder().ok(format!("status={} reply={reply}", res.status()))
        }
        _ => Response::builder().error("Not Found", 404),
    }
}

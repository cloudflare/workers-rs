use worker::*;

#[event(connect(udp))]
async fn connect(mut socket: UdpSocket, _env: Env, _ctx: Context) -> Result<()> {
    let info = socket.opened().await?;
    let peer = info.remote_address.as_deref().unwrap_or("unknown");
    console_log!("New UDP flow from {peer}");

    let mut count = 0_u64;
    while let Some(mut datagram) = socket.recv().await? {
        count += 1;
        datagram.make_ascii_uppercase();
        let mut reply = format!("[{count}] ").into_bytes();
        reply.extend_from_slice(&datagram);
        socket.send(reply).await?;
    }
    Ok(())
}

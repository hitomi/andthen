use futures_util::{SinkExt, StreamExt};
use rquickjs::{
    ArrayBuffer, Exception, Function, Object, Promise, Result, TypedArray, Value, prelude::*,
};
use std::time::Duration;
use tokio::{
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest, protocol::CloseFrame},
};

pub fn open<'js>(
    ctx: Ctx<'js>,
    url: String,
    protocols: Vec<String>,
    notify: Function<'js>,
) -> Result<Object<'js>> {
    let mut request = url
        .into_client_request()
        .map_err(|_| Exception::throw_type(&ctx, "Invalid WebSocket URL"))?;
    if !protocols.is_empty() {
        request.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            protocols
                .join(", ")
                .parse()
                .map_err(|_| Exception::throw_type(&ctx, "Invalid WebSocket protocol"))?,
        );
    }
    // Reserve the last slot for a FIFO close, even when JS fills the queue in onopen.
    let (send, rx) = mpsc::channel(65);
    let (closing, closed) = oneshot::channel();
    let close = std::cell::Cell::new(Some((send.clone().try_reserve_owned().unwrap(), closing)));
    let socket = Object::new(ctx.clone())?;
    socket.set(
        "send",
        Func::from(move |data: Value<'js>| {
            let message = if let Some(text) = data.as_string() {
                Message::Text(text.to_string()?.into())
            } else {
                Message::Binary(super::bytes(TypedArray::from_value(data.clone())?)?.into())
            };
            send.try_send(message).map_err(|_| {
                Exception::throw_message(data.ctx(), "WebSocket send queue full or closed")
            })
        }),
    )?;
    socket.set(
        "close",
        Func::from(move |code: u16, reason: String| {
            if let Some((slot, closing)) = close.take() {
                slot.send(Message::Close(Some(CloseFrame {
                    code: code.into(),
                    reason: reason.into(),
                })));
                let _ = closing.send(());
            }
        }),
    )?;
    ctx.spawn(async move {
        let deadline = async {
            let _ = closed.await;
            sleep(Duration::from_secs(5)).await;
        };
        let result = tokio::select! {
            result = drive(request, rx, &notify) => result,
            _ = deadline => Err(anyhow::anyhow!("WebSocket close timed out")),
        };
        let (code, reason, clean) = match result {
            Ok(Some(frame)) => (u16::from(frame.code), frame.reason.to_string(), true),
            Ok(None) => (1005, String::new(), true),
            Err(error) => {
                let _ = notify.call::<_, ()>(("error", error.to_string()));
                (1006, String::new(), false)
            }
        };
        let _ = notify.call::<_, ()>(("close", code, reason, clean));
    });
    Ok(socket)
}

async fn drive(
    request: tokio_tungstenite::tungstenite::handshake::client::Request,
    mut commands: mpsc::Receiver<Message>,
    notify: &Function<'_>,
) -> anyhow::Result<Option<CloseFrame>> {
    let (mut ws, response) = tokio::select! {
        result = connect_async(request) => result?,
        _ = commands.recv() => anyhow::bail!("WebSocket closed before opening"),
    };
    let protocol = response
        .headers()
        .get("Sec-WebSocket-Protocol")
        .map(|h| h.to_str())
        .transpose()?
        .unwrap_or("");
    notify
        .call::<_, Promise>(("open", protocol))?
        .into_future::<()>()
        .await?;
    let mut closing = false;
    loop {
        tokio::select! {
            command = commands.recv(), if !closing => {
                let Some(message) = command else { return Ok(None) };
                closing = message.is_close();
                timeout(Duration::from_secs(30), ws.send(message)).await??;
            }
            frame = ws.next() => match frame.transpose()? {
                Some(Message::Text(text)) => notify.call::<_, Promise>(("message", text.as_str()))?.into_future::<()>().await?,
                Some(Message::Binary(bytes)) => {
                    let data = ArrayBuffer::new_copy(notify.ctx().clone(), &bytes)?;
                    notify.call::<_, Promise>(("message", data))?.into_future::<()>().await?;
                }
                Some(Message::Close(frame)) => {
                    let _ = ws.flush().await;
                    return Ok(frame);
                }
                Some(_) => ws.flush().await?,
                None => anyhow::bail!("WebSocket disconnected"),
            },
        }
    }
}

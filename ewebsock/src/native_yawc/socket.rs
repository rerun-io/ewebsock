use std::ops::ControlFlow;

use futures_util::{SinkExt as _, Stream, StreamExt as _};
use yawc::{Frame, OpCode};

use super::handshake;
use crate::{Options, Result, WsEvent, WsMessage};

pub(super) async fn run(
    url: &str,
    options: Options,
    mut on_event: impl FnMut(WsEvent) -> ControlFlow<()>,
    outgoing: impl Stream<Item = WsMessage>,
) -> Result<()> {
    futures_util::pin_mut!(outgoing);
    let mut socket = handshake::connect(url, options)
        .await
        .map_err(|err| err.to_string())?;
    if on_event(WsEvent::Opened).is_continue() {
        loop {
            tokio::select! {
                frame = socket.next_frame() => {
                    let (opcode, _, payload) = frame.map_err(|err| err.to_string())?.into_parts();
                    let message = match opcode {
                        OpCode::Text => WsMessage::Text(String::from_utf8(payload.into()).map_err(|err| err.to_string())?),
                        OpCode::Binary => WsMessage::Binary(payload.into()),
                        OpCode::Ping => WsMessage::Ping(payload.into()),
                        OpCode::Pong => WsMessage::Pong(payload.into()),
                        OpCode::Close => {
                            let _control = on_event(WsEvent::Closed);
                            break;
                        }
                        OpCode::Continuation => return Err("Unexpected continuation".into()),
                    };
                    if on_event(WsEvent::Message(message)).is_break() {
                        break;
                    }
                }
                message = outgoing.next() => {
                    let frame = match message {
                        None => break,
                        Some(WsMessage::Text(text)) => Frame::text(text),
                        Some(WsMessage::Binary(data)) => Frame::binary(data),
                        Some(WsMessage::Ping(data) | WsMessage::Pong(data)) if data.len() > 125 => {
                            return Err("WebSocket control payload exceeds 125 bytes".into());
                        }
                        Some(WsMessage::Ping(data)) => Frame::ping(data),
                        Some(WsMessage::Pong(data)) => Frame::pong(data),
                        Some(WsMessage::Unknown(_)) => return Err("Cannot send an unknown message".into()),
                    };
                    socket.send(frame).await.map_err(|err| err.to_string())?;
                }
            }
        }
    }
    // Flush yawc's queued close reply without another callback after Break.
    let _result = socket.close().await;
    Ok(())
}

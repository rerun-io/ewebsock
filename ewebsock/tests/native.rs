//! Test the public client against a local peer.

#![cfg(not(target_family = "wasm"))]

use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::ops::ControlFlow;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use ewebsock::{Options, WsEvent, WsMessage, WsSender};
use tungstenite::handshake::server::{Request, Response};
use tungstenite::http::header::{SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_PROTOCOL};
use tungstenite::{Message, WebSocket};

const TIMEOUT: Duration = Duration::from_secs(5);

struct Client {
    sender: WsSender,
    events: Receiver<WsEvent>,
    #[cfg(feature = "tokio")]
    runtime: tokio::runtime::Runtime,
}

impl Client {
    fn next(&self) -> WsEvent {
        self.events.recv_timeout(TIMEOUT).expect("client event")
    }

    fn send(&mut self, message: WsMessage) {
        #[cfg(feature = "tokio")]
        let _guard = self.runtime.enter();
        self.sender.send(message);
    }
}

fn connect(limit: usize, extension: Option<&str>) -> (Client, WebSocket<TcpStream>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let url = format!(
        "ws://{}/chat?room=test",
        listener.local_addr().expect("address")
    );
    let options = Options {
        max_incoming_frame_size: limit,
        additional_headers: vec![("X-Test".into(), "fixture".into())],
        subprotocols: vec!["first".into(), "second".into()],
        ..Options::default()
    };
    #[cfg(feature = "tokio")]
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    #[cfg(feature = "tokio")]
    let guard = runtime.enter();
    let (tx, events) = mpsc::channel();
    let sender = ewebsock::ws_connect(
        url,
        options,
        Box::new(move |event| {
            if tx.send(event).is_err() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }),
    )
    .expect("start");
    #[cfg(feature = "tokio")]
    drop(guard);
    let (stream, _) = listener.accept().expect("accept");
    stream.set_read_timeout(Some(TIMEOUT)).expect("timeout");
    let peer = tungstenite::accept_hdr(stream, |request: &Request, mut response: Response| {
        assert_eq!(request.uri(), "/chat?room=test", "request target");
        let headers = request.headers();
        assert_eq!(
            headers.get("x-test").expect("header"),
            "fixture",
            "custom header"
        );
        assert_eq!(
            headers.get(SEC_WEBSOCKET_PROTOCOL).expect("protocols"),
            "first, second",
            "protocol order"
        );
        assert_eq!(
            headers.contains_key(SEC_WEBSOCKET_EXTENSIONS),
            cfg!(feature = "yawc"),
            "unexpected offer"
        );
        response
            .headers_mut()
            .insert(SEC_WEBSOCKET_PROTOCOL, "second".parse().expect("protocol"));
        if let Some(value) = extension {
            let offer = headers.get(SEC_WEBSOCKET_EXTENSIONS).expect("offer");
            assert!(
                offer
                    .to_str()
                    .expect("ASCII")
                    .starts_with("permessage-deflate"),
                "expected deflate"
            );
            response
                .headers_mut()
                .insert(SEC_WEBSOCKET_EXTENSIONS, value.parse().expect("extension"));
        }
        Ok(response)
    })
    .expect("upgrade");
    (
        Client {
            sender,
            events,
            #[cfg(feature = "tokio")]
            runtime,
        },
        peer,
    )
}

#[test]
fn plain_echo_and_close() {
    let (mut client, mut peer) = connect(usize::MAX, None);
    assert!(matches!(client.next(), WsEvent::Opened), "missing open");
    client.send(WsMessage::Text("hello".into()));
    assert_eq!(
        peer.read().unwrap(),
        Message::text("hello"),
        "outbound text"
    );
    peer.send(Message::binary(vec![0, 255])).unwrap();
    assert!(
        matches!(client.next(), WsEvent::Message(WsMessage::Binary(bytes)) if bytes == [0, 255]),
        "binary response"
    );
    client.send(WsMessage::Ping(vec![42]));
    assert_eq!(
        peer.read().unwrap(),
        Message::Ping(vec![42].into()),
        "outbound ping"
    );
    peer.flush().unwrap();
    assert!(
        matches!(client.next(), WsEvent::Message(WsMessage::Pong(bytes)) if bytes == [42]),
        "pong response"
    );
    peer.close(None).unwrap();
    assert!(matches!(client.next(), WsEvent::Closed), "missing close");
}

#[test]
fn frame_limit_is_inclusive() {
    let (client, mut peer) = connect(8, None);
    assert!(matches!(client.next(), WsEvent::Opened), "missing open");
    peer.send(Message::binary(vec![1; 8])).unwrap();
    assert!(
        matches!(client.next(), WsEvent::Message(WsMessage::Binary(bytes)) if bytes.len() == 8),
        "at limit"
    );
    peer.send(Message::binary(vec![1; 9])).unwrap();
    assert!(matches!(client.next(), WsEvent::Error(_)), "over limit");
}

#[cfg(any(not(feature = "tokio"), feature = "yawc"))]
#[test]
fn receive_stops_at_break() {
    #[cfg(feature = "tokio")]
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    #[cfg(feature = "tokio")]
    let _guard = runtime.enter();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let (tx, events) = mpsc::channel();
    ewebsock::ws_receive(
        url,
        Options::default(),
        Box::new(move |event| {
            let stop = matches!(event, WsEvent::Message(_));
            tx.send(event).expect("receiver");
            if stop {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }),
    )
    .unwrap();
    let (stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut peer = tungstenite::accept(stream).unwrap();
    peer.send(Message::text("stop")).unwrap();
    assert!(
        matches!(events.recv_timeout(TIMEOUT), Ok(WsEvent::Opened)),
        "missing open"
    );
    assert!(
        matches!(
            events.recv_timeout(TIMEOUT),
            Ok(WsEvent::Message(WsMessage::Text(_)))
        ),
        "missing text"
    );
    assert!(
        matches!(peer.read(), Ok(Message::Close(_))),
        "expected a close frame"
    );
    assert!(
        matches!(
            events.recv_timeout(TIMEOUT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ),
        "callback after break"
    );
}

#[cfg(not(feature = "tokio"))]
#[test]
fn blocking_sender_and_callback() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let peer = std::thread::Builder::new()
        .name("blocking peer".into())
        .spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            let mut peer = tungstenite::accept(stream).unwrap();
            assert_eq!(peer.read().unwrap(), Message::text("hello"), "queued send");
            peer.send(Message::text("done")).unwrap();
            peer.close(None).unwrap();
        })
        .unwrap();
    let (tx, rx) = mpsc::channel();
    tx.send(WsMessage::Text("hello".into())).unwrap();
    let (events, received) = ewebsock::WsReceiver::new();
    ewebsock::ws_connect_blocking(&url, Options::default(), &received, &rx).unwrap();
    assert!(
        matches!(events.try_recv(), Some(WsEvent::Opened)),
        "missing open"
    );
    assert!(
        matches!(events.try_recv(), Some(WsEvent::Message(WsMessage::Text(text))) if text == "done"),
        "missing response"
    );
    assert!(
        matches!(events.try_recv(), Some(WsEvent::Closed)),
        "missing close"
    );
    peer.join().unwrap();
}

#[cfg(feature = "yawc")]
mod compressed {
    use std::io::Write as _;

    use flate2::{Compression, Decompress, FlushDecompress, write::DeflateEncoder};
    use tungstenite::protocol::frame::{
        Frame, FrameSocket,
        coding::{Control, Data, OpCode},
    };

    use super::{WsEvent, WsMessage, connect};

    const TRAILER: [u8; 4] = [0, 0, 255, 255];

    fn compressed(bytes: &[u8]) -> Frame {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(bytes).expect("encode");
        encoder.flush().expect("sync flush");
        let payload = encoder
            .get_ref()
            .strip_suffix(&TRAILER)
            .expect("sync trailer");
        let mut frame = Frame::message(payload.to_vec(), OpCode::Data(Data::Binary), true);
        frame.header_mut().rsv1 = true;
        frame
    }

    #[test]
    fn deflate_both_directions_and_limit() {
        let (mut client, peer) = connect(
            1024,
            Some("permessage-deflate; server_no_context_takeover; client_no_context_takeover"),
        );
        assert!(matches!(client.next(), WsEvent::Opened), "missing open");
        let mut wire = FrameSocket::new(peer.into_inner());
        let text = "hello".repeat(200);
        client.send(WsMessage::Text(text.clone()));
        let frame = wire.read(Some(1024)).unwrap().unwrap();
        assert!(
            frame.header().rsv1 && frame.payload().len() < text.len(),
            "compressed text"
        );
        assert_eq!(
            frame.header().opcode,
            OpCode::Data(Data::Text),
            "text opcode"
        );
        let mask = frame.header().mask.unwrap();
        let mut data = frame.payload().to_vec();
        for (byte, key) in data.iter_mut().zip(mask.into_iter().cycle()) {
            *byte ^= key;
        }
        data.extend(TRAILER);
        let mut decoded = Vec::with_capacity(1024);
        Decompress::new(false)
            .decompress_vec(&data, &mut decoded, FlushDecompress::Sync)
            .unwrap();
        assert_eq!(decoded, text.as_bytes(), "inflate outbound text");

        wire.send(compressed(&[42; 1024])).unwrap();
        assert!(
            matches!(client.next(), WsEvent::Message(WsMessage::Binary(bytes)) if bytes == [42; 1024]),
            "inflate at limit"
        );
        wire.send(Frame::ping(vec![1])).unwrap();
        assert!(
            matches!(client.next(), WsEvent::Message(WsMessage::Ping(_))),
            "incoming ping"
        );
        let pong = wire.read(Some(125)).unwrap().unwrap();
        assert_eq!(
            pong.header().opcode,
            OpCode::Control(Control::Pong),
            "automatic pong"
        );
        assert!(!pong.header().rsv1, "control frames must stay plain");

        wire.send(compressed(&[42; 1025])).unwrap();
        assert!(
            matches!(client.next(), WsEvent::Error(_)),
            "inflated size exceeds limit"
        );
    }

    #[test]
    fn fragmented_message_uses_one_budget() {
        let (client, peer) = connect(1024, Some("permessage-deflate"));
        assert!(matches!(client.next(), WsEvent::Opened), "missing open");
        let mut wire = FrameSocket::new(peer.into_inner());
        for size in [1024, 1025] {
            let frame = compressed(&vec![7; size]);
            let (start, end) = frame.payload().split_at(frame.payload().len() / 2);
            let mut first = Frame::message(start.to_vec(), OpCode::Data(Data::Binary), false);
            first.header_mut().rsv1 = true;
            wire.send(first).unwrap();
            wire.send(Frame::message(
                end.to_vec(),
                OpCode::Data(Data::Continue),
                true,
            ))
            .unwrap();
            let event = client.next();
            if size == 1024 {
                assert!(
                    matches!(event, WsEvent::Message(WsMessage::Binary(bytes)) if bytes == [7; 1024]),
                    "fragmented message at limit"
                );
            } else {
                assert!(
                    matches!(event, WsEvent::Error(_)),
                    "fragmented message exceeds limit"
                );
            }
        }
    }

    #[test]
    fn forget_keeps_reading_and_drop_closes() {
        let (client, mut peer) = connect(1024, None);
        assert!(matches!(client.next(), WsEvent::Opened), "missing open");
        client.sender.forget();
        peer.send(tungstenite::Message::text("still here")).unwrap();
        assert!(
            matches!(
                client.events.recv_timeout(super::TIMEOUT),
                Ok(WsEvent::Message(WsMessage::Text(_)))
            ),
            "forgotten sender closed the connection"
        );
        peer.close(None).unwrap();
        assert!(
            matches!(
                client.events.recv_timeout(super::TIMEOUT),
                Ok(WsEvent::Closed)
            ),
            "missing close"
        );

        let (client, mut peer) = connect(1024, None);
        assert!(matches!(client.next(), WsEvent::Opened), "missing open");
        drop(client.sender);
        assert!(
            matches!(peer.read(), Ok(tungstenite::Message::Close(_))),
            "no close on drop"
        );
    }

    #[test]
    fn reject_invalid_negotiation() {
        let (client, _peer) = connect(1024, Some("permessage-deflate; client_max_window_bits=8"));
        assert!(
            matches!(client.next(), WsEvent::Error(_)),
            "unoffered parameter"
        );
    }

    #[test]
    fn reject_unnegotiated_compression() {
        let (client, peer) = connect(1024, None);
        assert!(matches!(client.next(), WsEvent::Opened), "missing open");
        FrameSocket::new(peer.into_inner())
            .send(compressed(b"invalid"))
            .unwrap();
        assert!(
            matches!(client.next(), WsEvent::Error(_)),
            "unsolicited RSV1"
        );
    }
}

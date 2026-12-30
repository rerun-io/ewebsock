//! Measure one outstanding echo at a time through the public client API.

#[cfg(target_family = "wasm")]
fn main() {}

#[cfg(not(target_family = "wasm"))]
fn main() {
    native::run();
}

#[cfg(not(target_family = "wasm"))]
mod native {
    use std::net::{Ipv4Addr, TcpListener};
    use std::ops::ControlFlow;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use ewebsock::{Options, WsEvent, WsMessage};
    use tungstenite::handshake::server::{Request, Response};
    use tungstenite::http::header::SEC_WEBSOCKET_EXTENSIONS;
    use tungstenite::protocol::frame::{Frame, FrameSocket};

    const WARMUP: usize = 100;
    const SAMPLES: usize = 1000;
    const DEFLATE: &str =
        "permessage-deflate; client_no_context_takeover; server_no_context_takeover";

    // Echo the unmasked wire payload verbatim. Neither direction reuses a dictionary.
    fn echo(listener: &TcpListener, deflate: bool) -> usize {
        let (stream, _) = listener.accept().expect("accept");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("timeout");
        let socket =
            tungstenite::accept_hdr(stream, |request: &Request, mut response: Response| {
                if deflate {
                    let offer = request
                        .headers()
                        .get(SEC_WEBSOCKET_EXTENSIONS)
                        .expect("offer");
                    assert!(
                        offer
                            .to_str()
                            .expect("ASCII")
                            .starts_with("permessage-deflate"),
                        "missing deflate offer"
                    );
                    response.headers_mut().insert(
                        SEC_WEBSOCKET_EXTENSIONS,
                        DEFLATE.parse().expect("extension"),
                    );
                }
                Ok(response)
            })
            .expect("upgrade");
        let mut frames = FrameSocket::new(socket.into_inner());
        let mut bytes = 0;
        for i in 0..WARMUP + SAMPLES {
            let frame = frames.read(Some(65536)).expect("read").expect("data");
            assert_eq!(frame.header().rsv1, deflate, "unexpected compression");
            if i >= WARMUP {
                bytes += frame.len();
            }
            let mut header = frame.header().clone();
            let mask = header.mask.take().expect("masked client frame");
            let mut data = frame.payload().to_vec();
            for (byte, key) in data.iter_mut().zip(mask.into_iter().cycle()) {
                *byte ^= key;
            }
            frames
                .send(Frame::from_payload(header, data.into()))
                .expect("echo");
        }
        bytes / SAMPLES
    }

    async fn trial(payload: &[u8], deflate: bool) -> (Duration, JoinHandle<usize>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("address"));
        let peer = std::thread::Builder::new()
            .name("echo".into())
            .spawn(move || echo(&listener, deflate))
            .expect("spawn peer");
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let mut sender = ewebsock::ws_connect(
            url,
            Options::default(),
            Box::new(move |event| {
                if tx.try_send(event).is_err() {
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            }),
        )
        .expect("connect");
        assert!(
            matches!(rx.recv().await, Some(WsEvent::Opened)),
            "handshake failed"
        );
        let mut start = Instant::now();
        for i in 0..WARMUP + SAMPLES {
            if i == WARMUP {
                start = Instant::now();
            }
            sender.send(WsMessage::Binary(payload.to_vec()));
            let Some(WsEvent::Message(WsMessage::Binary(data))) = rx.recv().await else {
                panic!("expected binary echo");
            };
            assert_eq!(data, payload, "invalid echo");
        }
        let elapsed = start.elapsed();
        (elapsed, peer)
    }

    pub(super) fn run() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let mut state = 42_u32;
        let noise: Vec<u8> = (0..4096)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state.to_le_bytes()[0]
            })
            .collect();
        for (name, data) in [
            ("small", vec![42; 32]),
            ("repeat", b"0123456789abcdef".repeat(256)),
            ("noise", noise),
        ] {
            for deflate in [false, true] {
                if deflate && !cfg!(feature = "yawc") {
                    continue;
                }
                let mut runs = std::array::from_fn::<_, 5, _>(|_| {
                    let (elapsed, peer) = runtime.block_on(trial(&data, deflate));
                    (elapsed, peer.join().expect("peer"))
                });
                runs.sort_unstable();
                let [_, _, (_, bytes), _, _] = runs;
                let times = runs.map(|(elapsed, _)| {
                    elapsed.as_secs_f64() * 1e6
                        / f64::from(u32::try_from(SAMPLES).expect("sample count"))
                });
                println!("{name} deflate={deflate} bytes={bytes} us/echo={times:.2?}");
            }
        }
    }
}

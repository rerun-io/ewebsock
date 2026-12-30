//! Compare yawc receive buffers with the same frame replayed on each connection.

#[cfg(target_family = "wasm")]
fn main() {}

#[cfg(not(target_family = "wasm"))]
fn main() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(native::run());
}

#[cfg(not(target_family = "wasm"))]
mod native {
    use std::alloc::System;
    use std::io::Cursor;
    use std::time::Instant;

    use futures_util::SinkExt as _;
    use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
    use tokio::io::{AsyncWriteExt as _, duplex};
    use yawc::{Frame, OpCode, Options, Role, WebSocket};

    #[global_allocator]
    static ALLOCATOR: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

    const LIMIT_BYTES: usize = 256 * 1024;
    const WARMUP: u32 = 100;
    const SAMPLES: u32 = 1000;
    const DEFLATE: &str =
        "permessage-deflate; client_no_context_takeover; server_no_context_takeover";

    async fn trial(payload: &[u8], wire: &[u8], extension: Option<&str>, options: Options) {
        let (mut peer, stream) = duplex(wire.len());
        let mut client =
            WebSocket::from_stream_with_extensions(stream, Role::Client, extension, options)
                .expect("client");

        let mut region = Region::new(ALLOCATOR);
        let mut start = Instant::now();
        for i in 0..WARMUP + SAMPLES {
            if i == WARMUP {
                region.reset();
                start = Instant::now();
            }
            peer.write_all(wire).await.expect("replay frame");
            let frame = client.next_frame().await.expect("receive frame");
            assert_eq!(frame.opcode(), OpCode::Binary, "expected binary frame");
            assert!(frame.payload().as_ref() == payload, "invalid payload");
        }
        let elapsed = start.elapsed();
        let stats = region.change_and_reset();

        // The peer still owns the transport, so its buffers outlive the client.
        drop(client);
        let freed = region.change().bytes_deallocated;
        let us = elapsed.as_secs_f64() * 1e6 / f64::from(SAMPLES);
        println!(
            "allocs={} reallocs={} allocated_bytes={} client_drop_bytes={freed} us/message={us:.2}",
            stats.allocations, stats.reallocations, stats.bytes_allocated,
        );
    }

    pub(super) async fn run() {
        let options = Options::default()
            .with_low_latency_compression()
            .with_utf8();
        let retained = options.clone().with_retained_buffer_limit(LIMIT_BYTES);
        println!("retained_buffer_limit={LIMIT_BYTES} warmup={WARMUP} samples={SAMPLES}");
        for size in [64 * 1024, LIMIT_BYTES, 2 * LIMIT_BYTES] {
            let payload = b"0123456789abcdef".repeat(size / 16);
            for extension in [None, Some(DEFLATE)] {
                let mut wire = Vec::new();
                let mut server = WebSocket::from_stream_with_extensions(
                    Cursor::new(&mut wire),
                    Role::Server,
                    extension,
                    options.clone(),
                )
                .expect("server");
                server
                    .send(Frame::binary(payload.clone()))
                    .await
                    .expect("encode frame");
                drop(server);
                let header = wire.first().expect("frame header");
                assert_eq!(header & 0x40 != 0, extension.is_some(), "unexpected RSV1");
                println!(
                    "payload={size} wire={} deflate={}",
                    wire.len(),
                    extension.is_some()
                );
                let mut cases = [("default", &options), ("retained", &retained)];
                for _ in 0..6 {
                    for (name, config) in cases {
                        print!("{name} ");
                        trial(&payload, &wire, extension, config.clone()).await;
                    }
                    cases.reverse();
                }
            }
        }
    }
}

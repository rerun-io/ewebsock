# ewebsock

[<img alt="github" src="https://img.shields.io/badge/github-rerun_io/ewebsock-8da0cb?logo=github" height="20">](https://github.com/rerun-io/ewebsock)
[![Latest version](https://img.shields.io/crates/v/ewebsock.svg)](https://crates.io/crates/ewebsock)
[![Documentation](https://docs.rs/ewebsock/badge.svg)](https://docs.rs/ewebsock)
[![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)](https://github.com/rust-secure-code/safety-dance/)
[![Build Status](https://github.com/rerun-io/ewebsock/workflows/Rust/badge.svg)](https://github.com/rerun-io/ewebsock/actions?workflow=CI)
![MIT](https://img.shields.io/badge/license-MIT-blue.svg)
![Apache](https://img.shields.io/badge/license-Apache-blue.svg)

This is a simple [WebSocket](https://en.wikipedia.org/wiki/WebSocket) library for Rust which can be compiled to both native and web (WASM).

## Usage

```rust
let options = ewebsock::Options::default();
// see documentation for more options
let (mut sender, receiver) = ewebsock::connect("ws://example.com", options).unwrap();
sender.send(ewebsock::WsMessage::Text("Hello!".into()));
while let Some(event) = receiver.try_recv() {
    println!("Received {:?}", event);
}
```

## Native backends

Native builds use tungstenite by default. Enable `yawc` to use yawc 0.6
for WebSocket frames. Both backends use a dedicated thread unless you
enable `tokio` to use your runtime. Browser builds always use the browser API.

```toml
ewebsock = { version = "0.8", features = ["yawc"] }
```

With `yawc`, the client offers `permessage-deflate` and requests no context
takeover in either direction. If the server omits the extension, the same
connection carries plain frames. The client rejects unsupported responses.
`Options::max_incoming_frame_size` limits each wire payload and the whole
decoded message, including fragments. The default is 64 MiB.

Use the final URL. The yawc backend does not follow redirects. For WSS,
enable `tls` or `rustls-tls-native-roots` and either enable `rustls_ring`
or install a rustls crypto provider. The send queue holds 1,000 messages.
When full, it drops new messages and logs the count.

See the [loopback measurements](ewebsock/benches/README.md) for the
latency and frame size tradeoff.

## Testing

First start the example echo server with:

```sh
cargo r -p echo_server
```

Then test the library with:

```sh
# native mode
cargo run -p example_app

# web mode
# install trunk with `cargo install trunk` - https://trunk-rs.github.io/trunk/
(cd example_app && trunk serve)
```

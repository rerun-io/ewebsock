# Native loopback benchmark

Run both commands from the workspace root, then repeat in reverse order.

```sh
cargo bench -j 3 --locked -p ewebsock --bench loopback --features tokio
cargo bench -j 3 --locked -p ewebsock --bench loopback --features tokio,yawc
```

Both clients use the public sender and callback on a single-thread Tokio
runtime. One binary echo is in flight at a time. The same local peer unmasks
and echoes each frame without decoding it. It checks the compression bit.
The client checks every decoded reply. The peer declines compression for
the plain runs and accepts it without context takeover for the deflate runs.

Each trial uses a new connection and 100 warmup echoes. Each time is the
median of five trial means, each over 1,000 timed echoes. Pairs show the first
and reverse runs on Linux x86-64 with Rust 1.95. Timing includes queueing,
payload copies and the peer. It excludes the handshake. Bytes include the
client WebSocket header and mask.

| Binary input | Tungstenite plain (us) | yawc plain (us) | yawc deflate (us) | Plain bytes | Deflate bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| 32 identical bytes | 27.96 / 27.11 | 27.70 / 22.53 | 32.56 / 30.33 | 38 | 12 |
| 4 KiB repeating pattern | 27.79 / 29.83 | 27.48 / 27.32 | 44.51 / 41.20 | 4,104 | 69 |
| 4 KiB seeded pseudorandom data | 27.90 / 28.80 | 28.66 / 26.77 | 65.82 / 59.38 | 4,104 | 4,111 |

The plain trial ranges overlapped for every input in the first run. The
second run favored yawc. These results do not establish a general speed
advantage. Compression saved 4,035 bytes per repetitive 4 KiB frame and
added 13.88 to 17.03 us per echo compared with plain yawc.
It increased both size and latency for pseudorandom data. This supports
offering compression for repetitive traffic when bandwidth matters.
The benchmark does not measure TLS, remote networks, or server compression cost.

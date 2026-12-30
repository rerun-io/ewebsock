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

## yawc 0.6 receive buffer retention

Run twice from the workspace root to collect 12 trials per setting.

```sh
for run in 1 2; do
    cargo bench --locked -p ewebsock --bench retained_buffer --features yawc
done
```

This benchmark uses yawc 0.6.0 directly. Only `retained_buffer_limit` changes
between clients, from the default (`None`) to 256 KiB. Both use the low-latency
compression preset. Each pair uses either plain frames or permessage-deflate
with context takeover disabled in both directions.

The server encodes a repeating 16-byte pattern once per size and mode.
The benchmark checks the compression bit and replays the same binary frame
through a Tokio in-memory stream. Each trial starts a new client, warms up
with 100 messages, then measures 1,000 more on that connection. The client
checks and drops each payload before the next write. Six pairs per run
alternate which setting goes first.

### Results on Linux x86-64 with Rust 1.95

Pairs show **default / 256 KiB**. Times are medians of the 12 trial means.
Allocation counts and bytes were identical across trials for each setting.
Divide the printed trial totals by 1,000 for the per-message figures below.
Requested bytes include growth from reallocations.

| Input | Allocations | Reallocations | Requested bytes | us/message |
| --- | ---: | ---: | ---: | ---: |
| 64 KiB plain | 2 / 0 | 4 / 0 | 131,112 / 0 | 3.11 / 3.73 |
| 64 KiB deflate | 2 / 0 | 7 / 0 | 131,096 / 0 | 9.87 / 10.35 |
| 256 KiB plain | 2 / 0 | 6 / 0 | 524,328 / 0 | 17.45 / 17.35 |
| 256 KiB deflate | 2 / 0 | 9 / 0 | 524,312 / 0 | 26.30 / 27.45 |
| 512 KiB plain | 2 / 2 | 7 / 7 | 1,048,616 / 1,048,616 | 40.03 / 40.76 |
| 512 KiB deflate | 2 / 2 | 10 / 10 | 1,048,600 / 1,048,600 | 48.55 / 48.95 |

Retention removed measured allocations through 256 KiB. It gave no consistent
speedup. At 512 KiB, above the limit, both settings allocated equally.

The limit controls buffer reuse. Each buffer can grow beyond the message
size, and idle connections can keep that memory. After 256 KiB deflate
messages, dropping the client freed 59,784 bytes by default and 584,112
with retention, about 512 KiB extra per connection. The peer stays alive
during this measurement. These figures exclude peak memory and process RSS.

`stats_alloc` counts process-wide Rust allocator calls on a single-thread
runtime. Timing includes instrumentation, the in-memory copy, decoding and
validation. It excludes encoding, network I/O, TLS and ewebsock's conversion
to owned messages. Fragmentation, mixed sizes and callers that hold several
payloads at once can change reuse.

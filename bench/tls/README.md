# Which TLS provider?

Every connection to WhatsApp, to a webhook and to a file on the web is TLS, and the gateway is always the client. The program
used to carry two crypto providers: `ring` for WhatsApp and `aws-lc-rs` for the rest.

```sh
cargo run --release
```

## Results, 25 December 2026

One thread, in memory, TLS 1.3, no resumption, client side only. Middle of three rounds on a busy 64 core server.

| Provider | Handshake, middle | Handshake, slowest 1% | 1 KB writes | 16 KB writes |
| --- | --- | --- | --- | --- |
| **aws-lc-rs** | 0.98 ms | 1.99 ms | 1,197 MB/s | 2,258 MB/s |
| graviola | 0.94 ms | 2.32 ms | 1,332 MB/s | 2,164 MB/s |
| ring | 3.35 ms | 6.49 ms | 1,295 MB/s | 2,446 MB/s |

## Decision

`aws-lc-rs` for everything. A gateway makes many short connections, so the handshake decides, and `ring` needs more than three times
as long. It also has no post-quantum key exchange. `graviola` is level, but it does not run on processors without AES
instructions, such as the Raspberry Pi 4. The speed of the data itself is far above what any number sends.

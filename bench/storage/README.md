# Which storage engine?

A gateway writes every message to disk about four times: queued, sending, accepted, delivered. Each write is confirmed
only when it is on disk, so this decides how many messages a gateway can promise not to lose.

Every engine gets the same writer loop, which puts waiting writes into one commit, the same data and the same promise.

```sh
cargo build --release
./target/release/storage-bench /path/on/the/disk/to/test
```

## Results, 2026-12-25

64 cores, ext4 on a virtual SSD, 100,000 messages loaded first, second of two rounds. Higher is better for rates, lower
for times.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="writes-dark.svg">
  <img src="writes-light.svg" width="100%" alt="Confirmed writes per second for 64 callers: journal 27,043, fjall 10,463, redb 9,592, SQLite 8,859, LMDB 7,893">
</picture>

| Engine | Writes/s, 1 caller | Writes/s, 64 callers | p99 write | Reads/s by id | Chat pages/s | Open again |
| --- | --- | --- | --- | --- | --- | --- |
| **journal (ours)** | 550 | **27,043** | **4.5 ms** | 2,604,036 | 90,936 | 147 ms |
| fjall 3.1 | 461 | 10,463 | 12.3 ms | 775,321 | 20,582 | 2,385 ms |
| redb 5.0 | 353 | 9,592 | 14.3 ms | 676,085 | 54,212 | 3 ms |
| SQLite (WAL, full sync, tuned) | 275 | 8,859 | 14.7 ms | 479,067 | 14,106 | 2 ms |
| LMDB (heed 0.22) | 230 | 7,893 | 16.4 ms | **2,759,390** | **139,142** | **1 ms** |

## Where ours loses

- LMDB reads a page of a chat 1.5 times as fast.
- Opening takes longer, because the index is rebuilt from the journal. It grows with the number of messages kept.
- The index stays in memory, and files are reserved 64 MB at a time, so a small store takes more room on disk.
- fjall was slightly faster for a single caller in the first round (588 against 551 writes/s).

## Is it safe?

`cargo test --release` cuts the power during a write 60 times by letting a random part of its sectors reach the disk.
Every confirmed write must be there afterwards, and a half-written group must be gone. A file damaged in the middle is
reported and left alone.

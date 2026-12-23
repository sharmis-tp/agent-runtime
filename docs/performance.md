# Performance

Measured 2026-12-23 with `cargo bench` on a KVM guest (AMD EPYC Milan, 34
vCPUs, ext4 on a virtual disk). The model is a mock, so these numbers show only
what the runtime adds. Each run has 10 model calls and 9 tool calls.

| Scenario | Runs | Total time | Runs/s | Time per turn |
|---|---:|---:|---:|---:|
| One at a time, in memory | 2000 | 978.38ms | 2044 | 49 µs |
| One at a time, synced to disk | 100 | 3.16s | 32 | 3162 µs |
| All at once, 200 ms model, in memory | 100 | 2.03s | 49 | 202704 µs |
| All at once, 200 ms model, in memory | 1000 | 2.10s | 477 | 209745 µs |
| All at once, 200 ms model, in memory | 10000 | 4.74s | 2111 | 473789 µs |
| All at once, 200 ms model, synced to disk | 100 | 2.17s | 46 | 217352 µs |
| All at once, 200 ms model, synced to disk | 1000 | 2.66s | 376 | 266173 µs |

For the "all at once" rows, time per turn includes the 200 ms model delay.

- **Runtime overhead is about 0.05 ms per turn** in memory. Model calls usually
  take seconds.
- **Syncing the journal adds about 3 ms per turn**: three appends, each about
  1 ms of `fsync` on this disk.
- **1,000 concurrent agents finish in 2.1 s** where 2.0 s is the minimum. At
  10,000 the CPU becomes the limit and it takes 4.7 s.

Each request is hashed in full for replay, so that cost grows with the length
of the conversation. These conversations are short; very long ones were not
measured.

`BENCH_DIR=/path cargo bench` chooses the disk. On a `tmpfs` the synced figures
mean nothing.

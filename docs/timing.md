# Clock timing

`RealClock` ticks 96 times a beat (`PPQN`) and gives tick `n` an absolute deadline of `anchor + (n − anchor tick) × period`, so it never drifts. A tempo change re-anchors at the last delivered tick. MIDI clock goes out on every 4th tick. `Runner` handles Launchpad input every 1 ms and, when a tick is under 1 ms away, calls `sleep_until`: it sleeps until 1 ms before the deadline, then yields until the deadline passes. No realtime priority yet.

## Measuring

```
cargo run --release --example jitter [seconds]
```

This runs `Sequencer` on `Runner` while playing, and stamps each MIDI clock byte as it leaves the app. Lateness is measured from the moment the runner is spawned, so every figure includes a constant thread-startup offset of about 140 µs. Jitter is the spread around that offset. This is software only: USB and DIN latency are not included.

## Desktop results (2026-11-22, Linux 6.18, 24 cores, 120 BPM, 30 s)

| Load | min | mean | p50 | p99 | p99.9 | max |
|---|---|---|---|---|---|---|
| Idle | 139 µs | 142 µs | 140 µs | 145 µs | 264 µs | 2.3 ms |
| Every core busy (`yes` × 24) | 91 µs | 1.6 ms | 1.6 ms | 3.1 ms | 4.8 ms | 5.6 ms |

On an idle desktop, jitter is a few µs, with a rare spike of about 2 ms. Under full CPU load, ticks run 1–5 ms late, because the clock thread competes with other runnable threads for its wakeup. If the Pi shows the same problem, the fix is realtime scheduling for the clock thread (`SCHED_FIFO`).

For scale, one MIDI clock at 120 BPM is 20.8 ms (one internal tick 5.2 ms), and a note on DIN takes about 1 ms (see `gr1-midi.md`).

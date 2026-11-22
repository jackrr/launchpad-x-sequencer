# Launchpad Sequencer

This is a project to make the launchpad act as a midi sequencer.

The design and plan live in Linear project P-JAC-11 "Launchpad Sequencer".

## Workflow

When asked to take the next task:

1. Take the lowest-numbered Backlog/Todo issue in P-JAC-11, set it In Progress, and branch with its git branch name.
2. If anything in the issue is ambiguous, invoke the `grilling` skill and resolve every open question before writing code.
3. Implement it with automated tests covering each point in the issue. Done when `cargo test`, `cargo clippy --all-targets` and `cargo fmt --check` all pass.
4. Commit, then fast-forward `main` to the branch.
5. Set the issue to Done.
6. Summarise the work for Jack: what was built, decisions made where the issue was silent, and anything deferred.

## Hardware references

- `docs/launchpad-x.md`: read before touching Launchpad X messages: programmer mode, pad/button indices, LED lighting, device config SysEx.
- `docs/gr1-midi.md`: read before sending anything to the GR-1: CC/NRPN numbers, parts and channels, clock behaviour, DIN bandwidth limits.

The source PDFs and the GR-1 text extract are in the repo root. Read them only when a doc above lacks something, and add what you find to that doc.

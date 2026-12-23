# 1. Event sourcing with a pure core

**Context.** Recovery, replay, cost accounting and debugging each need a record
of what happened. Built separately, the records can disagree.

**Decision.** One append-only list of events is the only source of truth. State
is computed from it by a function that does no I/O and reads no clock. The same
function chooses the next step, live and during replay.

**Alternatives.**

- *Save the whole state after each step.* Simple, but a snapshot says where a
  run is, not how it got there, so it cannot support replay or an audit.
- *Record network traffic and re-run the async code against it.* Replay would
  then depend on task scheduling and need a simulated clock.
- *A workflow engine such as Temporal.* Solves recovery well, but is a separate
  service to operate, which is out of proportion for a library.

**Consequences.** The event format is a public contract. A journal recorded by
version 0.1.0 is replayed in the tests, so an incompatible change fails the
build. The whole history is read on resume, which is fine for the hundreds of
events a run produces.

Time is the one input that events cannot reproduce, so a timeout is itself
recorded, and replay accepts it wherever it occurs.

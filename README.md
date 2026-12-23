# agent-runtime

A runtime for LLM agents that survives crashes, replays exactly, and accounts
for every token. Written in Rust; works with Claude or any model you plug in.

```rust
let runtime = Runtime::new(Claude::from_env()?).tools(Toolbox::new().with(search).with(send_email));

let mut agent = Agent::new("claude-opus-5-6", "You are a support assistant.");
agent.limits.max_cost = Some(Cost::from_usd(0.50));

let journal = FileJournal::open("runs/ticket-42.jsonl")?;
let report = runtime.run(&agent, "Resolve ticket 42", journal).await?;
```

If the process dies, run the same lines again. The agent continues from its
last completed step and does not send the email twice.

## What it does

- **Recovery.** Every reply and tool result is on disk before it is acted on.
- **Side effects run at most once.** After a crash, a call whose outcome is
  unknown is reported to the model, not repeated, unless you mark the tool
  `repeatable`.
- **Deterministic replay.** Re-check every decision of a recorded run without
  calling a model.
- **Limits** on turns, tokens, money, and time per run, model call and tool.
- **Concurrency.** Parallel tool calls, thousands of runs per process, and a
  shared cap on model calls.
- **Retries** with backoff and jitter, honouring `Retry-After`.
- **Evaluation** with repeated trials, confidence intervals and regression checks.
- **Structured tracing** through the `tracing` crate.

## Quick start

Needs Rust 1.94.1+. These use a mock model, so no API key is needed:

```sh
cargo run --example recovery   # kill a run half-way, resume it, replay it
cargo run --example eval       # compare two versions of an agent
cargo test
```

With a real model (this **costs money**; the example stops at about $0.25):

```sh
ant auth login   # or set ANTHROPIC_API_KEY, ant CLI: https://platform.claude.com/docs/en/cli-sdks-libraries/cli/quickstart
cargo run --features claude --example claude
```

The Claude provider also needs a C compiler. Claude Opus 5.6 requires 30-day
data retention.

## How it works

```mermaid
flowchart LR
    J[(Journal)] -->|fold events| S[State]
    S -->|next step| D{Decide}
    D -->|call model| P[Provider]
    D -->|run tools| T[Tools]
    D -->|finish| R[Report]
    P -->|event| J
    T -->|event| J
    J -.->|same events, no I/O| V[Replay]
```

The decision-making core is a pure function of the recorded events: no clock,
no network, no randomness. The async part only carries out decisions and
records results. Recovery and replay both follow from that.
See [architecture](docs/architecture.md).

## Inspecting runs

```console
$ cargo run --bin agent-journal -- show tests/fixtures/v1.jsonl
    0.000s  start    mock: go
    0.018s  model    ToolUse, 100 in / 10 out, 0 ms, 1 attempt(s)
    0.020s  tools    start [0, 1]
    0.022s  tool 1   ok, 0 ms: pay0
    ...
```

`verify` in place of `show` only checks that the runs still replay.

## Status

- The Claude provider is tested against the SDK's mock transport, **not yet
  against the live API**.
- Journals contain full conversations in plain text. Protect them accordingly.
- No context compaction: a run that outgrows the model's context window fails.
- Tools run in your process, without a sandbox.

## Documentation

- [Architecture](docs/architecture.md)
- [Failure modes](docs/failure-modes.md): what is guaranteed when things go wrong
- [Evaluation](docs/evaluation.md)
- [Performance](docs/performance.md)
- [Decisions](docs/decisions/README.md)

## Licence

MIT

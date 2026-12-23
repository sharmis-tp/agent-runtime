# Architecture

## Modules

| Module | Responsibility | I/O |
|---|---|---|
| `state` | Folds events into a state and decides the next step | None |
| `runtime` | Carries out steps: calls, retries, timeouts, concurrency | Async |
| `journal` | Stores events durably | Disk |
| `replay` | Re-decides a recorded run and compares | None |
| `provider`, `claude` | Talks to models | Network |
| `tool` | Typed tools and their crash policy | Yours |
| `eval` | Trials, grading, statistics | Through `runtime` |

## Life of a run

| Event | Written | Meaning |
|---|---|---|
| `started` | First | Agent, tools and input |
| `model_replied` | After each reply | Reply, request hash, usage, cost |
| `tools_started` | **Before** running tools | These may have had effects |
| `tool_finished` | After each call | Its result |
| `finished` | Last | The outcome; final |

The loop is short: ask `state` for the next step, do it, append the event, apply
the event. An event is applied only once it is durable, so memory never gets
ahead of the disk.

Tool results return to the model in the order the calls were made, however
long each one took. Otherwise the conversation would depend on timing.

## Providers

The conversation model is neutral: text, tool calls, tool results, and
`Opaque` blocks. Opaque blocks hold things only the provider understands, such
as Claude's signed reasoning, which must be returned unchanged. History only
ever grows, which that check and prompt caching both rely on.

A provider makes one attempt per call and says whether a failure is worth
retrying. The runtime owns retries, so the SDK's own are switched off.

## Cost

Costs are integers, in billionths of a dollar, so totals are exact. Prices are
applied when a reply arrives and stored with it; later price changes do not
alter old runs. If a price is unknown the cost is `None`, never zero, and a
cost budget is refused outright.

## Tracing

| Span | Fields |
|---|---|
| `run` | `model` |
| `model_call` | `turn`; its event has tokens, cost, attempts, time |
| `tool_call` | `tool`, `id`; its event has size, time, whether it failed |

Any `tracing` subscriber works, including OpenTelemetry exporters. Prompts and
tool outputs appear only at `DEBUG`, except that the final answer is logged at
`INFO` when a run ends.

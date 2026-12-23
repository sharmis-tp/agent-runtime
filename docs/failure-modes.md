# Failure modes

## Two kinds of ending

- `Ok(Report)`: the run is over. Its outcome is `Completed` or `Stopped`, and
  running it again returns the same report without doing anything.
- `Err(Error)`: the run could not go on, for example because of a bad API key
  or a full disk. Fix the cause and run it again to continue.

## What happens when…

| Event | Behaviour |
|---|---|
| Crash before a model reply is stored | The request is sent again. The lost reply may have been billed, and is not counted |
| Crash while a tool runs | `repeatable` tools run again. Others are reported to the model as "may or may not have taken effect" |
| Crash while writing the journal | The unfinished last line is removed on open |
| Damage inside the journal | Opening fails if a line cannot be parsed. Changed content is caught by `replay` if it affects a later request |
| Two processes resume one run | The second gets an error; the file is locked |
| Resumed with a different agent, input or tools | Refused |
| Tool error, panic, timeout, bad arguments, unknown tool | The model is told and carries on |
| Rate limit, overload, network failure | Retried, then `Err` |
| Reply cut off at `max_tokens` | Stopped. Its tool calls are not run, as they may be incomplete |
| Model declines | Stopped with `Refusal` |
| Run deadline passes | Stopped with `Timeout`. Running tools are cancelled |

## Limits of the guarantees

- **At most once, not exactly once.** Without the tool's cooperation nobody can
  tell whether an interrupted call took effect. If a tool accepts an
  idempotency key, use one and mark it `repeatable`.
- A crash just before a tool starts looks like one just after, so the model is
  sometimes told about a call that never ran.
- Cancelling works at `.await` points. A tool that blocks its thread cannot be
  timed out; use `spawn_blocking`, and note that such work continues in the
  background.
- Budgets are checked between model calls, so the last call can exceed them.
- `run_timeout` starts again when a run is resumed.
- Refusals are final. Claude's server-side model fallback is not enabled.

## How this is tested

One test crashes a run after every possible number of stored events, crashes
it again during recovery, and counts the side effects the outside world saw.
Another cuts a journal file at positions throughout and resumes from each.
Timeouts and backoff are tested on a simulated clock.

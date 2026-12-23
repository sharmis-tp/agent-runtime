# 2. Interrupted tools are reported, not repeated

**Context.** If the process dies while a tool runs, nobody knows whether it took
effect. Repeating a search is harmless; repeating a payment is not.

**Decision.** The start of every call is made durable before it runs. On resume,
a call with a start but no result is handled by the tool's policy. By default
the model is told that the outcome is unknown and should be checked. Tools
marked `repeatable` run again.

**Alternatives.**

- *Always repeat.* What most agent loops do by accident. It duplicates side
  effects.
- *Stop and wait for a person.* Safest, but strands every interrupted run. A
  tool can still ask for approval itself.

**Consequences.** The safe behaviour is the default, and forgetting to mark a
harmless tool costs only an extra turn. It relies on the model responding
sensibly to the message, which has not been measured with a real model.

Each round of tool calls costs one extra `fsync`, about 1 ms.

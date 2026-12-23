# 3. Use the official SDK, own the retries

**Context.** The runtime needs to call Claude. It could send HTTP requests itself
or use Anthropic's Rust SDK, which is in beta.

**Decision.** Use the SDK, behind an optional feature. Disable its retries.

**Why the SDK.** It handles credentials, streaming and error classification, and
keeps up with the API. Its beta status is contained: only `src/claude.rs`
refers to it, and nothing from it appears in the core types.

**Why not its retries.** Two layers of retries multiply: 3 attempts inside 5 is
15 calls. Retrying in one place also lets attempts be counted, traced and
bounded by the run's deadline, and frees the concurrency slot while waiting.

**Consequences.** The minimum Rust version follows the SDK's, even without the
feature. Breaking changes in the SDK need work here before upgrading.

# Evaluation

```rust
let mut suite = Suite::new(agent, vec![
    Case::contains("capital", "Capital of France?", "Paris"),
    Case::check("cheap", "Summarise this", |r| {
        if r.usage.total() < 5_000 { Ok(()) } else { Err("too many tokens".into()) }
    }),
]);
suite.trials = 40;
suite.journals = Some("evals/2026-12-23".into());
let report = suite.run(&runtime).await?;
println!("{}", report.to_markdown());
```

Implement `Grader` for anything more, such as asking another model to judge.

**Several trials.** Models are random. One pass says little, so every case runs
several times and is reported with a 95% Wilson interval.

**Errors are not failures.** A trial that could not run, or a grader that
panicked, says nothing about the agent. It is shown but left out of the rate.

**Regressions need evidence.** `regressions` reports a case only if its interval
lies entirely below the baseline's. This avoids false alarms but misses small
drops: with 20 trials, 19 → 16 passes is not reported and 19 → 8 is. Add trials
to see finer differences.

**Interruptions are cheap.** With `journals` set, finished runs are read back,
not paid for again. Use a new directory for each version of an agent; reusing
one is refused, and shows up as errors.

`EvalReport` serialises to JSON, so a baseline can be kept in version control.

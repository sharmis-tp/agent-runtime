//! Crashes, resumption, replay and journal files.
#![allow(missing_docs)]

use agent_runtime::*;
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::Write,
    sync::{Arc, Mutex},
};

type Effects = Arc<Mutex<BTreeMap<String, u32>>>;

/// Three rounds of two calls each: one safe to repeat, one not.
fn model() -> MockProvider {
    MockProvider::new(|r| {
        let round = r.messages.len() / 2;
        Ok(if round < 3 {
            let call = |kind: &str| json!({ "key": format!("{kind}{round}") });
            Response::tools([("r", "read", call("read")), ("p", "pay", call("pay"))])
        } else {
            Response::text("done")
        }
        .with_usage(100, 10))
    })
}

fn runtime(effects: &Effects) -> Runtime {
    #[derive(serde::Deserialize)]
    struct In {
        key: String,
    }
    let act = |effects: &Effects| {
        let e = effects.clone();
        move |i: In| {
            let e = e.clone();
            async move {
                tokio::task::yield_now().await;
                *e.lock().unwrap().entry(i.key.clone()).or_default() += 1;
                Ok(i.key)
            }
        }
    };
    let schema = json!({"type": "object"});
    let read = FnTool::new("read", "", schema.clone(), act(effects)).repeatable();
    let pay = FnTool::new("pay", "", schema, act(effects));
    Runtime::new(model()).tools(Toolbox::new().with(read).with(pay))
}

fn agent() -> Agent {
    Agent::new("mock", "")
}

/// Crashes after every possible number of stored events, and again while
/// recovering, then checks what the outside world saw.
#[tokio::test]
async fn a_crash_at_any_point_neither_repeats_nor_hides_side_effects() {
    let effects = Effects::default();
    let j = MemoryJournal::new();
    let clean = runtime(&effects)
        .run(&agent(), "go", j.clone())
        .await
        .unwrap();
    let total = j.records().len();
    assert_eq!(total, 1 + 4 + 3 * 3 + 1);

    for first in 0..total {
        for second in 0..4 {
            let effects = Effects::default();
            let rt = runtime(&effects);
            let j = MemoryJournal::new();
            for room in [first, second] {
                j.fail_after(Some(room));
                let _ = rt.run(&agent(), "go", j.clone()).await;
            }
            j.fail_after(None);
            let report = rt.run(&agent(), "go", j.clone()).await.unwrap();
            let what = format!("crashes after {first} and {second} more events");

            assert_eq!(report.answer(), Some("done"), "{what}");
            assert_eq!(
                (report.turns, report.usage),
                (clean.turns, clean.usage),
                "{what}"
            );
            assert_eq!(
                replay(&j.records()).unwrap(),
                Some(report.clone()),
                "{what}"
            );

            let results: Vec<_> = (report.messages.iter().flat_map(|m| &m.content))
                .filter_map(|b| match b {
                    Block::ToolResult {
                        content, is_error, ..
                    } => Some((content, *is_error)),
                    _ => None,
                })
                .collect();
            let effects = effects.lock().unwrap();
            for round in 0..3 {
                let read = effects.get(&format!("read{round}")).copied();
                assert!(
                    read >= Some(1),
                    "{what}: a repeatable call was not completed"
                );
                assert_eq!(
                    results[round * 2],
                    (&format!("read{round}"), false),
                    "{what}"
                );

                let paid = effects.get(&format!("pay{round}")).copied().unwrap_or(0);
                let (text, is_error) = results[round * 2 + 1];
                assert!(paid <= 1, "{what}: paid {paid} times");
                if is_error {
                    assert!(text.contains("may or may not"), "{what}: {text}");
                } else {
                    assert_eq!((paid, text), (1, &format!("pay{round}")), "{what}");
                }
            }
        }
    }
}

#[tokio::test]
async fn a_finished_run_is_returned_without_doing_anything() {
    let effects = Effects::default();
    let j = MemoryJournal::new();
    let a = runtime(&effects)
        .run(&agent(), "go", j.clone())
        .await
        .unwrap();
    let events = j.records().len();
    let offline = Runtime::new(MockProvider::new(|_| panic!("called the model")));
    let b = offline.run(&agent(), "go", j.clone()).await.unwrap();
    assert_eq!((a, events), (b, j.records().len()));
}

#[tokio::test]
async fn a_journal_cannot_be_continued_as_a_different_run() {
    let rt = runtime(&Effects::default());
    let j = MemoryJournal::new();
    j.fail_after(Some(3));
    let _ = rt.run(&agent(), "go", j.clone()).await;
    j.fail_after(None);
    let mut other = agent();
    other.system = "changed".into();
    let e = rt.run(&other, "go", j.clone()).await;
    assert!(matches!(e, Err(Error::Mismatch("agent"))));
    let e = rt.run(&agent(), "stop", j.clone()).await;
    assert!(matches!(e, Err(Error::Mismatch("input"))));
    let e = Runtime::new(model()).run(&agent(), "go", j).await;
    assert!(matches!(e, Err(Error::Mismatch("set of tools"))));
}

#[tokio::test]
async fn replay_pinpoints_tampering() {
    let j = MemoryJournal::new();
    let rt = runtime(&Effects::default());
    rt.run(&agent(), "go", j.clone()).await.unwrap();
    let good = j.records();

    let mut bad = good.clone();
    let Event::ToolFinished { output, .. } = &mut bad[3].event else {
        panic!("unexpected event order")
    };
    output.content.push('!');
    // Both results arrive before the next request, which is event 6.
    let d = replay(&bad).unwrap_err();
    assert_eq!(d.event, 6);
    assert!(d.detail.contains("request changed"), "{d}");

    let mut bad = good.clone();
    bad.remove(2);
    assert_eq!(replay(&bad).unwrap_err().event, 3);
    let last = good.len() - 1;
    assert_eq!(replay(&good[..last]).unwrap(), None);
}

/// A run recorded by version 0.1.0. If this fails, a change to the runtime
/// alters what existing journals mean: bump the format version.
#[test]
fn recorded_runs_still_replay() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/v1.jsonl");
    let records = FileJournal::read(path).unwrap();
    let r = replay(&records).unwrap().unwrap();
    assert_eq!(r.answer(), Some("done"));
    assert_eq!((r.turns, r.tool_calls, r.usage.total()), (4, 6, 440));
}

#[tokio::test]
async fn a_file_cut_at_any_byte_can_be_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.jsonl");
    let effects = Effects::default();
    let rt = runtime(&effects);
    let j = FileJournal::open(&path).unwrap();
    assert_eq!(
        FileJournal::open(&path).err().map(|e| e.kind()),
        Some(std::io::ErrorKind::WouldBlock),
        "a journal in use must be locked"
    );
    rt.run(&agent(), "go", j).await.unwrap();
    let full = std::fs::read(&path).unwrap();
    for cut in (0..full.len()).step_by(7).chain([full.len()]) {
        std::fs::write(&path, &full[..cut]).unwrap();
        let j = FileJournal::open(&path).unwrap();
        let r = rt.run(&agent(), "go", j).await.unwrap();
        assert_eq!(r.answer(), Some("done"), "cut at {cut}");
        let records = FileJournal::read(&path).unwrap();
        assert_eq!(replay(&records).unwrap(), Some(r), "cut at {cut}");
    }
}

#[test]
fn a_damaged_line_is_an_error_not_a_shorter_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.jsonl");
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(b"{\"at\":1,\"event\":\"tools_started\",\"calls\":[]}\nnot json\n")
        .unwrap();
    let e = FileJournal::open(&path).err().unwrap();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
    assert!(e.to_string().contains("line 2"), "{e}");
}

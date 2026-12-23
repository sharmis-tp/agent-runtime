//! The Claude provider against the SDK's mock transport. Nothing is sent.
#![allow(missing_docs)]

use agent_runtime::{claude::Claude, *};
use anthropic::{transport::mock::MockHttpClient, Client};
use serde_json::{json, Value};

fn client(mock: &MockHttpClient) -> Claude {
    let c = Client::builder().api_key("test").http_client(mock.clone());
    Claude::new(c.build().unwrap())
}

/// Queues a streamed reply made of complete content blocks.
fn push(mock: &MockHttpClient, blocks: &[Value], stop: &str) {
    let mut ev = vec![json!({"type": "message_start", "message": {
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-6",
        "content": [], "stop_reason": null, "stop_sequence": null, "stop_details": null,
        "container": null,
        "usage": {"input_tokens": 50, "output_tokens": 1, "cache_read_input_tokens": 1000,
                  "cache_creation_input_tokens": 200}
    }})];
    for (i, b) in blocks.iter().enumerate() {
        let (start, deltas) = match b["type"].as_str().unwrap() {
            "text" => (
                json!({"type": "text", "text": "", "citations": null}),
                vec![json!({"type": "text_delta", "text": b["text"]})],
            ),
            "thinking" => (
                json!({"type": "thinking", "thinking": "", "signature": ""}),
                vec![json!({"type": "signature_delta", "signature": b["signature"]})],
            ),
            _ => (
                json!({"type": "tool_use", "id": b["id"], "name": b["name"], "input": {}}),
                vec![json!({"type": "input_json_delta", "partial_json": b["input"].to_string()})],
            ),
        };
        ev.push(json!({"type": "content_block_start", "index": i, "content_block": start}));
        for d in deltas {
            ev.push(json!({"type": "content_block_delta", "index": i, "delta": d}));
        }
        ev.push(json!({"type": "content_block_stop", "index": i}));
    }
    ev.push(json!({"type": "message_delta",
        "delta": {"stop_reason": stop, "stop_sequence": null, "stop_details": null, "container": null},
        "usage": {"output_tokens": 30}}));
    ev.push(json!({"type": "message_stop"}));
    let named = |e: Value| (e["type"].as_str().unwrap().to_owned(), e);
    mock.push_events(ev.into_iter().map(named));
}

#[tokio::test]
async fn a_tool_loop_sends_reasoning_back_unchanged_and_counts_every_token() {
    let mock = MockHttpClient::new();
    let input = json!({"zeta": 1, "alpha": "two"});
    push(
        &mock,
        &[
            json!({"type": "thinking", "signature": "sig-abc"}),
            json!({"type": "tool_use", "id": "toolu_1", "name": "look", "input": input}),
        ],
        "tool_use",
    );
    push(
        &mock,
        &[json!({"type": "text", "text": "All done."})],
        "end_turn",
    );

    let look = FnTool::new(
        "look",
        "Look around",
        json!({"type": "object"}),
        |_: Value| async { Ok("a door".into()) },
    );
    let mut agent = Agent::new("claude-opus-5-6", "Explore.");
    agent.effort = Some("high".into());
    let rt = Runtime::new(client(&mock)).tools(Toolbox::new().with(look));
    let journal = MemoryJournal::new();
    let r = rt.run(&agent, "Start", journal.clone()).await.unwrap();

    assert_eq!(r.answer(), Some("All done."));
    let twice = |n: u64| n * 2;
    assert_eq!(
        r.usage,
        Usage {
            input: twice(50),
            output: twice(30),
            cache_read: twice(1000),
            cache_write: twice(200)
        }
    );
    // 100 × $4 + 60 × $20 + 2000 × $0.20 + 400 × $5, per million.
    assert_eq!(r.cost, Some(Cost::from_usd(0.004)));
    assert_eq!(replay(&journal.records()).unwrap(), Some(r));

    let sent: Vec<_> = mock.requests().iter().map(|r| r.json()).collect();
    assert_eq!(sent.len(), 2);
    let first = &sent[0];
    assert_eq!(first["model"], "claude-opus-5-6");
    assert_eq!(first["output_config"]["effort"], "high");
    assert_eq!(first["cache_control"]["type"], "ephemeral");
    assert_eq!(first["tools"][0]["name"], "look");
    let m = &sent[1]["messages"];
    assert_eq!(m[0], first["messages"][0], "history must only grow");
    assert_eq!(
        m[1]["content"][0],
        json!({"type": "thinking", "thinking": "", "signature": "sig-abc"})
    );
    assert_eq!(
        m[1]["content"][1]["input"].to_string(),
        input.to_string(),
        "key order"
    );
    assert_eq!(m[2]["content"][0]["type"], "tool_result");
    assert_eq!(m[2]["content"][0]["tool_use_id"], "toolu_1");
}

#[tokio::test]
async fn failures_are_classified_and_the_sdk_does_not_retry_on_its_own() {
    let request = Request {
        model: "claude-opus-5-6".into(),
        system: String::new(),
        max_tokens: 100,
        effort: None,
        tools: vec![],
        messages: vec![Message::user("hi")],
    };
    let body = r#"{"type":"error","error":{"type":"x","message":"nope"}}"#;
    for (status, retryable) in [
        (429, true),
        (529, true),
        (500, true),
        (400, false),
        (401, false),
    ] {
        let mock = MockHttpClient::new();
        mock.push_json(status, body);
        let e = client(&mock).complete(&request).await.unwrap_err();
        assert_eq!(e.retryable, retryable, "{status}: {e}");
        assert_eq!(mock.requests().len(), 1, "{status}");
    }
    let mock = MockHttpClient::new();
    push(&mock, &[], "refusal");
    let r = client(&mock).complete(&request).await.unwrap();
    assert_eq!(r.stop, StopReason::Refusal);
}

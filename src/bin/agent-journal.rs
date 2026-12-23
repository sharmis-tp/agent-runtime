//! Inspects run journals: `agent-journal show|verify <file>...`

use agent_runtime::{replay, Event, FileJournal, Record};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (show, files) = match args.split_first() {
        Some((c, files)) if c == "show" && !files.is_empty() => (true, files),
        Some((c, files)) if c == "verify" && !files.is_empty() => (false, files),
        _ => {
            eprintln!("usage: agent-journal show <file>...    print a timeline");
            eprintln!("       agent-journal verify <file>...  replay and check every decision");
            return ExitCode::from(2);
        }
    };
    let mut ok = true;
    for f in files {
        let records = match FileJournal::read(f) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("{f}: {e}");
                ok = false;
                continue;
            }
        };
        if show {
            timeline(&records);
        }
        match replay(&records) {
            Ok(Some(r)) => println!(
                "{f}: ok, {} turns, {} tool calls, {} tokens, cost {}",
                r.turns,
                r.tool_calls,
                r.usage.total(),
                r.cost.map_or("unknown".into(), |c| c.to_string())
            ),
            Ok(None) => println!("{f}: ok, unfinished"),
            Err(d) => {
                println!("{f}: DIVERGED at {d}");
                ok = false;
            }
        }
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn timeline(records: &[Record]) {
    let start = records.first().map_or(0, |r| r.at);
    for r in records {
        let what = match &r.event {
            Event::Started { agent, input, .. } => {
                format!("start    {}: {}", agent.model, brief(input))
            }
            Event::ModelReplied {
                response,
                cost,
                attempts,
                ms,
                ..
            } => {
                let u = response.usage;
                let cost = cost.map_or(String::new(), |c| format!(", {c}"));
                format!(
                    "model    {:?}, {} in / {} out{cost}, {ms} ms, {attempts} attempt(s)",
                    response.stop,
                    u.total() - u.output,
                    u.output
                )
            }
            Event::ToolsStarted { calls } => format!("tools    start {calls:?}"),
            Event::ToolFinished { call, output, ms } => {
                let mark = if output.is_error { "error" } else { "ok" };
                format!("tool {call}   {mark}, {ms} ms: {}", brief(&output.content))
            }
            Event::Finished { outcome } => format!("finish   {}", brief(&format!("{outcome:?}"))),
        };
        println!("{:>9.3}s  {what}", r.at.saturating_sub(start) as f64 / 1e3);
    }
}

fn brief(s: &str) -> String {
    let line = s.replace('\n', " ");
    let mut short: String = line.chars().take(80).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    short
}

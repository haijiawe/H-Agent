//! `agent_loop_tools` 与 `team_dispatch_four` 两项基准的脚本化负载。
//!
//! 每个阶段使用全新的日志目录与 runner，只计循环本身的投影、调度与追加成本；
//! 不依赖真实模型或网络。
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use h_agent_core::{Event, EventType};
use h_agent_llm::{Delta, Provider, Request, Stream, ToolCall, ToolCallDelta, ToolSpec};
use h_agent_session::{Options as StoreOptions, Store};

use crate::metrics::PHASES;
use crate::stats::{self, Stat};

pub const LOOP_STEPS: usize = 8;
pub const LOOP_TOOLS: usize = 4;
pub const TEAM_WORKERS: usize = 4;
const TOOL_NAMES: [&str; LOOP_TOOLS] = ["read", "grep", "glob", "list"];

fn temp_seq(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "agent-bench-{tag}-{}-{nanos}-{n}",
        std::process::id()
    ))
}

struct ToolHeavyProvider {
    remaining: AtomicUsize,
    turns: AtomicUsize,
}

impl ToolHeavyProvider {
    fn new() -> Self {
        Self {
            remaining: AtomicUsize::new(LOOP_STEPS),
            turns: AtomicUsize::new(0),
        }
    }

    fn turns(&self) -> usize {
        self.turns.load(Ordering::SeqCst)
    }
}

struct Deltas(VecDeque<Delta>);

impl Stream for Deltas {
    fn recv(&mut self) -> h_agent_core::Result<Option<Delta>> {
        Ok(self.0.pop_front())
    }

    fn close(&mut self) {}
}

impl Provider for ToolHeavyProvider {
    fn stream(&self, _request: &Request) -> h_agent_core::Result<Box<dyn Stream>> {
        let turn = self.turns.fetch_add(1, Ordering::SeqCst);
        let left = self.remaining.fetch_sub(1, Ordering::SeqCst);
        if left == 0 {
            return Ok(Box::new(Deltas(VecDeque::from(vec![
                Delta {
                    text: "done".into(),
                    ..Default::default()
                },
                Delta {
                    stop_reason: Some("stop".into()),
                    ..Default::default()
                },
            ]))));
        }
        let mut deltas: Vec<Delta> = (0..LOOP_TOOLS)
            .map(|index| Delta {
                tool_call: Some(ToolCallDelta {
                    index,
                    id: format!("call-{turn}-{index}"),
                    name: TOOL_NAMES[index].to_string(),
                    args_fragment: "{}".into(),
                }),
                ..Default::default()
            })
            .collect();
        deltas.push(Delta {
            stop_reason: Some("tool_calls".into()),
            ..Default::default()
        });
        Ok(Box::new(Deltas(VecDeque::from(deltas))))
    }
}

struct ParallelTools;

impl h_agent_agent::ToolRunner for ParallelTools {
    fn specs(&self) -> Vec<ToolSpec> {
        TOOL_NAMES
            .iter()
            .map(|name| ToolSpec::of(*name, format!("{name} tool")))
            .collect()
    }

    fn parallel_safe(&self, name: &str) -> bool {
        TOOL_NAMES.contains(&name)
    }

    fn run(&self, call: ToolCall) -> h_agent_core::Result<h_agent_agent::ToolResult> {
        Ok(h_agent_agent::ToolResult {
            output: format!("{}:{}", call.name, call.id),
            ..Default::default()
        })
    }
}

pub fn agent_loop_tools() -> Result<Stat, String> {
    let mut samples = Vec::with_capacity(PHASES);
    for phase in 0..PHASES {
        let dir = temp_seq("loop-tools");
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("bench: create {}: {e}", dir.display()))?;
        let log = dir.join("h-agent.jsonl");
        let elapsed_ms = stats::measure_phase(|| {
            let store = Store::open(
                &log,
                StoreOptions {
                    no_fsync: true,
                    ..Default::default()
                },
            )
            .map_err(|e| format!("bench: open loop log: {e}"))?;
            let provider = Arc::new(ToolHeavyProvider::new());
            let mut opt = h_agent_agent::Options::new(
                provider.clone(),
                Arc::new(store),
                "bench-model",
                format!("bench-loop-{phase}"),
                "/work/bench",
            );
            opt.tools = Some(Arc::new(ParallelTools));
            opt.max_parallel = LOOP_TOOLS;
            let agent =
                h_agent_agent::Agent::new(opt).map_err(|e| format!("bench: new agent: {e}"))?;
            let (_, error) = agent.run("run the tools");
            if let Some(error) = error {
                return Err(format!("bench: agent turn failed: {error}"));
            }
            if provider.turns() != LOOP_STEPS + 1 {
                return Err(format!(
                    "bench: expected {} model steps, saw {}",
                    LOOP_STEPS + 1,
                    provider.turns()
                ));
            }
            let replay = Store::open(
                &log,
                StoreOptions {
                    no_fsync: true,
                    ..Default::default()
                },
            )
            .map_err(|e| format!("bench: reopen loop log: {e}"))?;
            let mut tool_results = 0usize;
            replay
                .read_from(0, |event: &Event| {
                    if event.typ == EventType::TOOL_RESULT.0 {
                        tool_results += 1;
                    }
                    Ok(())
                })
                .map_err(|e| format!("bench: read loop log: {e}"))?;
            if tool_results != LOOP_STEPS * LOOP_TOOLS {
                return Err(format!(
                    "bench: expected {} tool results, saw {tool_results}",
                    LOOP_STEPS * LOOP_TOOLS
                ));
            }
            Ok(())
        })?;
        samples.push(elapsed_ms);
        let _ = std::fs::remove_dir_all(&dir);
    }
    Ok(stats::make_stat(&samples, "ms/turn"))
}

fn run_team_once(root: &Path) -> Result<(), String> {
    let board = h_agent_team::Board::open(root).map_err(|e| format!("bench: open board: {e}"))?;
    let mut plan = h_agent_team::Plan::new(root).max_parallel(TEAM_WORKERS);
    for index in 0..TEAM_WORKERS {
        plan = plan.member(format!("worker-{index}"), format!("do part {index}"));
    }
    let runner = h_agent_team::RecordingRunner::succeeding();
    let report = h_agent_team::run::run(&plan, &board, &runner);
    if report.workers.len() != TEAM_WORKERS {
        return Err(format!(
            "bench: expected {} worker reports, saw {}",
            TEAM_WORKERS,
            report.workers.len()
        ));
    }
    if report.workers.iter().any(|worker| !worker.ok) {
        return Err("bench: a worker failed in the team dispatch".to_string());
    }
    Ok(())
}

pub fn team_dispatch_four() -> Result<Stat, String> {
    let mut samples = Vec::with_capacity(PHASES);
    for _ in 0..PHASES {
        let root = temp_seq("team-dispatch");
        std::fs::create_dir_all(&root)
            .map_err(|e| format!("bench: create {}: {e}", root.display()))?;
        let elapsed_ms = stats::measure_phase(|| run_team_once(&root))?;
        samples.push(elapsed_ms);
        let _ = std::fs::remove_dir_all(&root);
    }
    Ok(stats::make_stat(&samples, "ms/dispatch"))
}

pub fn smoke_loop_and_team() -> Result<(), String> {
    let dir = temp_seq("smoke-loop");
    std::fs::create_dir_all(&dir).map_err(|e| format!("bench: create {}: {e}", dir.display()))?;
    let store = Store::open(
        dir.join("a.jsonl"),
        StoreOptions {
            no_fsync: true,
            ..Default::default()
        },
    )
    .map_err(|e| format!("bench: open: {e}"))?;
    let provider = Arc::new(ToolHeavyProvider::new());
    let mut opt = h_agent_agent::Options::new(
        provider.clone(),
        Arc::new(store),
        "bench-model",
        "bench-smoke",
        "/work/bench",
    );
    opt.tools = Some(Arc::new(ParallelTools));
    let agent = h_agent_agent::Agent::new(opt).map_err(|e| format!("bench: new: {e}"))?;
    let (_, error) = agent.run("go");
    let _ = std::fs::remove_dir_all(&dir);
    if let Some(error) = error {
        return Err(format!("bench: smoke loop failed: {error}"));
    }
    let team_root = temp_seq("smoke-team");
    std::fs::create_dir_all(&team_root)
        .map_err(|e| format!("bench: create {}: {e}", team_root.display()))?;
    let result = run_team_once(&team_root);
    let _ = std::fs::remove_dir_all(&team_root);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scripted_workload_completes() {
        smoke_loop_and_team().unwrap();
    }

    #[test]
    fn the_team_benchmark_reports_milliseconds_per_dispatch() {
        let stat = team_dispatch_four().unwrap();
        // summarize() may drop fast outliers from the 20 phases, so the kept
        // sample count can be lower than PHASES while still valid.
        assert!(
            (2..=PHASES).contains(&stat.samples),
            "samples={}",
            stat.samples
        );
        assert!(stat.value > 0.0);
    }
}

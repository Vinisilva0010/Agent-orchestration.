//! The engine's own tools. Their names and approval rules must match the
//! catalog in the protocol crate, which the server uses to check what an
//! administrator gives each agent; a test below keeps the two equal.

use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use schemars::JsonSchema;
use serde::Deserialize;

use crate::tools::{Tool, TypedTool};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ArchiveArgs {
    #[serde(default = "latest_report")]
    report_id: String,
}

fn latest_report() -> String {
    "latest".to_string()
}

/// Every built-in tool. `run_python` is included only when the engine has a
/// sandbox (the tool is made per task, for the task's own folder).
pub fn builtin_tools(run_python: Option<Arc<dyn Tool>>) -> Vec<Arc<dyn Tool>> {
    let get_time = TypedTool::new(
        "get_time",
        "Returns the current Unix time.",
        |_: NoArgs| async {
            let seconds = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| "clock error".to_string())?
                .as_secs();
            Ok(format!("unix time {seconds}"))
        },
    );
    let archive = TypedTool::new(
        "archive_report",
        "Archives a report. This cannot be undone.",
        |args: ArchiveArgs| async move {
            Ok(format!(
                "report {} archived (demo tool: nothing was changed)",
                args.report_id
            ))
        },
    )
    .mark_irreversible();
    let mut tools: Vec<Arc<dyn Tool>> = vec![Arc::new(get_time)];
    tools.extend(run_python);
    tools.push(Arc::new(archive));
    tools
}

#[cfg(test)]
mod tests {
    use protocol::catalog::TOOL_CATALOG;
    use secrecy::SecretString;

    use super::*;
    use crate::sandbox::{SandboxClient, run_python_tool};

    #[test]
    fn the_engine_tools_are_exactly_the_catalog() {
        let sandbox =
            SandboxClient::new("http://127.0.0.1:1", SecretString::from("x".repeat(32))).unwrap();
        let tools = builtin_tools(Some(run_python_tool(Arc::new(sandbox), "t".to_string())));
        let names: Vec<&str> = tools.iter().map(|tool| tool.name()).collect();
        let catalog: Vec<&str> = TOOL_CATALOG.iter().map(|tool| tool.name).collect();
        assert_eq!(names, catalog);
        for (tool, info) in tools.iter().zip(TOOL_CATALOG) {
            assert_eq!(tool.irreversible(), info.irreversible, "{}", info.name);
            assert_eq!(
                tool.name() == "run_python",
                info.needs_sandbox,
                "{}",
                info.name
            );
        }
    }

    #[test]
    fn without_a_sandbox_there_is_no_run_python() {
        let tools = builtin_tools(None);
        assert!(tools.iter().all(|tool| tool.name() != "run_python"));
    }
}

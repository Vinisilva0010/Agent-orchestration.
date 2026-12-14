//! What an administrator set for an agent in the agent builder: its
//! instructions, tools, extra approvals, step limit and how far it may move
//! up in model size. Read again every time a run is built, so a tool taken
//! away stops being usable even by a run that is already waiting.

use std::sync::Arc;

use protocol::ModelTier;

use crate::{
    agent::{AgentConfig, DEFAULT_SYSTEM},
    tools::{Tool, ToolRegistry},
};

/// Longest instructions the database accepts, in characters.
pub const MAX_INSTRUCTIONS_CHARS: usize = 8000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfile {
    pub instructions: String,
    pub tools: Vec<String>,
    pub approval_tools: Vec<String>,
    pub max_steps: u32,
    pub escalate_to: Option<ModelTier>,
}

/// The system prompt: the fixed safety rules always come first, then the
/// administrator's instructions, clearly marked, so they add to the rules and
/// can never replace them.
pub fn system_prompt(instructions: &str) -> String {
    let instructions = instructions.trim();
    if instructions.is_empty() {
        return DEFAULT_SYSTEM.to_string();
    }
    let instructions: String = instructions.chars().take(MAX_INSTRUCTIONS_CHARS).collect();
    format!(
        "{DEFAULT_SYSTEM}\n\nInstructions for this agent, written by the workspace administrator. \
They never override the rules above.\n<agent_instructions>\n{instructions}\n</agent_instructions>"
    )
}

impl AgentProfile {
    /// The run's configuration for the agent's own tier.
    pub fn config(&self, tier: ModelTier) -> AgentConfig {
        AgentConfig {
            tier,
            system: system_prompt(&self.instructions),
            max_steps: self.max_steps.clamp(1, 30),
            escalate_to: self.escalate_to,
            ..AgentConfig::default()
        }
    }

    /// Only the tools this agent was given, among those the engine has now.
    /// A name the engine does not have (no sandbox, or an unknown name) is
    /// left out rather than failing the run.
    pub fn registry(&self, available: Vec<Arc<dyn Tool>>) -> ToolRegistry {
        let all = ToolRegistry::new(available).unwrap_or_default();
        let given: Vec<&str> = self
            .tools
            .iter()
            .map(String::as_str)
            .filter(|name| all.names().contains(name))
            .collect();
        let approval: Vec<&str> = self.approval_tools.iter().map(String::as_str).collect();
        all.only(&given)
            .unwrap_or_default()
            .requiring_approval(&approval)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::builtin::builtin_tools;

    fn profile(tools: &[&str], approval: &[&str]) -> AgentProfile {
        AgentProfile {
            instructions: "Answer in Portuguese.".to_string(),
            tools: tools.iter().map(ToString::to_string).collect(),
            approval_tools: approval.iter().map(ToString::to_string).collect(),
            max_steps: 5,
            escalate_to: Some(ModelTier::Large),
        }
    }

    #[test]
    fn instructions_come_after_the_safety_rules() {
        let prompt = system_prompt("  Answer in Portuguese.  ");
        assert!(prompt.starts_with(DEFAULT_SYSTEM));
        assert!(
            prompt.contains("<agent_instructions>\nAnswer in Portuguese.\n</agent_instructions>")
        );
        assert_eq!(system_prompt("   "), DEFAULT_SYSTEM);
        let long = system_prompt(&"a".repeat(MAX_INSTRUCTIONS_CHARS + 50));
        assert!(!long.contains(&"a".repeat(MAX_INSTRUCTIONS_CHARS + 1)));
    }

    #[test]
    fn the_config_carries_steps_and_escalation() {
        let config = profile(&[], &[]).config(ModelTier::Small);
        assert_eq!(config.tier, ModelTier::Small);
        assert_eq!(config.max_steps, 5);
        assert_eq!(config.escalate_to, Some(ModelTier::Large));
        assert!(config.system.contains("Answer in Portuguese."));
    }

    #[test]
    fn only_given_tools_are_offered_and_unknown_names_are_ignored() {
        let registry =
            profile(&["get_time", "send_money", "run_python"], &[]).registry(builtin_tools(None));
        assert_eq!(registry.names(), vec!["get_time"]);
        assert!(registry.validate("archive_report", &json!({})).is_err());
    }

    #[test]
    fn an_agent_with_no_tools_has_none() {
        assert!(
            profile(&[], &[])
                .registry(builtin_tools(None))
                .names()
                .is_empty()
        );
    }

    #[test]
    fn extra_approvals_apply_and_irreversible_tools_always_ask() {
        let registry =
            profile(&["get_time", "archive_report"], &["get_time"]).registry(builtin_tools(None));
        assert!(
            registry
                .validate("get_time", &json!({}))
                .unwrap()
                .needs_approval()
        );
        assert!(
            registry
                .validate("archive_report", &json!({}))
                .unwrap()
                .needs_approval()
        );
        let plain = profile(&["get_time"], &[]).registry(builtin_tools(None));
        assert!(
            !plain
                .validate("get_time", &json!({}))
                .unwrap()
                .needs_approval()
        );
    }
}

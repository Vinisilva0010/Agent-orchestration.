//! The tools the engine can give an agent.
//!
//! The server accepts only these names when an administrator builds an agent,
//! and the engine checks in its tests that its own tools match this list
//! exactly, name and approval rule, so the two never drift apart.

/// One tool of the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolInfo {
    pub name: &'static str,
    /// Every call waits for a person's approval, whatever the agent says.
    pub irreversible: bool,
    /// Works only when the engine is connected to the sandbox service.
    pub needs_sandbox: bool,
}

/// Every tool, in the order the interface lists them.
pub const TOOL_CATALOG: &[ToolInfo] = &[
    ToolInfo {
        name: "get_time",
        irreversible: false,
        needs_sandbox: false,
    },
    ToolInfo {
        name: "run_python",
        irreversible: false,
        needs_sandbox: true,
    },
    ToolInfo {
        name: "archive_report",
        irreversible: true,
        needs_sandbox: false,
    },
];

/// The catalog entry for a tool name.
pub fn tool_info(name: &str) -> Option<&'static ToolInfo> {
    TOOL_CATALOG.iter().find(|tool| tool.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_match_the_database_rule() {
        for (index, tool) in TOOL_CATALOG.iter().enumerate() {
            assert!(
                TOOL_CATALOG[..index]
                    .iter()
                    .all(|other| other.name != tool.name),
                "duplicate {}",
                tool.name
            );
            let bytes = tool.name.as_bytes();
            assert!((1..=64).contains(&bytes.len()));
            assert!(bytes[0].is_ascii_lowercase());
            assert!(
                bytes
                    .iter()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
            );
        }
    }

    #[test]
    fn finds_tools_by_name() {
        assert!(tool_info("archive_report").is_some_and(|tool| tool.irreversible));
        assert!(tool_info("run_python").is_some_and(|tool| tool.needs_sandbox));
        assert_eq!(tool_info("rm_rf"), None);
    }
}

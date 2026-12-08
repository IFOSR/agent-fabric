//! One table owns the tool surface: who may call a tool, whether it writes
//! business state, and whether it invalidates an active assembly stage.
//!
//! Permission checks, runtime grants and the late-write gate all read this
//! registry. Adding a tool therefore means editing one row, not keeping three
//! hand-maintained lists in sync.

#[derive(Debug, Clone, Copy)]
pub struct ToolSpec {
    pub id: &'static str,
    /// The coordinator (main Agent) may call it directly. A tool that is not
    /// coordinator-visible must be delegated to a specialist.
    pub main: bool,
    /// Produces or mutates professional business content.
    pub business: bool,
    /// A business write that arrives after assembly started invalidates it.
    pub late_write: bool,
}

pub const TOOLS: &[ToolSpec] = &[
    // Coordination
    ToolSpec { id: "af.plan", main: true, business: false, late_write: false },
    ToolSpec { id: "af.plan_update", main: true, business: false, late_write: false },
    ToolSpec { id: "af.delegate", main: true, business: false, late_write: false },
    ToolSpec { id: "af.update_assignment", main: true, business: false, late_write: false },
    ToolSpec { id: "af.recover_execution", main: true, business: false, late_write: false },
    ToolSpec { id: "af.review_result", main: true, business: false, late_write: false },
    ToolSpec { id: "af.deliver", main: true, business: false, late_write: false },
    ToolSpec { id: "af.archive_report", main: true, business: false, late_write: false },
    ToolSpec { id: "af.apply_requirement", main: true, business: false, late_write: false },
    ToolSpec { id: "af.context_read", main: true, business: false, late_write: false },
    ToolSpec { id: "af.ask_user", main: true, business: false, late_write: false },
    ToolSpec { id: "af.progress", main: true, business: false, late_write: false },
    ToolSpec { id: "af.progress_snapshot", main: true, business: false, late_write: false },
    ToolSpec { id: "af.material_list", main: true, business: false, late_write: false },
    ToolSpec { id: "af.material_read", main: true, business: true, late_write: true },
    ToolSpec { id: "af.knowledge_read", main: true, business: false, late_write: false },
    ToolSpec { id: "af.skill_read", main: true, business: false, late_write: false },
    // Specialist business work
    ToolSpec { id: "af.web_search", main: false, business: true, late_write: true },
    ToolSpec { id: "af.web_fetch", main: false, business: true, late_write: true },
    ToolSpec { id: "af.rag_search", main: false, business: true, late_write: true },
    ToolSpec { id: "af.finding_commit", main: false, business: true, late_write: true },
    ToolSpec { id: "af.calculate", main: false, business: true, late_write: true },
    ToolSpec { id: "af.submit_result", main: false, business: true, late_write: false },
    ToolSpec { id: "af.deliver_self", main: false, business: true, late_write: false },
    ToolSpec { id: "af.table_parse", main: false, business: true, late_write: true },
    ToolSpec { id: "af.report_render", main: false, business: true, late_write: false },
];

pub fn spec(id: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|tool| tool.id == id)
}

pub fn is_main_coordination(id: &str) -> bool {
    spec(id).is_some_and(|tool| tool.main)
}

pub fn is_business_tool(id: &str) -> bool {
    spec(id).is_some_and(|tool| tool.business)
}

pub fn is_late_write_tool(id: &str) -> bool {
    spec(id).is_some_and(|tool| tool.late_write)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_invariants_hold() {
        for tool in TOOLS {
            assert!(!tool.id.is_empty());
            // A late write is by definition business content.
            if tool.late_write {
                assert!(tool.business, "{} late-writes non-business state", tool.id);
            }
        }
        // The coordinator must never produce professional content directly.
        assert!(!is_main_coordination("af.submit_result"));
        assert!(!is_main_coordination("af.calculate"));
        assert!(!is_business_tool("af.plan"));
        assert!(is_main_coordination("af.deliver"));
        assert!(is_business_tool("af.finding_commit"));
        assert!(is_late_write_tool("af.web_fetch"));
    }

    #[test]
    fn every_known_tool_has_exactly_one_row() {
        let mut ids: Vec<&str> = TOOLS.iter().map(|tool| tool.id).collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total, "duplicate tool rows");
    }
}

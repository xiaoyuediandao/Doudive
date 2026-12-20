//! One optional source catalog. No executor, file policy or control flow.
//! Unknown sites and other topics are handled by the general planner.
#[path = "briefing/evidence.rs"]
pub(in crate::orchestrator) mod evidence;
#[path = "briefing/models.rs"]
mod models;
#[path = "briefing/plan.rs"]
mod plan;
pub(in crate::orchestrator) use models::Model;
pub(in crate::orchestrator) use plan::{Source, Topic, Vendor};

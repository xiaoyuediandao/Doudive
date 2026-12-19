//! Platform-independent execution policy. There is no parser for natural
//! language, UI, clock, network or input device here. Only the host can
//! provide retained object identities and observations made after input.
#![forbid(unsafe_code)]

pub mod agenda;
mod edit;
pub use edit::{Edit, EditError, Replacement};
mod observations;
pub use observations::{Facts, PriorView};
mod program;
mod task;
pub use program::{
    Command, Control, Decision, Delivery, Fault, Kind, Observation, Plan, Program, Step,
};
pub use task::{Action, Allowance, Evidence, Proposal, Recovery, Task, Ticket};

#[cfg(test)]
mod tests;

//! Durable same-session goals: strict fold, live service, and projection.
#![forbid(unsafe_code)]

mod command;
mod control;
mod fold;
mod projection;
mod service;

pub use command::{render_goal_round_prompt, GoalCommand};
pub use fold::GoalState;
pub use projection::GoalProjection;
pub use service::GoalService;

//! Durable scheduled instructions: after/at/every/daily/weekly/cron/RRULE
//! timing, durable targets, bounded delivery history, and restart catch-up.
#![forbid(unsafe_code)]

mod control;
mod cron;
mod rrule;
mod service;
mod store;
mod timing;

pub use control::control;
pub use service::{
    Clock, DeliveryAck, ManualClock, ScheduleConfig, ScheduleDelivery, ScheduleObserver,
    ScheduleService, SystemClock,
};
pub use store::{ScheduleOpenMode, ScheduleOwner};
pub use timing::format_instant;

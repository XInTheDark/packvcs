//! Repository administration behind the native CLI (SPEC §4.2).

mod restore;
mod settings;
mod status;

pub use restore::{Restorable, restorable, restore};
pub use settings::{drop_conflicts, set_head, set_policy};
pub use status::{FileTotal, Status, status};

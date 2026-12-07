//! Niro service-node input, output and sandbox lifecycle integration.
mod binding;
pub use binding::Binding;
pub use playlet::{Outputs, Report};
#[cfg(feature = "worker")]
mod worker;
#[cfg(feature = "worker")]
pub use playlet::{CommandSpec, ImageCommand, Invocation, Workspace, constraints, policy};
#[cfg(feature = "worker")]
pub use worker::Playlet;

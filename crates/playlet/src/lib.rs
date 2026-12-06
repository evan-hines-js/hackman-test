//! The task binding and optional Niro worker for profile-approved OpenShell workloads.
mod binding;
mod task;
pub use binding::Binding;
pub use task::{Outputs, Report};
#[cfg(feature = "worker")]
mod image;
#[cfg(feature = "worker")]
pub mod policy;
#[cfg(feature = "worker")]
mod sandbox;
#[cfg(feature = "worker")]
mod worker;
#[cfg(feature = "worker")]
pub use worker::Playlet;

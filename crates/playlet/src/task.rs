use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Outputs = BTreeMap<String, String>;
#[cfg(feature = "worker")]
pub(crate) const OUTPUT_LIMIT: usize = 64 * 1024;

/// The guest's terminal report. Both variants preserve its published outputs.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Report {
    Success {
        outputs: Outputs,
    },
    Failure {
        message: String,
        #[serde(default)]
        outputs: Outputs,
    },
}

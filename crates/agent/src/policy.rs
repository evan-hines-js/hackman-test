//! Broker storage and delivery use the same validated policy model as the sandbox.
pub use playlet::policy::{Admission, Checks, Disposition, Governance, Labels};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub revision: Option<String>,
    pub governance: Governance,
}

/// The broker scopes this document before delivering it to the authenticated worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "ProfileEnvelope")]
pub struct WorkerProfile {
    worker: String,
    governance: Governance,
    admitted_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileEnvelope {
    worker: String,
    governance: Governance,
    admitted_at: i64,
}

impl TryFrom<ProfileEnvelope> for WorkerProfile {
    type Error = anyhow::Error;

    fn try_from(value: ProfileEnvelope) -> anyhow::Result<Self> {
        Self::select(&value.governance, &value.worker, value.admitted_at)
    }
}

impl WorkerProfile {
    pub fn select(governance: &Governance, worker: &str, now: i64) -> anyhow::Result<Self> {
        let governance = governance.for_worker(worker)?;
        governance.admit_at(worker, now)?;
        Ok(Self {
            worker: worker.to_owned(),
            governance,
            admitted_at: now,
        })
    }

    pub fn into_governance(self, authenticated_worker: &str) -> anyhow::Result<Governance> {
        anyhow::ensure!(
            self.worker == authenticated_worker,
            "policy belongs to a different worker"
        );
        Ok(self.governance)
    }

    pub fn admission(&self) -> anyhow::Result<Admission> {
        self.governance.admit_at(&self.worker, self.admitted_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn delivery_contains_only_the_registered_profile_across_serialization() {
        let doc: Governance = serde_json::from_value(json!({
            "workers": {
                "first": {"labels": {}, "sandbox":{"policy":{"version":1}}},
                "second": {"labels":{"zone":"private"},"sandbox":{"policy":{"version":1},"environment":{"TOKEN":"private-token"}}}
            },
            "policies": {"private":{"selector":{"zone":"private"},"requires":{"/providers":[]}}},
            "exceptions":[]
        })).unwrap();
        let selection = WorkerProfile::select(&doc, "first", 100).unwrap();
        let wire = serde_json::to_string(&selection).unwrap();
        assert!(!wire.contains("private-token"));
        let delivered: WorkerProfile = serde_json::from_str(&wire).unwrap();
        assert!(delivered.clone().into_governance("second").is_err());
        let own = delivered.into_governance("first").unwrap();
        assert!(own.admit_at("second", 100).is_err());
        assert!(own.admit_at("first", 100).is_ok());
    }
}

//! Node admission policy. The node runtime owns sandbox and image identities.
use async_trait::async_trait;
use serde::Deserialize;
use thiserror::Error;

pub const HANDLER: &str = "playlet";

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    image: String,
    #[serde(default)]
    command: Vec<String>,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(try_from = "Vec<Workload>")]
pub struct Policy(Vec<Workload>);

fn digest(id: &str) -> bool {
    id.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

impl TryFrom<Vec<Workload>> for Policy {
    type Error = &'static str;
    fn try_from(entries: Vec<Workload>) -> Result<Self, Self::Error> {
        for entry in &entries {
            if !entry.image.rsplit_once('@').is_some_and(|(name, id)| {
                !name.is_empty() && !name.contains(char::is_whitespace) && digest(id)
            }) {
                return Err(
                    "each approved image needs a repository and an immutable sha256 digest",
                );
            }
        }
        Ok(Self(entries))
    }
}

#[derive(Debug, Error)]
pub enum AdmissionError<E> {
    #[error("{0}")]
    Denied(&'static str),
    #[error("runtime inspection failed: {0}")]
    Backend(E),
}

#[async_trait]
pub trait Inventory: Send + Sync {
    type Error: Send;
    /// Return the handler actually used by this sandbox, including after restart.
    async fn sandbox_handler(&self, id: &str) -> Result<String, Self::Error>;
    async fn container_sandbox(&self, id: &str) -> Result<String, Self::Error>;
    /// Resolve an immutable local image ID to its authoritative repository digests.
    async fn image_digests(&self, id: &str) -> Result<Vec<String>, Self::Error>;
}

pub struct Gate<I> {
    policy: Policy,
    inventory: I,
}

impl<I: Inventory> Gate<I> {
    pub fn new(policy: Policy, inventory: I) -> Self {
        Self { policy, inventory }
    }

    pub fn sandbox(&self, handler: &str, isolated: bool) -> Result<(), AdmissionError<I::Error>> {
        if handler == HANDLER && !isolated {
            return Err(AdmissionError::Denied(
                "Playlet requires an unprivileged, isolated Linux pod sandbox",
            ));
        }
        Ok(())
    }

    pub async fn container(
        &self,
        sandbox: &str,
        image: &str,
        command: &[String],
        args: &[String],
        isolated: bool,
    ) -> Result<(), AdmissionError<I::Error>> {
        if self
            .inventory
            .sandbox_handler(sandbox)
            .await
            .map_err(AdmissionError::Backend)?
            != HANDLER
        {
            return Ok(());
        }
        if !isolated {
            return Err(AdmissionError::Denied(
                "Playlet requires an unprivileged Linux container without host namespaces, devices, or added capabilities",
            ));
        }
        let candidates = self
            .policy
            .0
            .iter()
            .filter(|rule| rule.command == command && rule.args == args);
        if digest(image) {
            let refs = self
                .inventory
                .image_digests(image)
                .await
                .map_err(AdmissionError::Backend)?;
            if candidates
                .into_iter()
                .any(|rule| refs.contains(&rule.image))
            {
                return Ok(());
            }
        } else if candidates.into_iter().any(|rule| rule.image == image) {
            return Ok(());
        }
        Err(AdmissionError::Denied(
            "Playlet did not admit this image and argument vector; select a digest and command from the node workload policy",
        ))
    }

    pub async fn debug_access(&self, container: &str) -> Result<(), AdmissionError<I::Error>> {
        let pod = self
            .inventory
            .container_sandbox(container)
            .await
            .map_err(AdmissionError::Backend)?;
        if self
            .inventory
            .sandbox_handler(&pod)
            .await
            .map_err(AdmissionError::Backend)?
            == HANDLER
        {
            return Err(AdmissionError::Denied(
                "out-of-band exec, attach and checkpoint are disabled for Playlet containers",
            ));
        }
        Ok(())
    }
}

//! Hacksman's search control plane. The host supplies its authenticated Niro engine and space.
use anyhow::{Result, ensure};
use niro::{
    engine::{Answer, Deployment, Engine, Input, InstanceId, InstanceView, Space, Told},
    model::text::ElementId,
};
use playlet::Binding;
use sha2::{Digest, Sha256};
use uuid::Uuid;
pub mod catalog;
pub mod skills;

mod ui;

pub const SEARCH_BPMN: &str = include_str!("search.bpmn");

pub struct Search {
    engine: std::sync::Arc<dyn Engine>,
    space: Space,
    deployment: Deployment,
    binding: Binding,
    context: catalog::Context,
}

impl Search {
    fn scope(&self) -> String {
        format!("{:x}", Sha256::digest(self.space.0.as_str().as_bytes()))
    }

    fn instance(&self, id: Uuid) -> Result<InstanceId> {
        Ok(InstanceId::new(format!("search-{}-{id}", self.scope()))?)
    }

    pub async fn deploy(
        engine: std::sync::Arc<dyn Engine>,
        space: Space,
        context: catalog::Context,
    ) -> Result<Self> {
        let deployment = engine
            .deploy(SEARCH_BPMN, &space)
            .await
            .map_err(|e| anyhow::anyhow!("deploy search: {e:?}"))?;
        Ok(Self {
            engine,
            space,
            deployment,
            context,
            binding: Binding::new(&ElementId::new("search")?)?,
        })
    }

    /// The control plane supplies the authorized catalog. The caller keeps the same
    /// instance ID when retrying an unanswered submission.
    pub async fn submit(&self, id: Uuid, question: &str) -> Result<Answer> {
        ensure!(!question.trim().is_empty(), "enter a question");
        let variables = self.binding.input(&self.context.question(question));
        self.engine
            .start(
                &self.deployment,
                &self.instance(id)?,
                &self.space,
                &Input::Start { variables },
                Told::Started,
            )
            .await
            .map_err(|e| anyhow::anyhow!("start search: {e:?}"))
    }

    /// The host authorizes access to this instance before reading it.
    pub async fn get(&self, id: Uuid) -> Result<Option<InstanceView>> {
        self.engine
            .instance(&self.instance(id)?)
            .await
            .map_err(|e| anyhow::anyhow!("read search: {e:?}"))
    }
}

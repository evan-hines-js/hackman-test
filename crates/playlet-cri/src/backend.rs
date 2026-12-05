//! Backing CRI adapter. All lookups target the runtime that owns the object.
use crate::v1::{
    self, image_service_client::ImageServiceClient, runtime_service_client::RuntimeServiceClient,
};
use async_trait::async_trait;
use playlet::Inventory;
use tonic::{Status, transport::Channel};

#[derive(Clone)]
pub struct Backend {
    pub(crate) runtime: RuntimeServiceClient<Channel>,
    pub(crate) images: ImageServiceClient<Channel>,
}

pub const MESSAGE_LIMIT: usize = 16 << 20;

impl Backend {
    pub fn new(channel: Channel) -> Self {
        Self {
            runtime: RuntimeServiceClient::new(channel.clone())
                .max_decoding_message_size(MESSAGE_LIMIT)
                .max_encoding_message_size(MESSAGE_LIMIT),
            images: ImageServiceClient::new(channel)
                .max_decoding_message_size(MESSAGE_LIMIT)
                .max_encoding_message_size(MESSAGE_LIMIT),
        }
    }
}

#[async_trait]
impl Inventory for Backend {
    type Error = Status;

    async fn sandbox_handler(&self, id: &str) -> Result<String, Status> {
        let found = self
            .runtime
            .clone()
            .pod_sandbox_status(v1::PodSandboxStatusRequest {
                pod_sandbox_id: id.into(),
                verbose: false,
            })
            .await?
            .into_inner()
            .status
            .filter(|s| s.id == id)
            .ok_or_else(|| {
                Status::failed_precondition("runtime did not identify the requested sandbox")
            })?;
        Ok(found.runtime_handler)
    }

    async fn container_sandbox(&self, id: &str) -> Result<String, Status> {
        let reply = self
            .runtime
            .clone()
            .list_containers(v1::ListContainersRequest {
                filter: Some(v1::ContainerFilter {
                    id: id.into(),
                    ..Default::default()
                }),
            })
            .await?
            .into_inner();
        reply
            .containers
            .into_iter()
            .find(|c| c.id == id && !c.pod_sandbox_id.is_empty())
            .map(|c| c.pod_sandbox_id)
            .ok_or_else(|| Status::not_found("container identity unavailable"))
    }

    async fn image_digests(&self, id: &str) -> Result<Vec<String>, Status> {
        self.images
            .clone()
            .image_status(v1::ImageStatusRequest {
                image: Some(v1::ImageSpec {
                    image: id.into(),
                    runtime_handler: playlet::HANDLER.into(),
                    ..Default::default()
                }),
                verbose: false,
            })
            .await?
            .into_inner()
            .image
            .filter(|i| i.id == id)
            .map(|i| i.repo_digests)
            .ok_or_else(|| {
                Status::failed_precondition("runtime could not resolve the supplied image ID")
            })
    }
}

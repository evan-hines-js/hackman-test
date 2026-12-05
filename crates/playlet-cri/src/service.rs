//! Inbound CRI adapter. Policy-relevant calls pass through the same gate.
use crate::{backend::Backend, v1::*};
use playlet::{AdmissionError, Gate, Policy};
use std::sync::Arc;
use tonic::{Request, Response, Status};

#[derive(Clone)]
pub struct Service {
    backend: Backend,
    gate: Arc<Gate<Backend>>,
}

impl Service {
    pub fn new(backend: Backend, policy: Policy) -> Self {
        Self {
            gate: Arc::new(Gate::new(policy, backend.clone())),
            backend,
        }
    }
}

fn admission(error: AdmissionError<Status>) -> Status {
    match error {
        AdmissionError::Backend(status) => status,
        AdmissionError::Denied(reason) => Status::permission_denied(reason),
    }
}

fn isolated_ns(ns: Option<&NamespaceOption>) -> bool {
    ns.is_none_or(|ns| {
        [ns.network, ns.ipc, ns.pid].iter().all(|&mode| {
            matches!(
                NamespaceMode::try_from(mode),
                Ok(NamespaceMode::Pod | NamespaceMode::Container)
            )
        }) && ns.target_id.is_empty()
    })
}

fn isolated_pod(config: &PodSandboxConfig) -> bool {
    config.windows.is_none()
        && config
            .linux
            .as_ref()
            .and_then(|l| l.security_context.as_ref())
            .is_none_or(|s| !s.privileged && isolated_ns(s.namespace_options.as_ref()))
}
fn isolated_container(config: &ContainerConfig) -> bool {
    config.windows.is_none()
        && config.devices.is_empty()
        && config.cdi_devices.is_empty()
        && config
            .linux
            .as_ref()
            .and_then(|l| l.security_context.as_ref())
            .is_none_or(|s| {
                !s.privileged
                    && isolated_ns(s.namespace_options.as_ref())
                    && s.capabilities.as_ref().is_none_or(|caps| {
                        caps.add_capabilities.is_empty() && caps.add_ambient_capabilities.is_empty()
                    })
            })
}

type Reply<T> = Result<Response<T>, Status>;

// The compiler checks this list against the pinned upstream services. An API
// revision must explicitly route every new method, including streaming RPCs.
macro_rules! service {
    ($trait:path, $client:ident, { $($method:ident($req:ident) -> $res:ident;)* } $($custom:item)*) => {
        #[tonic::async_trait]
        impl $trait for Service {
            $(async fn $method(&self, request: Request<$req>) -> Reply<$res> {
                self.backend.$client.clone().$method(request).await
            })*
            $($custom)*
        }
    };
}

service!(image_service_server::ImageService, images, {
    list_images(ListImagesRequest) -> ListImagesResponse;
    image_status(ImageStatusRequest) -> ImageStatusResponse;
    pull_image(PullImageRequest) -> PullImageResponse;
    remove_image(RemoveImageRequest) -> RemoveImageResponse;
    image_fs_info(ImageFsInfoRequest) -> ImageFsInfoResponse;
});

service!(runtime_service_server::RuntimeService, runtime, {
    stop_pod_sandbox(StopPodSandboxRequest) -> StopPodSandboxResponse;
    remove_pod_sandbox(RemovePodSandboxRequest) -> RemovePodSandboxResponse;
    pod_sandbox_status(PodSandboxStatusRequest) -> PodSandboxStatusResponse;
    list_pod_sandbox(ListPodSandboxRequest) -> ListPodSandboxResponse;
    start_container(StartContainerRequest) -> StartContainerResponse;
    stop_container(StopContainerRequest) -> StopContainerResponse;
    remove_container(RemoveContainerRequest) -> RemoveContainerResponse;
    list_containers(ListContainersRequest) -> ListContainersResponse;
    container_status(ContainerStatusRequest) -> ContainerStatusResponse;
    update_container_resources(UpdateContainerResourcesRequest) -> UpdateContainerResourcesResponse;
    reopen_container_log(ReopenContainerLogRequest) -> ReopenContainerLogResponse;
    port_forward(PortForwardRequest) -> PortForwardResponse;
    container_stats(ContainerStatsRequest) -> ContainerStatsResponse;
    list_container_stats(ListContainerStatsRequest) -> ListContainerStatsResponse;
    pod_sandbox_stats(PodSandboxStatsRequest) -> PodSandboxStatsResponse;
    list_pod_sandbox_stats(ListPodSandboxStatsRequest) -> ListPodSandboxStatsResponse;
    update_runtime_config(UpdateRuntimeConfigRequest) -> UpdateRuntimeConfigResponse;
    status(StatusRequest) -> StatusResponse;
    list_metric_descriptors(ListMetricDescriptorsRequest) -> ListMetricDescriptorsResponse;
    list_pod_sandbox_metrics(ListPodSandboxMetricsRequest) -> ListPodSandboxMetricsResponse;
    runtime_config(RuntimeConfigRequest) -> RuntimeConfigResponse;
    update_pod_sandbox_resources(UpdatePodSandboxResourcesRequest) -> UpdatePodSandboxResourcesResponse;
}
    async fn version(&self, request: Request<VersionRequest>) -> Reply<VersionResponse> {
        let mut reply = self.backend.runtime.clone().version(request).await?;
        let version = reply.get_mut();
        version.runtime_name = "playlet".into();
        version.runtime_version = env!("CARGO_PKG_VERSION").into();
        Ok(reply)
    }

    async fn run_pod_sandbox(
        &self,
        request: Request<RunPodSandboxRequest>,
    ) -> Reply<RunPodSandboxResponse> {
        let pod = request.get_ref();
        let config = pod
            .config
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("pod config is required"))?;
        self.gate
            .sandbox(&pod.runtime_handler, isolated_pod(config))
            .map_err(admission)?;
        self.backend.runtime.clone().run_pod_sandbox(request).await
    }

    async fn create_container(
        &self,
        request: Request<CreateContainerRequest>,
    ) -> Reply<CreateContainerResponse> {
        let body = request.get_ref();
        let config = body
            .config
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("container config is required"))?;
        let image = config
            .image
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("container image is required"))?;
        self.gate
            .container(
                &body.pod_sandbox_id,
                &image.image,
                &config.command,
                &config.args,
                isolated_container(config) && body.sandbox_config.as_ref().is_none_or(isolated_pod),
            )
            .await
            .map_err(admission)?;
        self.backend.runtime.clone().create_container(request).await
    }

    async fn exec_sync(&self, request: Request<ExecSyncRequest>) -> Reply<ExecSyncResponse> {
        self.gate
            .debug_access(&request.get_ref().container_id)
            .await
            .map_err(admission)?;
        self.backend.runtime.clone().exec_sync(request).await
    }

    async fn exec(&self, request: Request<ExecRequest>) -> Reply<ExecResponse> {
        self.gate
            .debug_access(&request.get_ref().container_id)
            .await
            .map_err(admission)?;
        self.backend.runtime.clone().exec(request).await
    }

    async fn attach(&self, request: Request<AttachRequest>) -> Reply<AttachResponse> {
        self.gate
            .debug_access(&request.get_ref().container_id)
            .await
            .map_err(admission)?;
        self.backend.runtime.clone().attach(request).await
    }

    async fn checkpoint_container(
        &self,
        request: Request<CheckpointContainerRequest>,
    ) -> Reply<CheckpointContainerResponse> {
        self.gate
            .debug_access(&request.get_ref().container_id)
            .await
            .map_err(admission)?;
        self.backend
            .runtime
            .clone()
            .checkpoint_container(request)
            .await
    }

    type GetContainerEventsStream = tonic::Streaming<ContainerEventResponse>;

    async fn get_container_events(
        &self,
        request: Request<GetEventsRequest>,
    ) -> Reply<Self::GetContainerEventsStream> {
        self.backend
            .runtime
            .clone()
            .get_container_events(request)
            .await
    }
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_host_target_and_unrecognized_namespace_modes() {
        for mode in [
            NamespaceMode::Node as i32,
            NamespaceMode::Target as i32,
            127,
        ] {
            for ns in [
                NamespaceOption {
                    network: mode,
                    ..Default::default()
                },
                NamespaceOption {
                    pid: mode,
                    ..Default::default()
                },
                NamespaceOption {
                    ipc: mode,
                    ..Default::default()
                },
            ] {
                assert!(!isolated_ns(Some(&ns)));
            }
        }
        assert!(!isolated_ns(Some(&NamespaceOption {
            target_id: "other".into(),
            ..Default::default()
        })));
    }

    #[test]
    fn rejects_explicit_privilege_and_devices() {
        assert!(!isolated_pod(&PodSandboxConfig {
            linux: Some(LinuxPodSandboxConfig {
                security_context: Some(LinuxSandboxSecurityContext {
                    privileged: true,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }));
        for config in [
            ContainerConfig {
                devices: vec![Device::default()],
                ..Default::default()
            },
            ContainerConfig {
                cdi_devices: vec![CdiDevice::default()],
                ..Default::default()
            },
            ContainerConfig {
                windows: Some(WindowsContainerConfig::default()),
                ..Default::default()
            },
            ContainerConfig {
                linux: Some(LinuxContainerConfig {
                    security_context: Some(LinuxContainerSecurityContext {
                        capabilities: Some(Capability {
                            add_ambient_capabilities: vec!["SYS_ADMIN".into()],
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ] {
            assert!(!isolated_container(&config));
        }
    }
}

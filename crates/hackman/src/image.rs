//! OCI references are resolved in the control plane. The guest receives the
//! immutable platform manifest and its own launch metadata, never registry credentials.
use super::{App, Reply, code::Registration};
use anyhow::{Context, Result, ensure};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, sync::Semaphore};

pub const RUNTIME: &str = "oci-image";
static LOOKUPS: Semaphore = Semaphore::const_new(4);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterImage {
    name: String,
    image: String,
    command: Option<Vec<String>>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Workload {
    pub image: String,
    pub command: Vec<String>,
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    pub workdir: String,
}
impl Workload {
    pub fn registered_command(&self, handle: &str) -> Result<playlet::ImageCommand> {
        let (program, args) = self
            .command
            .split_first()
            .context("Missing image command")?;
        let env = self
            .env
            .iter()
            .map(|entry| {
                let (key, value) = entry
                    .split_once('=')
                    .context("Expected KEY=value in OCI environment")?;
                Ok((key.to_owned(), value.to_owned()))
            })
            .collect::<Result<_>>()?;
        playlet::CommandSpec {
            handle: handle.into(),
            image: self.image.clone().try_into()?,
            program: program.clone(),
            args: args.to_vec(),
            env,
            workdir: self.workdir.clone(),
        }
        .try_into()
    }
}
#[derive(Deserialize)]
struct ManifestConfig {
    os: String,
    architecture: String,
    config: ContainerConfig,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContainerConfig {
    entrypoint: Option<Vec<String>>,
    cmd: Option<Vec<String>>,
    env: Option<Vec<String>>,
    working_dir: Option<String>,
}

fn repository(reference: &str) -> Result<String> {
    ensure!(
        !reference.is_empty()
            && reference.len() <= 512
            && reference
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_./:@".contains(&b))
            && !reference.starts_with(['-', '.', '/'])
            && reference
                .split('/')
                .all(|s| !s.is_empty() && s != "." && s != ".."),
        "Enter a registry image reference, for example alpine:3.22"
    );
    let tagged = reference.split('@').next().unwrap_or_default();
    let (prefix, leaf) = tagged
        .rsplit_once('/')
        .map_or(("", tagged), |(p, l)| (p, l));
    let leaf = leaf.split(':').next().unwrap_or_default();
    ensure!(!leaf.is_empty(), "Missing OCI repository name");
    let first = prefix.split('/').next().unwrap_or_default();
    let repo = if prefix.is_empty() {
        format!("docker.io/library/{leaf}")
    } else if first.contains(['.', ':']) || first == "localhost" {
        format!("{prefix}/{leaf}")
    } else {
        format!("docker.io/{prefix}/{leaf}")
    };
    let (registry, path) = repo.split_once('/').context("Missing registry")?;
    let registry = match registry {
        "registry-1.docker.io" | "index.docker.io" => "docker.io",
        s => s,
    };
    let allowed = std::env::var("HACKMAN_IMAGE_REGISTRIES")
        .unwrap_or_else(|_| "docker.io,ghcr.io,quay.io,registry.k8s.io".into());
    ensure!(
        allowed.split(',').any(|s| s.trim() == registry),
        "Registry {registry} is not configured for this workspace"
    );
    Ok(format!("{registry}/{path}"))
}

async fn crane(op: &str, reference: &str) -> Result<Vec<u8>> {
    let program = std::env::var_os("HACKMAN_CRANE").unwrap_or_else(|| "crane".into());
    let mut child = Command::new(program)
        .kill_on_drop(true)
        .args([op, "--platform", "linux/amd64", "--", reference])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Could not start the OCI registry client")?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .context("Missing registry response")?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(
        bytes.len() <= 1024 * 1024,
        "OCI image configuration exceeds 1 MiB"
    );
    ensure!(
        child.wait().await?.success(),
        "Could not read {op} for {reference} on linux/amd64. Check the image reference, platform and registry access."
    );
    Ok(bytes)
}

async fn resolve(request: &RegisterImage) -> Result<Workload> {
    let repo = repository(&request.image)?;
    let digest = String::from_utf8(crane("digest", &request.image).await?)?;
    let hex = digest
        .trim()
        .strip_prefix("sha256:")
        .context("Registry returned an unsupported digest")?;
    ensure!(
        hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid registry digest"
    );
    let image = format!("{repo}@sha256:{hex}");
    let m: ManifestConfig = serde_json::from_slice(&crane("config", &image).await?)?;
    ensure!(
        m.os == "linux" && m.architecture == "amd64",
        "This worker runs linux/amd64 images"
    );
    let command = request.command.clone().unwrap_or_else(|| {
        m.config
            .entrypoint
            .into_iter()
            .flatten()
            .chain(m.config.cmd.into_iter().flatten())
            .collect()
    });
    ensure!(
        command.first().is_some_and(|c| !c.trim().is_empty())
            && command.iter().all(|s| !s.contains('\0')),
        "Supply a command or choose an image with ENTRYPOINT or CMD"
    );
    let workdir = m
        .config
        .working_dir
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/".into());
    ensure!(
        workdir.starts_with('/') && !workdir.contains('\0'),
        "The image working directory must be absolute"
    );
    Ok(Workload {
        image,
        adapter: None,
        command,
        workdir,
        env: m.config.env.unwrap_or_default(),
    })
}

pub async fn register(State(a): State<App>, Json(p): Json<RegisterImage>) -> Reply {
    ensure_available(&a)?;
    let _permit = LOOKUPS
        .try_acquire()
        .context("Registry lookups are busy; retry shortly")?;
    let workload = tokio::time::timeout(Duration::from_secs(90), resolve(&p))
        .await
        .context("Registry lookup timed out")??;
    let spec = Registration {
        name: p.name,
        runtime: RUNTIME.into(),
        source: serde_json::to_string(&workload).context("Encoding image configuration")?,
    };
    spec.validate(&a.code_runtimes)?;
    Ok(Json(json!(a.store.register_code(&spec)?)))
}
fn ensure_available(a: &App) -> Result<()> {
    ensure!(
        a.code_runtimes.contains_key(RUNTIME),
        "OCI image worker is not configured"
    );
    Ok(())
}

use anyhow::{Context, Result, ensure};
use fs2::FileExt;
use playlet::Policy;
use playlet_cri::{
    backend::{Backend, MESSAGE_LIMIT},
    service::Service,
    v1::{image_service_server::ImageServiceServer, runtime_service_server::RuntimeServiceServer},
};
use serde::Deserialize;
use std::{
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio::net::{UnixListener, UnixStream};
use tonic::transport::{Endpoint, Server};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    socket: PathBuf,
    backend: PathBuf,
    workloads: Policy,
}

// A single daemon owns the path. A crash releases the lock and leaves only a
// stale socket. Refuse to replace a live endpoint or any other kind of file.
struct Socket {
    path: PathBuf,
    _lock: File,
}
impl Socket {
    async fn bind(path: &Path) -> Result<(Self, UnixListener)> {
        let parent = path.parent().context("missing socket directory")?;
        if !parent.exists() {
            fs::DirBuilder::new().mode(0o700).create(parent)?;
        }
        let metadata = fs::symlink_metadata(parent)?;
        ensure!(
            metadata.is_dir()
                && metadata.uid() == rustix::process::geteuid().as_raw()
                && metadata.permissions().mode() & 0o077 == 0,
            "socket directory must be owned by the daemon user and private (0700)"
        );
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(parent.join(".playlet.lock"))?;
        lock.try_lock_exclusive()
            .context("another Playlet owns the socket directory")?;
        match fs::symlink_metadata(path) {
            Ok(m) => {
                ensure!(
                    m.file_type().is_socket(),
                    "refusing to replace a non-socket file"
                );
                match UnixStream::connect(path).await {
                    Err(e) if e.kind() == ErrorKind::ConnectionRefused => fs::remove_file(path)?,
                    _ => anyhow::bail!("socket already in use or inaccessible"),
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let listener = UnixListener::bind(path)?;
        let owner = Self {
            path: path.into(),
            _lock: lock,
        };
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok((owner, listener))
    }
}
impl Drop for Socket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let [file]: [std::ffi::OsString; 1] = std::env::args_os()
        .skip(1)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| anyhow::anyhow!("usage: playlet-cri NODE.json"))?;
    let config: Config =
        serde_json::from_reader(File::open(&file).context("open node configuration")?)?;
    ensure!(
        config.socket.is_absolute()
            && config.backend.is_absolute()
            && config.socket != config.backend,
        "use distinct absolute socket paths"
    );
    let (_owner, listener) = Socket::bind(&config.socket).await?;
    if let Ok(upstream) = fs::canonicalize(&config.backend) {
        ensure!(
            upstream != fs::canonicalize(&config.socket)?,
            "Playlet cannot be its own backend"
        );
    }
    let channel = Endpoint::from_shared(format!(
        "unix://{}",
        config
            .backend
            .to_str()
            .context("backend socket must be UTF-8")?
    ))?
    .connect_lazy();
    let service = Service::new(Backend::new(channel), config.workloads);
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let stop = async move {
        tokio::select! {_ = terminate.recv()=>(), _ = tokio::signal::ctrl_c()=>()}
    };
    eprintln!("Playlet CRI listening on {}", config.socket.display());
    Server::builder()
        .add_service(
            RuntimeServiceServer::new(service.clone())
                .max_decoding_message_size(MESSAGE_LIMIT)
                .max_encoding_message_size(MESSAGE_LIMIT),
        )
        .add_service(
            ImageServiceServer::new(service)
                .max_decoding_message_size(MESSAGE_LIMIT)
                .max_encoding_message_size(MESSAGE_LIMIT),
        )
        .serve_with_incoming_shutdown(
            tokio_stream::wrappers::UnixListenerStream::new(listener),
            stop,
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn a_single_listener_recovers_a_stale_socket_and_releases_ownership() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("private/cri.sock");
        let (owner, listener) = Socket::bind(&path).await.unwrap();
        assert!(Socket::bind(&path).await.is_err());
        assert!(UnixStream::connect(&path).await.is_ok());
        drop((owner, listener));
        assert!(!path.exists());
        drop(UnixListener::bind(&path).unwrap());
        let (_owner, _listener) = Socket::bind(&path).await.unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[tokio::test]
    async fn refuses_to_replace_a_live_socket_or_an_unrelated_file() {
        let dir = tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().join("cri.sock");
        let _listener = UnixListener::bind(&path).unwrap();
        assert!(Socket::bind(&path).await.is_err());
        fs::remove_file(&path).unwrap();
        fs::write(&path, "keep").unwrap();
        assert!(Socket::bind(&path).await.is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "keep");
    }
}

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{io::Write, path::PathBuf, process::Stdio};
use tokio::{io::AsyncReadExt, process::Command};

pub struct Guest {
    pub launcher: PathBuf,
    pub image: PathBuf,
    pub network: bool,
    pub resolver: String,
    pub git_mirror: Option<Value>,
}

impl Guest {
    pub async fn run(&self, job: &Value, actions: Value) -> Result<Value> {
        let start = std::time::Instant::now();
        let dir = tempfile::tempdir()?;
        // The template contains only QCOW2 metadata. Its backing image is immutable.
        let root = dir.path().join("root.qcow2");
        std::io::copy(
            &mut std::fs::File::open(&self.image)?,
            &mut std::fs::File::create_new(&root)?,
        )?;
        let mut input = assignment(job, actions)?;
        input["resolver"] = json!(self.resolver);
        input["gitMirror"] = json!(self.git_mirror);
        let body = serde_json::to_vec(&input)?;
        ensure!(
            body.len() <= 16 * 1024 * 1024,
            "job assignment exceeds 16 MiB"
        );
        let assignment = dir.path().join("job.raw");
        let mut file = std::fs::File::create(&assignment)?;
        file.write_all(&u32::try_from(body.len())?.to_le_bytes())?;
        file.write_all(&body)?;
        file.set_len(u64::try_from(body.len() + 4)?.div_ceil(512) * 512)?;
        drop(file);
        let mut cmd = Command::new(&self.launcher);
        cmd.env_clear();
        // Developer builds may keep libkrun and its guest kernel in a private directory.
        if let Some(libraries) = std::env::var_os("BROKKR_KRUN_LIBRARY_PATH") {
            cmd.env(
                if cfg!(target_os = "macos") {
                    "DYLD_LIBRARY_PATH"
                } else {
                    "LD_LIBRARY_PATH"
                },
                libraries,
            );
        }
        let prepared = start.elapsed();
        let mut child = cmd
            .arg(root)
            .arg(assignment)
            .arg(if self.network { "inet" } else { "offline" })
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()?;
        let mut output = Vec::new();
        let limit = 8 * 1024 * 1024;
        child
            .stdout
            .take()
            .context("guest stdout")?
            .take(limit + 1)
            .read_to_end(&mut output)
            .await?;
        ensure!(
            output.len() <= limit as usize,
            "guest result exceeded 8 MiB"
        );
        ensure!(child.wait().await?.success(), "libkrun process failed");
        eprintln!(
            "job={} prepare_ms={} vm_ms={}",
            job["jobId"],
            prepared.as_millis(),
            (start.elapsed() - prepared).as_millis()
        );
        let v: Value = serde_json::from_slice(&output).context("invalid guest result")?;
        ensure!(
            v["done"] == true && v["records"].is_array(),
            "incomplete guest result"
        );
        Ok(v)
    }
}

pub fn assignment(job: &Value, actions: Value) -> Result<Value> {
    let mut input = job.clone();
    let ep = &job["resources"]["endpoints"][0];
    let access = &ep["authorization"]["parameters"]["AccessToken"];
    let mut runtime = json!({"ACTIONS_RUNTIME_URL":ep["url"],"ACTIONS_RUNTIME_TOKEN":access,"ACTIONS_RESULTS_URL":ep["data"]["ResultsServiceUrl"]});
    if let Some(url) = ep["data"]["GenerateIdTokenUrl"].as_str() {
        runtime["ACTIONS_ID_TOKEN_REQUEST_URL"] = json!(url);
        runtime["ACTIONS_ID_TOKEN_REQUEST_TOKEN"] = access.clone();
    }
    let fields = input.as_object_mut().context("invalid job")?;
    fields.remove("brokkrAdmission");
    fields.remove("resources");
    input["runtimeEnv"] = runtime;
    input["actions"] = actions;

    Ok(input)
}

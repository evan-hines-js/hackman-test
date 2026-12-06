//! Operator-provided images for the studio examples and previously published bindings.
use crate::{
    SandboxPrograms, Store,
    code::Registration,
    image::{RUNTIME, Workload},
};
use anyhow::{Context, Result, ensure};
use playlet::Playlet;
use serde::Deserialize;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Images {
    python: Option<String>,
    opencode: Option<String>,
    payroll: Option<String>,
    actions: Option<Workload>,
}
#[derive(Default)]
pub struct Services {
    pub handles: SandboxPrograms,
    pub aliases: BTreeMap<String, Workload>,
    pub agent: Option<Playlet>,
    pub payroll: Option<Playlet>,
}

pub fn worker(file_var: &str, profile: &str) -> Result<Option<Playlet>> {
    let Some(path) = std::env::var_os(file_var) else {
        return Ok(None);
    };
    let policy: playlet::policy::Governance = serde_yaml::from_reader(std::fs::File::open(path)?)?;
    ensure!(
        policy
            .admit(profile)?
            .programs()
            .any(|(job, entry)| job == RUNTIME && entry == "/playlet-task"),
        "Image profile must admit oci-image using /playlet-task"
    );
    Ok(Some(Playlet::new(
        policy,
        profile.into(),
        1800.try_into()?,
        std::env::var_os("HACKMAN_OPENSHELL")
            .unwrap_or_else(|| "openshell".into())
            .into(),
    )?))
}
impl Services {
    pub fn load(store: &Store, base: &Playlet) -> Result<Arc<Self>> {
        let images: Images = match std::env::var_os("HACKMAN_SERVICE_IMAGES") {
            Some(path) => serde_json::from_reader(std::fs::File::open(path)?)?,
            None => Images::default(),
        };
        let mut s = Self::default();
        if let Some(image) = images.python {
            for job in crate::builtins::JOBS
                .into_iter()
                .filter(|job| images.payroll.is_none() || !job.starts_with("timesheets-"))
            {
                let task = Workload::packaged(
                    &image,
                    job,
                    &["/usr/local/bin/python3", "-I", "/app/builtins.py", job],
                );
                s.add(store, base, job, task)?;
            }
            // Older script handles supply their own source. They use the same OCI launcher.
            s.aliases.insert(
                "python-script".into(),
                Workload::packaged(
                    &image,
                    "python-script",
                    &["/usr/local/bin/python3", "-I", "-c"],
                ),
            );
        }
        if let Some(image) = images.payroll {
            let policy = worker("HACKMAN_PAYROLL_GOVERNANCE", "payroll")?
                .context("Missing payroll connector policy")?;
            for job in crate::builtins::JOBS
                .into_iter()
                .filter(|j| j.starts_with("timesheets-"))
            {
                let task = Workload::packaged(
                    &image,
                    "kimai-payroll",
                    &["/usr/local/bin/python3", "-I", "/app/payroll.py", job],
                );
                s.add(store, &policy, job, task)?;
            }
            s.payroll = Some(policy);
        }
        if let Some(image) = images.opencode {
            let profile = std::env::var("HACKMAN_PROFILE").unwrap_or_else(|_| "agent".into());
            let agent = worker("HACKMAN_GOVERNANCE", &profile)?
                .context("OpenCode needs its model access profile")?;
            s.add(
                store,
                &agent,
                crate::model::AGENT,
                Workload::packaged(
                    &image,
                    crate::model::AGENT,
                    &["/usr/local/bin/opencode", "run"],
                ),
            )?;
            s.agent = Some(agent);
        }
        if let Some(mut task) = images.actions {
            task.adapter = Some(gha::process::JOB_TYPE.into());
            s.add(store, base, gha::process::JOB_TYPE, task)?;
        }
        Ok(Arc::new(s))
    }
    fn add(&mut self, store: &Store, worker: &Playlet, job: &str, task: Workload) -> Result<()> {
        let command = task
            .command
            .first()
            .context("Packaged image needs a command")?;
        worker.with_image(&task.image, &[command, &task.workdir])?;
        let name = if job == crate::model::AGENT {
            "opencode"
        } else {
            job
        };
        let version = store.register_code(&Registration {
            name: format!("studio/{name}"),
            runtime: RUNTIME.into(),
            source: serde_json::to_string(&task)?,
        })?;
        store.publish_code(version.id)?;
        self.handles.insert(job.into(), version.handle);
        self.aliases.insert(job.into(), task);
        Ok(())
    }
}
impl Workload {
    fn packaged(image: &str, job: &str, argv: &[&str]) -> Self {
        Self {
            image: image.into(),
            command: argv.iter().map(|s| s.to_string()).collect(),
            env: vec![],
            workdir: "/".into(),
            adapter: Some(job.into()),
        }
    }
}

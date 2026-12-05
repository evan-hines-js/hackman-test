use anyhow::{Context, Result, bail, ensure};
use brokkr::{api, config::Config, host::Host};
use brokkr_engine::{process::Process, workflow::Workflow};
use std::io::Write;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [cmd, path, org, port] if cmd == "view-token" => {
            let cfg: Config = serde_json::from_slice(&std::fs::read(path)?)?;
            let token =
                brokkr::viewer::token(&cfg, org, port.parse()?, chrono::Utc::now().timestamp())?;
            writeln!(std::io::stdout(), "{token}")?;
            Ok(())
        }
        [cmd, path] if cmd == "compile" => {
            let yaml = std::fs::read_to_string(path)?;
            let plan = Process::compile(&Workflow::parse(&yaml)?.plan()?)?;
            writeln!(std::io::stdout(), "{}", plan.xml)?;
            Ok(())
        }
        [cmd, path] if cmd == "serve" || cmd == "dev" => {
            let config: Config =
                serde_json::from_slice(&std::fs::read(path).context("read broker configuration")?)?;
            config.validate()?;
            let dev = cmd == "dev";
            ensure!(
                !dev || config.listen.ip().is_loopback(),
                "dev mode requires a loopback listener"
            );
            let addr = config.listen;
            let mut host = Host::open(dev).await?;
            let app = api::application(config, &host).await?;
            let listener = tokio::net::TcpListener::bind(addr).await?;
            tracing::info!(%addr,"runner broker listening");
            let served = axum::serve(listener, app).with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            });
            tokio::select! {
                result=served=>{host.stop.request();result?;host.owner.await??;Ok(())}
                result=&mut host.owner=>{result??;bail!("actor host stopped while serving")}
            }
        }
        _ => bail!(
            "usage: brokkr compile WORKFLOW.yaml | serve CONFIG.json | dev CONFIG.json | view-token CONFIG.json ORG LOCAL_PORT"
        ),
    }
}

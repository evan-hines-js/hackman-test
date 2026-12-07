//! The queue runs on Brando's partition owner in both storage modes. The
//! adapter selection happens once, before the actor and its asker start.
use anyhow::{Context, Result, bail};
use brando::{
    actor::{
        Actor, Asker,
        host::{Directory, Topics, Uses},
        wire,
    },
    host::{
        clock::SystemClock,
        memory::Memory,
        shutdown::Shutdown,
        tails::{Hint, Said, Tails, WaitCeiling},
    },
    ports::{
        actor_state::ActorStates,
        log::Broker,
        timers::{TokioTimers, index::TimerIndex},
    },
};
use brando_core::{
    clock::Clock,
    identity::Route,
    member::WorkerOrdinal,
    partition::{Partition, Partitions},
    record::InRecord,
    series::{App, Declarations, Registry},
    topology::*,
};
use brando_memory::{
    actor_state::MemoryActorStates, broker::MemoryBroker, log::MemoryLog,
    timer_index::MemoryTimerIndex,
};
use brando_sim::conformance::host::{self as process, Held, Metrics};
use brokkr_engine::queue::{Queue, Reply, Request};
use std::{num::NonZeroUsize, sync::Arc, time::Duration};

const GROUP: &str = "brokkr-queues-v1";
const COMMANDS: TopicId = TopicId::named(&DECLS, "brokkr.commands.v1");
const FACTS: TopicId = TopicId::named(&DECLS, "brokkr.facts.v1");
const REPLIES: TopicId = TopicId::named(&DECLS, "brokkr.replies.v1");
const PARKED: TopicId = TopicId::named(&DECLS, "brokkr.parked.v1");
const fn topic(name: &'static str, partitions: PartitionCount, retention: Retention) -> TopicDecl {
    TopicDecl {
        name,
        partitions,
        retention,
        keys: Keys::Hashed,
        replication: Replication::Cluster,
        start: Start::Reset,
    }
}
const LIKE: PartitionCount = PartitionCount::Like("brokkr.commands.v1");
static DECLS: [TopicDecl; 4] = [
    topic(
        "brokkr.commands.v1",
        PartitionCount::Counted,
        Retention::Archived {
            stream_of: StreamOf::WHOLE,
            readers: &[],
        },
    ),
    topic(
        "brokkr.facts.v1",
        LIKE,
        Retention::Archived {
            stream_of: StreamOf::WHOLE,
            readers: &[Reader::Actor(Queue::KIND)],
        },
    ),
    topic(
        "brokkr.replies.v1",
        LIKE,
        Retention::Hint(Duration::from_secs(3600)),
    ),
    topic(
        "brokkr.parked.v1",
        PartitionCount::Fixed(Partitions::ONE),
        Retention::Archived {
            stream_of: StreamOf::WHOLE,
            readers: &[process::PARKED_READER],
        },
    ),
];
struct Hints;
#[async_trait::async_trait]
impl Hint for Hints {
    fn topic(&self) -> TopicId {
        FACTS
    }
    fn key(&self, topic: TopicId, partition: Partition) -> Route {
        brando_sim::keyed::route(&format!("{topic}/{partition}"))
    }
    fn resumed(&self) -> Route {
        brando_sim::keyed::route("brokkr-resumed")
    }
    async fn heard(&self, _: &InRecord, _: Said<'_>) -> Option<Route> {
        None
    }
}

#[derive(Clone)]
struct Ports {
    chunks: crate::chunks::Chunks,
    database: Option<sqlx::PgPool>,
    broker: Arc<dyn Broker>,
    states: Arc<dyn ActorStates>,
    timers: Arc<dyn TimerIndex>,
}
pub struct Host {
    pub(crate) chunks: crate::chunks::Chunks,
    pub database: Option<sqlx::PgPool>,
    pub asker: Asker,
    pub stop: Shutdown,
    pub owner: tokio::task::JoinHandle<Result<()>>,
    _resumes: tokio::sync::watch::Sender<u64>,
}
impl Host {
    pub async fn open(memory: bool) -> Result<Self> {
        let topology = topology()?;
        let (mut registry, metrics) = instrumentation();
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let ports = if memory {
            memory_ports(&topology, clock.clone())
        } else {
            durable(&topology, &metrics, &mut registry).await?
        };
        Self::start(topology, ports, registry, metrics, clock)
    }
    fn start(
        topology: Topology,
        ports: Ports,
        mut registry: Registry,
        metrics: Arc<Metrics>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        let directory = Arc::new(
            Directory::default()
                .with(Queue::KIND, COMMANDS, GROUP)
                .with_reply(REPLIES, wire::REPLIED),
        );
        let (resumes, rx) = tokio::sync::watch::channel(0);
        let tails = Tails::new(
            ports.broker.clone(),
            Arc::new(Hints),
            rx,
            Arc::new(TokioTimers),
            WaitCeiling::new(NonZeroUsize::new(256).context("ask capacity")?),
            brando::metrics::requests::TailMetrics::register(&mut registry),
        );
        let asker = Asker::new(
            tails,
            ports.broker.clone(),
            directory.clone(),
            REPLIES,
            metrics.requests.clone(),
            brando_crypto::fill_random,
        )?;
        let stop = Shutdown::new();
        let memory = Memory::new(128 << 20);
        let parking = process::store(
            PARKED,
            topology,
            ports.broker.clone(),
            env!("CARGO_PKG_VERSION"),
            brando_crypto::sha256,
        );
        let supervisor = process::parking_in(
            process::supervisor_within(
                stop.clone(),
                metrics,
                Arc::new(TokioTimers),
                clock.clone(),
                memory.clone(),
            ),
            parking,
        );
        let uses = Uses {
            topics: Topics {
                commands: COMMANDS,
                facts: FACTS,
            },
            states: ports.states,
            timers: ports.timers,
            horizon: Duration::from_secs(300),
            broker: ports.broker.clone(),
            pinned: process::unpinned(&memory, Held::Pages),
            memory,
            holder: Held::Pages,
            time: brando::actor::host::Time::wall(clock),
            sha256: brando_crypto::sha256,
            directory,
            retention: brando::actor::retention::Retention::Forever,
        };
        let ordinal = std::env::var("BROKKR_ORDINAL")
            .unwrap_or_else(|_| "0".into())
            .parse()?;
        let owner = tokio::spawn(
            brando::actor::host::Kinds::new()
                .with::<Queue, Held>(uses)
                .run(ports.broker, GROUP, WorkerOrdinal::new(ordinal), supervisor),
        );
        Ok(Self {
            chunks: ports.chunks,
            database: ports.database,
            asker,
            stop,
            owner,
            _resumes: resumes,
        })
    }
}
fn topology() -> Result<Topology> {
    Ok(Topology::declare(
        &DECLS,
        &Counts::default().with(
            COMMANDS.name(),
            Partitions::new(4).context("partition count")?,
        ),
    )?)
}
fn instrumentation() -> (Registry, Arc<Metrics>) {
    let declarations = || {
        Declarations::default()
            .groups([GROUP])
            .modules([GROUP])
            .restorers([GROUP])
            .topics(DECLS.iter().map(|d| d.name))
    };
    let registry = Registry::new(App::of("brokkr"), Arc::new(declarations()));
    let metrics = Arc::new(Metrics::new(declarations()));
    (registry, metrics)
}
fn memory_ports(topology: &Topology, clock: Arc<dyn Clock>) -> Ports {
    let log = Arc::new(MemoryLog::new(topology, 0));
    Ports {
        chunks: crate::chunks::Chunks::open(None),
        database: None,
        broker: Arc::new(MemoryBroker::new(log, clock.clone())),
        states: Arc::new(MemoryActorStates::new()),
        timers: Arc::new(MemoryTimerIndex::new()),
    }
}
async fn durable(topology: &Topology, metrics: &Metrics, registry: &mut Registry) -> Result<Ports> {
    let ca = std::env::var("BROKKR_KAFKA_CA").context("BROKKR_KAFKA_CA")?;
    let connection = brando_kafka::Connection {
        bootstrap: std::env::var("BROKKR_KAFKA_BOOTSTRAP")?,
        client_id: "brokkr".into(),
        tls: krafka::auth::TlsConfig::new().with_ca_cert(ca),
        tls_reload: Duration::from_secs(300),
        sasl: None,
        capabilities: brando::ports::log::Capabilities {
            first_record: match std::env::var("BROKKR_KAFKA_BACKEND").as_deref() {
                Ok("kafka") => brando::ports::log::FirstRecord::AtStable,
                Ok("redpanda") | Err(std::env::VarError::NotPresent) => {
                    brando::ports::log::FirstRecord::AfterControl
                }
                _ => bail!("BROKKR_KAFKA_BACKEND must be redpanda or kafka"),
            },
        },
        resolver: brando::host::resolve::Resolver::unmeasured(),
    };
    let cluster = brando_kafka::connect(connection, topology).await?;
    let settings = Storage {
        replication: std::env::var("BROKKR_REPLICATION")
            .unwrap_or_else(|_| "3".into())
            .parse()?,
    };
    let deadline = brando::host::startup::Deadline::after(
        Duration::from_secs(30),
        "startup",
        Arc::new(TokioTimers),
    );
    brando::host::topics::ensure(
        &brando_kafka::KafkaTopics::new(&cluster),
        topology,
        settings,
        &deadline,
    )
    .await?;
    let broker = brando_kafka::KafkaBroker::new(
        cluster,
        Arc::new(brando_kafka::Metrics {
            kafka: brando::metrics::kafka::register(registry),
            rounds: metrics.rounds.clone(),
            owners: metrics.owners.clone(),
        }),
    )
    .await?;
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
        .connect(&std::env::var("DATABASE_URL")?)
        .await?;
    brando_postgres::migrate(&db).await?;
    Ok(Ports {
        chunks: crate::chunks::Chunks::open(Some(db.clone())),
        database: Some(db.clone()),
        broker: Arc::new(broker),
        states: Arc::new(brando_postgres::actor_state::PgActorStates::new(db.clone())),
        timers: Arc::new(brando_postgres::timer_index::PgTimerIndex::new(db)),
    })
}
#[derive(Debug)]
pub struct Refusal(String);
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refusal {}
pub async fn ask(asker: &Asker, cmd: &Request) -> Result<Reply> {
    use brando::actor::{Asked, ask, wire::Answered};
    match ask(asker, cmd, Duration::from_secs(15)).await? {
        Asked::Answered(Answered::Reply(v)) => Ok(v),
        Asked::Answered(Answered::Refused(why)) => Err(Refusal(why).into()),
        Asked::Answered(Answered::Reused) => Err(Refusal("request identity reused".into()).into()),
        _ => bail!("queue unavailable"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{api, auth, config::Config};
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::Request as Http,
    };
    use brokkr_engine::queue::{Credential, Operation};
    use serde_json::{Value, json};
    use tower::ServiceExt;

    const ADMIN: &str = "dedicated-test-credential-of-32-bytes";
    fn config() -> Config {
        serde_json::from_value(json!({
            "listen":"127.0.0.1:4000","public_url":"http://localhost:4000",
            "signing_key":"ab".repeat(32),"organizations":{"org":{"admin_token":ADMIN}}
        }))
        .unwrap()
    }

    async fn call(app: &Router, method: &str, path: &str, token: &str, body: Value) -> Value {
        let request = Http::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        assert!(
            status.is_success(),
            "{method} {path}: {status} {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }
    async fn finish_twice(app: &Router, received: &Value, run_id: &str) {
        let message: Value = serde_json::from_str(received["body"].as_str().unwrap()).unwrap();
        let token =
            message["resources"]["endpoints"][0]["authorization"]["parameters"]["AccessToken"]
                .as_str()
                .unwrap();
        let plan = message["plan"]["planId"].as_str().unwrap();
        let finish = format!("/org/_apis/distributedtask/scope/build/plans/{plan}/events");
        let done = json!({"name":"JobCompleted","result":"succeeded","outputs":{"build":{"value":"original"}}});
        call(app, "POST", &finish, token, done.clone()).await;
        call(app, "POST", &finish, token, done).await;
        let run = call(
            app,
            "GET",
            &format!("/api/orgs/org/runs/{run_id}"),
            ADMIN,
            Value::Null,
        )
        .await;
        assert_eq!(run["conclusion"], "success");
        assert_eq!(run["jobs"][0]["outputs"]["build"], "original");
    }
    #[tokio::test]
    async fn a_replacement_partition_owner_redelivers_the_winning_lease() {
        let topology = topology().unwrap();
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let ports = memory_ports(&topology, clock.clone());
        let start = || {
            let (registry, metrics) = instrumentation();
            Host::start(
                topology.clone(),
                ports.clone(),
                registry,
                metrics,
                clock.clone(),
            )
            .unwrap()
        };
        let host = start();
        let request = |key: &str, operation| Request {
            org: "org".into(),
            request: key.into(),
            operation,
        };
        let app = api::application(config(), &host).await.unwrap();
        let large_input = "file-content".repeat(16_384);
        let yaml = include_str!("../../../conformance/00000_echo.yaml");
        let submission = json!({"workflow":yaml,"event":{"name":"push","repo":"org/demo","payload":large_input}});
        let submitted = call(&app, "POST", "/api/orgs/org/runs", ADMIN, submission).await;
        let run_id = submitted["run_id"].as_str().unwrap();
        for runner in ["one", "two"] {
            let enroll = request(
                &format!("enroll/{runner}"),
                Operation::Register {
                    runner: runner.into(),
                    credential: Credential {
                        group: None,
                        pool: None,
                        modulus: "n".into(),
                        exponent: "e".into(),
                        labels: vec!["self-hosted".into()],
                    },
                },
            );
            ask(&host.asker, &enroll).await.unwrap();
        }
        let poll = |runner: &str, key: &str| {
            request(
                key,
                Operation::Pickup {
                    backend: brokkr_agent::Backend::Stock,
                    pool_routes: Default::default(),
                    runner: runner.into(),
                    defaults: None,
                },
            )
        };
        let first = poll("one", "poll/one");
        let second = poll("two", "poll/two");
        let (one, two) = tokio::join!(ask(&host.asker, &first), ask(&host.asker, &second));
        let (runner, assignment) = match (one.unwrap(), two.unwrap()) {
            (Reply::Assignment(a), Reply::Idle) => ("one", a),
            (Reply::Idle, Reply::Assignment(a)) => ("two", a),
            other => panic!("two polls produced {other:?}"),
        };
        let encoded = serde_json::to_vec(&assignment).unwrap();
        assert!(
            encoded.len() < 2048,
            "pickup reply was {} bytes",
            encoded.len()
        );
        assert_eq!(assignment.id.run, run_id);
        assert_eq!(assignment.id.index, 0);
        let listener = auth::mint(
            &config().validate().unwrap(),
            "listener",
            "org",
            clock.now_millis() / 1000,
            3600,
            json!({"rid":runner}),
        )
        .unwrap();
        let messages = "/org/_apis/distributedtask/pools/1/messages";
        let received = call(&app, "GET", messages, &listener, Value::Null).await;
        assert!(received["body"].as_str().unwrap().contains(&large_input));
        drop(app);
        host.stop.request();
        host.owner.await.unwrap().unwrap();
        let host = start();
        let again = ask(&host.asker, &poll(runner, "poll/after-restart"))
            .await
            .unwrap();
        let Reply::Assignment(again) = again else {
            panic!("expected redelivery")
        };
        assert_eq!(serde_json::to_vec(&again).unwrap(), encoded);
        let app = api::application(config(), &host).await.unwrap();
        let retried = call(&app, "GET", messages, &listener, Value::Null).await;
        assert_eq!(received, retried);
        finish_twice(&app, &received, run_id).await;
        host.stop.request();
        host.owner.await.unwrap().unwrap();
    }
}

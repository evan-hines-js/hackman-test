//! Single-process preview of the actual Niro actors using Brando's memory ports.
//! The editor and HTTP handlers only depend on the Niro engine port.
use anyhow::Result;
use brando::{
    actor::{
        Actor, Asker,
        effects::Effect,
        host::{Directory, Topics},
        pinned::Pinned,
        wire,
    },
    host::{
        clock::{SystemClock, SystemEntropy},
        memory::Memory,
        publish::{IngressOpening, Publisher},
        shutdown::Shutdown,
        tails::{Hint, Said, Tails, WaitCeiling},
    },
    ports::{interleave::Uninterleaved, log::Broker, timers::TokioTimers},
};
use brando_core::{
    backoff::Backoff,
    identity::Route,
    json::Json,
    member::WorkerOrdinal,
    partition::{Partition, Partitions},
    record::InRecord,
    series::{Declarations, Registry},
    topology::*,
    work,
};
use brando_memory::{
    actor_state::MemoryActorStates, broker::MemoryBroker, log::MemoryLog, objects::MemoryObjects,
    timer_index::MemoryTimerIndex,
};
use brando_sim::conformance::host::{self, Held, Metrics, Suite};
use niro::{
    engine::Workers,
    on_brando::{
        Cases, Correlation, Deployments, Instances, Job, JobMetrics, JobRunner, NiroRetention,
        NiroSettings, OnBrando, Pages, Tasks,
    },
};
use std::{sync::Arc, time::Duration};
const fn topic(name: &'static str) -> TopicDecl {
    TopicDecl {
        name,
        partitions: PartitionCount::Fixed(Partitions::ONE),
        retention: Retention::Archived {
            stream_of: StreamOf::WHOLE,
            readers: &[],
        },
        keys: Keys::Hashed,
        replication: Replication::Cluster,
        start: Start::Reset,
    }
}
const TOPICS: &[TopicDecl] = &[
    topic("process_commands"),
    topic("process_facts"),
    topic("case_commands"),
    topic("case_facts"),
    topic("task_commands"),
    topic("task_facts"),
    topic("deploy_commands"),
    topic("deploy_facts"),
    topic("index_commands"),
    topic("index_facts"),
    topic("job_calls"),
    topic("replies"),
    TopicDecl {
        retention: Retention::Archived {
            stream_of: StreamOf::WHOLE,
            readers: &[host::PARKED_READER],
        },
        ..topic("parked")
    },
];
pub(crate) const fn id(name: &'static str) -> TopicId {
    TopicId::named(TOPICS, name)
}
const JOBS: TopicId = id("job_calls");
const REPLIES: TopicId = id("replies");
struct NoProjection;
#[async_trait::async_trait]
impl Hint for NoProjection {
    fn topic(&self) -> TopicId {
        id("process_facts")
    }
    fn key(&self, topic: TopicId, part: Partition) -> Route {
        brando_sim::keyed::route(&format!("{topic}/{part}"))
    }
    fn resumed(&self) -> Route {
        brando_sim::keyed::route("resumed")
    }
    async fn heard(&self, _: &InRecord, _: Said<'_>) -> Option<Route> {
        None
    }
}
struct Fold;
impl work::Work for Fold {
    type Event = work::Event<Json>;
    type State = work::State<Json>;
    fn fold(
        prior: Option<&Self::State>,
        event: &Self::Event,
        offset: u64,
        at: i64,
    ) -> Option<Self::State> {
        match work::apply(prior, event, offset, at, brando_crypto::sha256) {
            Ok(work::Change::Changed(next)) => Some(*next),
            _ => None,
        }
    }
    fn group(_: &Self::State) -> Option<std::borrow::Cow<'_, str>> {
        None
    }
}
struct Local {
    broker: Arc<dyn Broker>,
    directory: Arc<Directory>,
    memory: Memory<Held>,
    metrics: Arc<Metrics>,
    pinned: Arc<Pinned>,
    park: Arc<brando::host::park::Store>,
    timer_index: Arc<MemoryTimerIndex>,
    stop: Shutdown,
}
impl Local {
    fn supervisor(
        &self,
    ) -> brando::host::failure::Supervisor<host::Host<Arc<brando::host::park::Store>>> {
        host::parking_in(
            host::supervisor_within(
                self.stop.clone(),
                self.metrics.clone(),
                Arc::new(TokioTimers),
                Arc::new(SystemClock),
                self.memory.clone(),
            ),
            self.park.clone(),
        )
    }
    fn actor<A: Actor>(
        &self,
        group: &'static str,
        commands: TopicId,
        facts: TopicId,
    ) -> Arc<MemoryActorStates> {
        let states = Arc::new(MemoryActorStates::new());
        let uses = brando::actor::host::Uses {
            topics: Topics { commands, facts },
            states: states.clone(),
            timers: self.timer_index.clone(),
            horizon: Duration::from_secs(60),
            retention: niro::on_brando::KindRetention::Forever.retention().unwrap(),
            broker: self.broker.clone(),
            memory: self.memory.clone(),
            holder: Held::Pages,
            time: brando::actor::host::Time::wall(Arc::new(SystemClock)),
            sha256: brando_crypto::sha256,
            directory: self.directory.clone(),
            pinned: self.pinned.clone(),
        };
        let broker = self.broker.clone();
        let supervisor = self.supervisor();
        tokio::spawn(async move {
            if let Err(e) = brando::actor::host::Kinds::new()
                .with::<A, Held>(uses)
                .run(broker, group, WorkerOrdinal::new(0), supervisor)
                .await
            {
                eprintln!("{group} host: {e:?}");
            }
        });
        states
    }
    fn jobs(&self, workers: Workers, metrics: JobMetrics) {
        let broker = self.broker.clone();
        let timers = Arc::new(TokioTimers);
        let ingress = Publisher::new(
            broker.clone(),
            Arc::new(SystemEntropy::new(brando_crypto::fill_random)),
            IngressOpening::of::<Suite>(timers.clone(), Backoff::DEPENDENCY),
            host::unarchived(),
        );
        let uses = brando::actor::effects::Uses {
            topic: JOBS,
            states: Arc::new(MemoryActorStates::new()),
            broker,
            sha256: brando_crypto::sha256,
            clock: Arc::new(SystemClock),
            timers,
            interleave: Arc::new(Uninterleaved),
            ingress,
            shares: self.memory.sharing(Held::Pages, 16 << 20),
            directory: self.directory.clone(),
            backoff: Backoff::DEPENDENCY,
            outcomes: self.metrics.effects.clone(),
        };
        let runner = Arc::new(JobRunner::new(
            workers,
            metrics,
            Arc::new(SystemClock),
            brando::actor::effects::AnswerNeed::of(Duration::from_secs(3600)),
        ));
        let supervisor = self.supervisor();
        tokio::spawn(async move {
            if let Err(e) = brando::actor::effects::run::<Job, Fold, _, _>(
                "jobs",
                WorkerOrdinal::new(0),
                runner,
                uses,
                supervisor,
            )
            .await
            {
                eprintln!("job host: {e:?}");
            }
        });
    }
}
pub fn open(workers: Workers) -> Result<(OnBrando, History)> {
    let topology = Topology::declare(TOPICS, &Counts::default())?;
    let log = Arc::new(MemoryLog::new(&topology, 0));
    let broker = Arc::new(MemoryBroker::new(log.clone(), Arc::new(SystemClock)));
    let settings = NiroSettings {
        deployments: Default::default(),
        rounds: Default::default(),
        retention: NiroRetention::FOREVER,
    };
    let directory = Arc::new(
        settings.configured(
            Directory::default()
                .with(Instances::KIND, id("process_commands"), "processes")
                .with(Tasks::KIND, id("task_commands"), "tasks")
                .with(Cases::KIND, id("case_commands"), "cases")
                .with(Deployments::KIND, id("deploy_commands"), "deployments")
                .with(Correlation::KIND, id("index_commands"), "indexes")
                .with(Job::KIND, JOBS, "jobs")
                .with_reply(REPLIES, wire::REPLIED),
        ),
    );
    let groups = [
        "processes",
        "tasks",
        "cases",
        "deployments",
        "indexes",
        "jobs",
    ];
    let metrics = Arc::new(Metrics::new(
        Declarations::default()
            .groups(groups)
            .modules(groups)
            .topics(TOPICS.iter().map(|d| d.name)),
    ));
    let memory = Memory::new(host::BUDGET);
    let pinned = Arc::new(Pinned::new(
        Arc::new(MemoryObjects::new()),
        brando_crypto::sha256,
        &memory,
        Held::Pages,
    ));
    let host = Local {
        broker: broker.clone(),
        directory: directory.clone(),
        memory,
        metrics,
        pinned: pinned.clone(),
        park: host::store(
            id("parked"),
            topology,
            broker.clone(),
            "studio",
            brando_crypto::sha256,
        ),
        timer_index: Arc::new(MemoryTimerIndex::new()),
        stop: Shutdown::new(),
    };
    let instances =
        host.actor::<Instances>("processes", id("process_commands"), id("process_facts"));
    let tasks = host.actor::<Tasks>("tasks", id("task_commands"), id("task_facts"));
    host.actor::<Correlation>("indexes", id("index_commands"), id("index_facts"));
    host.actor::<Cases>("cases", id("case_commands"), id("case_facts"));
    host.actor::<Deployments>("deployments", id("deploy_commands"), id("deploy_facts"));
    let mut registry = Registry::new(brando_core::series::App::of("hackman"), Arc::default());
    host.jobs(workers, JobMetrics::register(&mut registry));
    let tails = Tails::new(
        broker.clone(),
        Arc::new(NoProjection),
        tokio::sync::watch::channel(0).1,
        Arc::new(TokioTimers),
        WaitCeiling::new(8.try_into()?),
        brando::metrics::requests::TailMetrics::register(&mut registry),
    );
    let asker = Asker::new(
        tails,
        broker,
        directory,
        REPLIES,
        brando::metrics::requests::RequestMetrics::register(&mut registry),
        brando_crypto::fill_random,
    )?;
    Ok((
        OnBrando::new(
            asker,
            pinned,
            Pages { tasks, instances },
            Duration::from_secs(8),
        ),
        History {
            log,
            index: Default::default(),
        },
    ))
}

/// Read-only, incremental index of the preview engine's committed BPMN facts.
pub struct History {
    log: Arc<MemoryLog<bytes::Bytes>>,
    index: std::sync::Mutex<Index>,
}
#[derive(Default)]
struct Index {
    offsets: std::collections::BTreeMap<Partition, u64>,
    events: std::collections::HashMap<String, Vec<serde_json::Value>>,
}
impl History {
    pub fn events(&self, instance: uuid::Uuid) -> Result<serde_json::Value> {
        use brando_core::identity::Identified;
        let key = niro_engine::on_brando::actors::Look {
            instance: instance.to_string(),
        }
        .route();
        let mut index = self.index.lock().unwrap();
        let at = self.log.partition_of(id("process_facts"), &key);
        loop {
            let offset = index
                .offsets
                .get(&at.partition)
                .copied()
                .unwrap_or_default();
            let (page, next) = self.log.read_from(at, offset, 256);
            if next == offset {
                break;
            }
            let updates = page
                .into_iter()
                .map(record_events)
                .collect::<Result<Vec<_>>>()?;
            for (route, events) in updates.into_iter().flatten() {
                index.events.entry(route).or_default().extend(events);
            }
            index.offsets.insert(at.partition, next);
        }
        Ok(serde_json::json!(
            index
                .events
                .get(key.text())
                .map(Vec::as_slice)
                .unwrap_or_default()
        ))
    }
}
type TimelineUpdate = Option<(String, Vec<serde_json::Value>)>;
fn record_events(record: brando_memory::log::Delivered<bytes::Bytes>) -> Result<TimelineUpdate> {
    use niro_engine::on_brando::actors::Recorded;
    let r = InRecord {
        raw_key: Some(bytes::Bytes::from(record.record.key)),
        topic: record.at.topic,
        partition: record.at.partition,
        offset: i64::try_from(record.offset)?.try_into()?,
        timestamp_ms: record.record.timestamp_millis,
        key: None,
        value: record.record.value,
    };
    let (
        route,
        wire::Logged::Fact {
            fact: Recorded::Stepped { changes, .. },
        },
    ) = wire::read_logged::<Recorded>(&r)?
    else {
        return Ok(None);
    };
    let mut written = niro::model::value::Variables::new();
    for change in &changes {
        if let niro::instance::Change::Set(vars) = change {
            written.merge(vars);
        }
    }
    Ok(Some((
        route.text().into(),
        changes
            .into_iter()
            .filter_map(|change| event(change, &written))
            .map(|mut item| {
                item["timestamp_ms"] = r.timestamp_ms.into();
                item
            })
            .collect(),
    )))
}
fn event(
    change: niro::instance::Change,
    written: &niro::model::value::Variables,
) -> Option<serde_json::Value> {
    use niro::{engine::Fact, instance::Change};
    use serde_json::json;
    let Change::Fact(fact) = change else {
        return None;
    };
    Some(match fact {
        Fact::Entered(node) => json!({"node":node,"event":"Entered"}),
        Fact::GatewayDecided { gateway, flow } => {
            json!({"node":gateway,"flow":flow,"event":"Routed"})
        }
        Fact::TaskCompleted(task) => {
            let report = playlet::Binding::new(task.node())
                .ok()
                .and_then(|b| b.report(written).ok().flatten());
            let (outputs, failure) = match report {
                Some(r) => (json!(r.outputs()), r.failure_message().map(str::to_owned)),
                None => (json!(written), None),
            };
            json!({"node":task.node(),"event":"Completed","outputs":outputs,"failure":failure})
        }
        Fact::MessageCorrelated(wait) | Fact::MessageReceived(wait) => {
            json!({"node":wait.node(),"event":"Received","outputs":written})
        }
        _ => return None,
    })
}

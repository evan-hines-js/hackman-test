//! Compare the compiled BPMN to an independent dependency model while Ford
//! changes graph shape, delivery order, results and replay points.
use brando_sim::{
    regression::Regressions,
    run::Turns,
    world::{Digester, World},
};
use brokkr_engine::{process::Process, runtime, workflow::Workflow};
use ford::seed::{ChaCha20Rng, RngCore, Seed, Stream};
use niro::{
    engine::{Input, InstanceState},
    instance::{Change, Rounds, Tokens, decide},
    model::time::Instant,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
enum Action {
    Finish(usize, bool),
    Restore,
    Cancel,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
enum Broken {
    Ready(usize),
    Terminal,
    Duplicate,
    Replay,
    Input,
}
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    Running,
    Cancelled,
    Finished,
}
struct WorkflowWorld {
    process: Process,
    needs: Vec<Vec<usize>>,
    results: Vec<Option<bool>>,
    changes: Vec<Change>,
    tokens: Tokens,
    cancelled: bool,
    turns: i64,
}
impl WorkflowWorld {
    fn apply(&mut self, input: Input) -> bool {
        let at = Instant::from_unix_millis(self.turns).unwrap();
        let Ok(changes) = decide(
            &self.process.definition,
            &self.tokens,
            &input,
            at,
            Rounds::default(),
        ) else {
            return false;
        };
        for change in &changes {
            self.tokens.fold(change);
        }
        self.changes.extend(changes);
        true
    }
    fn ready(&self, i: usize) -> bool {
        !self.cancelled
            && self.results[i].is_none()
            && self.needs[i].iter().all(|&n| self.results[n] == Some(true))
    }
    fn settle_skips(&mut self) {
        for (i, deps) in self.needs.iter().enumerate() {
            if deps.iter().all(|&n| self.results[n].is_some())
                && deps.iter().any(|&n| self.results[n] == Some(false))
            {
                self.results[i] = Some(false);
            }
        }
    }
}
impl World for WorkflowWorld {
    type Action = Action;
    type Violation = Broken;
    type State = Phase;
    type Fault = ();
    const SEEDS: u64 = 32;
    async fn build(seed: Seed, _: Turns<()>) -> Self {
        let mut rng = seed.stream(Stream::new("graph").unwrap());
        let count = 2 + (rng.next_u32() as usize % 7);
        let mut needs = vec![];
        let mut yaml = String::from("jobs:\n");
        for i in 0..count {
            let deps: Vec<_> = (0..i)
                .filter(|_| rng.next_u32().is_multiple_of(3))
                .collect();
            let names = deps
                .iter()
                .map(|d| format!("j{d}"))
                .collect::<Vec<_>>()
                .join(",");
            yaml.push_str(&format!(
                "  j{i}: {{runs-on: local, needs: [{names}], steps: [{{run: echo}}]}}\n"
            ));
            needs.push(deps);
        }
        let plan = Workflow::parse(&yaml).unwrap().plan().unwrap();
        let process = Process::compile(&plan).unwrap();
        let mut world = Self {
            process,
            needs,
            results: vec![None; count],
            changes: vec![],
            tokens: Tokens::new(),
            cancelled: false,
            turns: 0,
        };
        assert!(world.apply(runtime::start(count).unwrap()));
        world
    }
    fn draw(&self, rng: &mut ChaCha20Rng) -> Option<Action> {
        if self.turns >= 36 {
            return None;
        }
        let r = rng.next_u32();
        Some(match r % 16 {
            0 if self.turns > 6 && self.state() == Phase::Running => Action::Cancel,
            1..=3 => Action::Restore,
            _ => Action::Finish(
                rng.next_u32() as usize % self.needs.len(),
                !r.is_multiple_of(5),
            ),
        })
    }
    async fn step(&mut self, action: &Action) -> Result<(), Broken> {
        self.turns += 1;
        match *action {
            Action::Restore => self.tokens = Tokens::replayed(&self.changes),
            Action::Cancel if self.state() == Phase::Running => {
                if !self.apply(Input::Cancel) {
                    return Err(Broken::Input);
                }
                self.cancelled = true;
            }
            Action::Cancel => (),
            Action::Finish(i, success) => {
                let allowed = self.ready(i);
                let accepted = self.apply(runtime::complete(i, success).unwrap());
                if accepted != allowed {
                    return Err(Broken::Duplicate);
                }
                if accepted {
                    self.results[i] = Some(success);
                    self.settle_skips();
                }
            }
        }
        Ok(())
    }
    fn check(&self) -> Result<(), Broken> {
        for i in 0..self.needs.len() {
            if self.tokens.task_open(&runtime::activity(i).unwrap()) != self.ready(i) {
                return Err(Broken::Ready(i));
            }
        }
        if (self.tokens.state() == InstanceState::Active) != (self.state() == Phase::Running) {
            return Err(Broken::Terminal);
        }
        Ok(())
    }
    async fn settled(&mut self) -> Result<(), Broken> {
        if serde_json::to_value(&self.tokens).unwrap()
            != serde_json::to_value(Tokens::replayed(&self.changes)).unwrap()
        {
            return Err(Broken::Replay);
        }
        self.check()
    }
    fn observe(&self, d: &mut Digester) {
        d.write(&self.tokens);
        d.write(&self.results);
    }
    fn state(&self) -> Phase {
        if self.cancelled {
            Phase::Cancelled
        } else if self.results.iter().all(Option::is_some) {
            Phase::Finished
        } else {
            Phase::Running
        }
    }
}
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn bpmn_readiness_matches_dependencies_under_reordered_completions() {
    let suite = Regressions::new(
        "workflow",
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/regressions"),
    )
    .unwrap();
    suite.replay_committed::<WorkflowWorld>().await.unwrap();
    assert!(
        suite
            .explore::<WorkflowWorld>()
            .await
            .unwrap()
            .pinned
            .is_empty()
    );
}

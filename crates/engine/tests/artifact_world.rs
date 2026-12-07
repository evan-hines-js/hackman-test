//! The reference model stores literal block bytes. The real actor catalog
//! stores chunk references and is reconstructed solely from its facts.
use brando_sim::{
    regression::Regressions,
    run::Turns,
    world::{Digester, World},
};
use brokkr_engine::artifacts::{Catalog, Change, Chunk, Write};
use ford::seed::{ChaCha20Rng, RngCore, Seed};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Action {
    Create,
    Stage(u8, u8),
    Commit(u8, u8),
    Finalize,
    Delete,
    Replay,
    LateStage,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Broken {
    Acceptance,
    Manifest,
    Publication,
    Generation,
    Replay,
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    Empty,
    Writing,
    Published,
}
#[derive(Default)]
struct ArtifactWorld {
    actual: Catalog,
    history: Vec<Change>,
    id: i64,
    previous: i64,
    parts: BTreeMap<u8, u8>,
    committed: Option<[u8; 2]>,
    published: bool,
    exists: bool,
    turn: u32,
}
fn chunk(v: u8) -> Chunk {
    Chunk {
        sha: brando_crypto::sha256_hex(&[v]),
        bytes: 1,
    }
}
impl ArtifactWorld {
    fn issue(&mut self, op: Write, expected: bool) -> Result<(), Broken> {
        let answer = self
            .actual
            .write("run", 0, "build", &op, i64::from(self.turn), None);
        if answer.is_ok() != expected {
            return Err(Broken::Acceptance);
        }
        if let Ok((id, edit)) = answer {
            self.id = id;
            if let Some(edit) = edit {
                self.actual.fold("build", &edit);
                self.history.push(edit);
            }
        }
        Ok(())
    }
    fn replay(&self) -> Catalog {
        let mut restored = Catalog::default();
        for event in &self.history {
            restored.fold("build", event);
        }
        restored
    }
}
impl World for ArtifactWorld {
    type Action = Action;
    type Violation = Broken;
    type State = Phase;
    type Fault = ();
    const SEEDS: u64 = 32;
    async fn build(_: Seed, _: Turns<()>) -> Self {
        Self::default()
    }
    fn draw(&self, rng: &mut ChaCha20Rng) -> Option<Action> {
        if self.turn >= 80 {
            return None;
        }
        let x = (rng.next_u32() % 3) as u8;
        let y = (rng.next_u32() % 3) as u8;
        Some(match self.turn {
            0 => Action::Create,
            1 => Action::Stage(0, 1),
            2 => Action::Commit(0, 0),
            3 => Action::Finalize,
            _ => match rng.next_u32() % 10 {
                0 => Action::Create,
                1..=4 => Action::Stage(x, y),
                5 => Action::Commit(x, y),
                6 => Action::Finalize,
                7 => Action::Delete,
                8 => Action::LateStage,
                _ => Action::Replay,
            },
        })
    }
    async fn step(&mut self, a: &Action) -> Result<(), Broken> {
        self.turn += 1;
        let writable = self.exists && !self.published;
        let id = self.id;
        match *a {
            Action::Create => {
                self.issue(Write::Create { expires_ms: None }, !self.published)?;
                if !self.exists && self.previous == self.id {
                    return Err(Broken::Generation);
                }
                self.exists = true;
            }
            Action::Stage(k, v) => {
                self.issue(
                    Write::Stage {
                        id,
                        block: k.to_string(),
                        chunk: chunk(v),
                    },
                    writable,
                )?;
                if writable {
                    self.parts.insert(k, v);
                }
            }
            Action::LateStage => self.issue(
                Write::Stage {
                    id: self.previous,
                    block: "0".into(),
                    chunk: chunk(99),
                },
                false,
            )?,
            Action::Commit(x, y) => {
                let pair = self
                    .parts
                    .get(&x)
                    .zip(self.parts.get(&y))
                    .map(|(a, b)| [*a, *b]);
                let ok = writable && pair.is_some();
                self.issue(
                    Write::Commit {
                        id,
                        blocks: vec![x.to_string(), y.to_string()],
                    },
                    ok,
                )?;
                if ok {
                    self.committed = pair;
                }
            }
            Action::Finalize => {
                let bytes = self.committed.unwrap_or_default();
                let sha = brando_crypto::sha256_hex(&bytes);
                let manifest = bytes.into_iter().map(chunk).collect();
                let ok = self.exists && self.committed.is_some();
                self.issue(Write::Finalize { id, manifest, sha }, ok)?;
                self.published = ok;
            }
            Action::Delete => {
                self.issue(Write::Delete { id }, self.exists)?;
                self.previous = id;
                self.exists = false;
                self.published = false;
                self.committed = None;
                self.parts.clear();
            }
            Action::Replay => self.actual = self.replay(),
        }
        Ok(())
    }
    fn check(&self) -> Result<(), Broken> {
        let entry = self.actual.entries.get("build");
        if entry.is_some() != self.exists
            || entry.is_some_and(|a| a.visible(i64::from(self.turn))) != self.published
        {
            return Err(Broken::Publication);
        }
        let expected = self
            .committed
            .map(|b| b.into_iter().map(chunk).collect::<Vec<_>>());
        if entry.and_then(|a| a.manifest.as_ref()) != expected.as_ref() {
            return Err(Broken::Manifest);
        }
        Ok(())
    }
    async fn settled(&mut self) -> Result<(), Broken> {
        if serde_json::to_value(&self.actual).unwrap()
            != serde_json::to_value(self.replay()).unwrap()
        {
            return Err(Broken::Replay);
        }
        self.check()
    }
    fn observe(&self, d: &mut Digester) {
        d.write(&self.actual);
    }
    fn state(&self) -> Phase {
        if self.published {
            Phase::Published
        } else if self.exists {
            Phase::Writing
        } else {
            Phase::Empty
        }
    }
}
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn finalized_artifact_bytes_survive_retries_replacement_and_replay() {
    let suite = Regressions::new(
        "artifacts",
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/regressions"),
    )
    .unwrap();
    suite.replay_committed::<ArtifactWorld>().await.unwrap();
    assert!(
        suite
            .explore::<ArtifactWorld>()
            .await
            .unwrap()
            .pinned
            .is_empty()
    );
}

//! Repository concurrency is a single FIFO shared by ready jobs and whole runs.
//! Plan all evictions and BPMN transitions in the same actor decision. A restart
//! replays the resulting membership and completion facts without arbitrating again.
use super::*;
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, HeldSize)]
pub struct GroupKey(pub(super) String, pub(super) String);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, HeldSize)]
pub enum Member {
    Run(String),
    Job(JobId),
}

impl Member {
    fn run_id(&self) -> &String {
        match self {
            Self::Run(run) => run,
            Self::Job(job) => &job.run,
        }
    }
}

pub(super) fn holds(
    items: &Items<State>,
    group: Option<&ConcurrencyGroup>,
    member: &Member,
) -> bool {
    group.is_none_or(|g| items.get(State::GROUP, &g.key()).and_then(|q| q.first()) == Some(member))
}

struct Schedule<'a, 's> {
    items: &'a Items<'s, State>,
    runs: BTreeMap<String, Box<Run>>,
    groups: BTreeMap<GroupKey, Vec<Member>>,
    pending: VecDeque<Member>,
    events: Vec<Event>,
    now: i64,
}

pub(super) fn schedule(items: &Items<State>, events: Vec<Event>, now: i64) -> Result<Then<Queue>> {
    let mut plan = Schedule {
        items,
        runs: BTreeMap::new(),
        groups: BTreeMap::new(),
        pending: VecDeque::new(),
        events: Vec::new(),
        now,
    };
    plan.apply(events)?;
    while let Some(member) = plan.pending.pop_front() {
        plan.reconcile(member)?;
    }
    Ok(commit(plan.events))
}

fn commit(events: Vec<Event>) -> Then<Queue> {
    let mut round = Then::new();
    for event in events {
        if let Event::Finished { job, .. } = &event {
            round = round.cancel(Alarm::Lease(job.clone()));
        }
        if let Event::Advanced { run, changes } = &event {
            for resume in changes.iter().filter_map(|change| match change {
                Change::Fact(ProcessFact::Paused { resume, .. }) => Some(resume),
                _ => None,
            }) {
                round = round.timer(Alarm::Continue(run.clone()), resume.unix_millis());
            }
        }
        round = round.fact(event);
    }
    round
}

impl Schedule<'_, '_> {
    fn run(&self, id: &String) -> Result<&Run> {
        self.runs
            .get(id)
            .or_else(|| self.items.get(State::RUN, id))
            .map(Box::as_ref)
            .context("unknown concurrency owner")
    }

    fn apply(&mut self, events: Vec<Event>) -> Result<()> {
        let mut affected = std::collections::BTreeSet::new();
        for event in &events {
            if let Event::Submitted { run, value } = event {
                self.runs.insert(run.clone(), value.clone());
                affected.insert(run.clone());
            } else if let Some((id, change)) = event.run_change() {
                let run = match self.runs.entry(id.clone()) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => entry.insert(
                        self.items
                            .get(State::RUN, id)
                            .context("unknown scheduled run")?
                            .clone(),
                    ),
                };
                change.apply(run);
                affected.insert(id.clone());
            }
        }
        self.events.extend(events);
        self.pending.extend(affected.into_iter().map(Member::Run));
        Ok(())
    }

    fn group(&self, key: &GroupKey) -> &[Member] {
        self.groups
            .get(key)
            .or_else(|| self.items.get(State::GROUP, key))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn reconcile(&mut self, member: Member) -> Result<()> {
        let run = self.run(member.run_id())?;
        let alive = !run.cancelled && run.outcome().is_none();
        let (group, ready) = match &member {
            Member::Run(id) => {
                let ready = alive || run.jobs.iter().any(|j| j.lease.is_some());
                let group = run.group.clone();
                let children: Vec<_> = run
                    .jobs
                    .iter()
                    .enumerate()
                    .filter(|(_, j)| {
                        j.concurrency.is_some()
                            || matches!(j.timing, crate::workflow::JobTiming::Invalid(_))
                    })
                    .map(|(index, _)| {
                        Member::Job(JobId {
                            run: id.clone(),
                            index,
                        })
                    })
                    .collect();
                self.pending.extend(children);
                (group, ready)
            }
            Member::Job(job) => {
                let state = &run.jobs[job.index];
                let active = run.group.as_ref().is_none_or(|g| {
                    self.group(&g.key()).first() == Some(&Member::Run(job.run.clone()))
                });
                let open = alive
                    && active
                    && state.result.is_none()
                    && run.tokens.task_open(&runtime::activity(job.index)?);
                if open && matches!(state.timing, crate::workflow::JobTiming::Invalid(_)) {
                    let events = finished(run, job, Outcome::Failure, &BTreeMap::new(), self.now)?;
                    return self.apply(events);
                }
                (state.concurrency.clone(), state.lease.is_some() || open)
            }
        };
        let Some(group) = group else { return Ok(()) };
        let key = group.key();
        let before = self.group(&key);
        if before.contains(&member) == ready {
            return Ok(());
        }
        let mut next = before.to_vec();
        let evicted = if ready {
            match enqueue(&mut next, member, group.policy) {
                Ok(evicted) => evicted,
                Err(overflow) => return self.cancel(&overflow),
            }
        } else {
            next.retain(|other| other != &member);
            Vec::new()
        };
        // Only workflow ownership gates the eligibility of child groups.
        let promoted = next
            .first()
            .filter(|next| Some(*next) != before.first())
            .cloned();
        self.events.push(Event::GroupChanged {
            key: key.clone(),
            members: next.clone(),
        });
        self.groups.insert(key, next);
        for victim in evicted {
            self.cancel(&victim)?;
        }
        if let Some(run @ Member::Run(_)) = promoted {
            self.pending.push_back(run);
        }
        Ok(())
    }

    fn cancel(&mut self, member: &Member) -> Result<()> {
        let run = self.run(member.run_id())?;
        if run.cancelled || run.outcome().is_some() {
            return Ok(());
        }
        let events = match member {
            Member::Run(id) => cancel_run(id, run, self.now)?,
            Member::Job(id) => {
                let job = &run.jobs[id.index];
                if job.result.is_some() {
                    return Ok(());
                }
                match &job.lease {
                    Some(lease) if lease.delivery == Delivery::Stopping => return Ok(()),
                    Some(lease) => vec![Event::StopQueued {
                        runner: lease.runner.clone(),
                        job: id.clone(),
                    }],
                    None => finished(run, id, Outcome::Cancelled, &BTreeMap::new(), self.now)?,
                }
            }
        };
        self.apply(events)
    }
}

/// A full FIFO rejects the arrival. Superseded members are returned in admission order.
fn enqueue(
    queue: &mut Vec<Member>,
    member: Member,
    policy: GroupPolicy,
) -> Result<Vec<Member>, Member> {
    let keep = match policy {
        GroupPolicy::Queue if queue.len() >= 101 => return Err(member),
        GroupPolicy::Queue => queue.len(),
        GroupPolicy::ReplaceActive | GroupPolicy::ReplacePending => queue.len().min(1),
    };
    let mut evicted = queue.split_off(keep);
    if policy == GroupPolicy::ReplaceActive
        && let Some(active) = queue.first()
    {
        evicted.push(active.clone());
    }
    queue.push(member);
    Ok(evicted)
}

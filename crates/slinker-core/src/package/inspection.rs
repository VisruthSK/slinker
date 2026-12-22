use crate::package::FrozenPackages;
use crate::worker::client::WorkerClient;
use crate::{Error, Result, WorkerExecutable};
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

const RETRY: Duration = Duration::from_millis(1);
const BATCH: usize = 64;

pub(super) struct Slot<V> {
    value: Mutex<Option<std::result::Result<V, String>>>,
    ready: Condvar,
}

impl<V: Clone> Slot<V> {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            value: Mutex::new(None),
            ready: Condvar::new(),
        })
    }

    fn fill(&self, outcome: std::result::Result<V, String>) {
        let mut value = self.value.lock().expect("slot lock");
        if value.is_none() {
            *value = Some(outcome);
        }
        self.ready.notify_all();
    }

    fn peek(&self) -> Option<Result<V>> {
        self.value
            .lock()
            .expect("slot lock")
            .clone()
            .map(|outcome| outcome.map_err(Error::Analysis))
    }

    fn wait_briefly(&self) {
        let value = self.value.lock().expect("slot lock");
        if value.is_none() {
            let _ = self.ready.wait_timeout(value, RETRY).expect("slot wait");
        }
    }
}

#[derive(Debug)]
pub(super) struct Lane {
    client: Mutex<Option<WorkerClient>>,
    id: u64,
}

#[derive(Debug)]
pub(crate) struct Lanes {
    lanes: Vec<Lane>,
    packages: Arc<FrozenPackages>,
    executable: WorkerExecutable,
}

pub(super) struct LaneGuard<'a> {
    guard: MutexGuard<'a, Option<WorkerClient>>,
    lanes: &'a Lanes,
    id: u64,
}

impl LaneGuard<'_> {
    pub(super) fn client(&mut self) -> Result<&mut WorkerClient> {
        if self.guard.is_none() {
            *self.guard = Some(WorkerClient::spawn(
                Arc::clone(&self.lanes.packages),
                self.id,
                &self.lanes.executable,
            )?);
        }
        Ok(self.guard.as_mut().expect("lane client was just spawned"))
    }
}

impl Lanes {
    pub(crate) fn new(
        packages: Arc<FrozenPackages>,
        executable: WorkerExecutable,
        count: usize,
    ) -> Self {
        Self {
            lanes: (0..count.max(1))
                .map(|index| Lane {
                    client: Mutex::new(None),
                    id: index as u64 + 1,
                })
                .collect(),
            packages,
            executable,
        }
    }

    pub(crate) fn prime(&self, client: WorkerClient) {
        *self.lanes[0].client.lock().expect("lane lock") = Some(client);
    }

    pub(super) fn count(&self) -> usize {
        self.lanes.len()
    }

    fn try_lane(&self, index: usize) -> Option<LaneGuard<'_>> {
        let lane = &self.lanes[index % self.lanes.len()];
        lane.client.try_lock().ok().map(|guard| LaneGuard {
            guard,
            lanes: self,
            id: lane.id,
        })
    }

    pub(super) fn idle(&self, preferred: usize) -> Option<LaneGuard<'_>> {
        let mut unstarted = None;
        for offset in 0..self.lanes.len() {
            let Some(lane) = self.try_lane(preferred.wrapping_add(offset)) else {
                continue;
            };
            if lane.guard.is_some() {
                return Some(lane);
            }
            unstarted.get_or_insert(lane);
        }
        unstarted
    }

    pub(super) fn acquire(&self, preferred: usize) -> LaneGuard<'_> {
        self.idle(preferred).unwrap_or_else(|| {
            let lane = &self.lanes[preferred % self.lanes.len()];
            LaneGuard {
                guard: lane.client.lock().expect("lane lock"),
                lanes: self,
                id: lane.id,
            }
        })
    }
}

pub(super) type Execute<'a, Q, V> = &'a dyn Fn(&mut WorkerClient, &[Q]) -> Result<Vec<V>>;

type Pending<Q, V> = Vec<(Q, Arc<Slot<V>>)>;

pub(super) struct Batcher<Q, V> {
    slots: Mutex<HashMap<Q, Arc<Slot<V>>>>,
    pending: Mutex<Pending<Q, V>>,
}

impl<Q: Eq + Hash + Clone, V: Clone> Default for Batcher<Q, V> {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            pending: Mutex::new(Vec::new()),
        }
    }
}

impl<Q: Eq + Hash + Clone, V: Clone> Batcher<Q, V> {
    pub(super) fn known(&self, query: &Q) -> Option<Result<V>> {
        self.slots
            .lock()
            .expect("batcher slots")
            .get(query)
            .and_then(|slot| slot.peek())
    }

    pub(super) fn seed(&self, query: &Q, value: V) {
        let slot = self.slot_for(query).0;
        slot.fill(Ok(value));
    }

    fn slot_for(&self, query: &Q) -> (Arc<Slot<V>>, bool) {
        let mut slots = self.slots.lock().expect("batcher slots");
        match slots.get(query) {
            Some(slot) => (Arc::clone(slot), false),
            None => {
                let slot = Slot::new();
                slots.insert(query.clone(), Arc::clone(&slot));
                (slot, true)
            }
        }
    }

    pub(super) fn submit(&self, query: &Q) -> Arc<Slot<V>> {
        let (slot, fresh) = self.slot_for(query);
        if fresh {
            self.pending
                .lock()
                .expect("batcher pending")
                .push((query.clone(), Arc::clone(&slot)));
        }
        slot
    }

    pub(super) fn drive(
        &self,
        lanes: &Lanes,
        slot: &Slot<V>,
        execute: Execute<'_, Q, V>,
    ) -> Result<V> {
        let start = slot as *const Slot<V> as usize;
        loop {
            if let Some(outcome) = slot.peek() {
                return outcome;
            }
            let guard = lanes.idle(start);
            match guard {
                Some(guard) => self.serve_until(slot, guard, execute),
                None => slot.wait_briefly(),
            }
        }
    }

    pub(super) fn lead(&self, lanes: &Lanes, execute: Execute<'_, Q, V>) {
        let guard = lanes.idle(0);
        if let Some(guard) = guard {
            self.serve(guard, execute);
        }
    }

    fn serve_until(&self, slot: &Slot<V>, mut guard: LaneGuard<'_>, execute: Execute<'_, Q, V>) {
        while slot.peek().is_none() {
            let batch = {
                let mut pending = self.pending.lock().expect("batcher pending");
                if let Some(wanted) = pending
                    .iter()
                    .position(|(_, queued)| std::ptr::eq(Arc::as_ptr(queued), slot))
                {
                    let last = pending.len() - 1;
                    pending.swap(wanted, last);
                }
                Self::take(&mut pending)
            };
            if batch.is_empty() {
                return;
            }
            Self::run(batch, &mut guard, execute);
        }
    }

    fn serve(&self, mut guard: LaneGuard<'_>, execute: Execute<'_, Q, V>) {
        loop {
            let batch = Self::take(&mut self.pending.lock().expect("batcher pending"));
            if batch.is_empty() {
                return;
            }
            Self::run(batch, &mut guard, execute);
        }
    }

    fn take(pending: &mut Pending<Q, V>) -> Pending<Q, V> {
        pending.split_off(pending.len().saturating_sub(BATCH))
    }

    fn run(mut batch: Pending<Q, V>, guard: &mut LaneGuard<'_>, execute: Execute<'_, Q, V>) {
        let queries = batch
            .iter()
            .map(|(query, _)| query.clone())
            .collect::<Vec<_>>();
        let outcome = guard
            .client()
            .and_then(|client| execute(client, &queries))
            .and_then(|values| {
                if values.len() == queries.len() {
                    Ok(values)
                } else {
                    Err(Error::Analysis(
                        "worker answered a different batch size".into(),
                    ))
                }
            });
        match outcome {
            Ok(values) => {
                for ((_, slot), value) in batch.into_iter().zip(values) {
                    slot.fill(Ok(value));
                }
            }
            Err(error) if batch.len() == 1 => batch.remove(0).1.fill(Err(error.to_string())),
            Err(_) => {
                for single in batch {
                    Self::run(vec![single], guard, execute);
                }
            }
        }
    }
}

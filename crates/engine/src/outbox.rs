//! The one road from the engine to the sink.
//!
//! The engine queues an update while it holds its own lock, in the same step as the state change
//! the update reports. The outbox hands updates to the sink in queue order, one at a time. So the
//! sink sees updates in the order the state changed: once a terminal update for a request id is
//! queued (and the request is no longer the open one), no later update for that id can be queued.
//!
//! The engine lock is never held while the sink runs, so a sink may call back into the engine.
//! Such a nested call only queues; the outer delivery hands its updates on after the current one.

use std::collections::{HashMap, VecDeque};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId};

use crate::traits::EventSink;
use crate::Update;

#[derive(Default)]
pub(crate) struct Outbox {
    st: Mutex<State>,
    idle: Condvar,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Update>,
    /// Updates queued so far / handed to the sink so far (sequence numbers).
    queued: u64,
    delivered: u64,
    /// The thread that hands updates to the sink now.
    drainer: Option<ThreadId>,
    /// Per thread: the sequence number of the last update it queued and still waits for.
    waits: HashMap<ThreadId, u64>,
}

/// Clears the drainer also when the sink panics, so the engine is not stuck.
struct DrainGuard<'a> {
    out: &'a Outbox,
    in_flight: bool,
}

impl Drop for DrainGuard<'_> {
    fn drop(&mut self) {
        let mut st = self.out.state();
        if self.in_flight {
            st.delivered += 1;
        }
        st.drainer = None;
        drop(st);
        self.out.idle.notify_all();
    }
}

impl Outbox {
    fn state(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Queue an update. Call it while holding the engine lock, in the step that changes the state.
    pub(crate) fn push(&self, u: Update) {
        let mut st = self.state();
        st.queue.push_back(u);
        st.queued += 1;
        let seq = st.queued;
        st.waits.insert(thread::current().id(), seq);
    }

    /// Hand the queued updates to the sink. Never call it while holding the engine lock.
    /// Returns when every update this thread queued is in the sink, except inside a sink call on
    /// this same thread: there the outer delivery hands them on.
    pub(crate) fn deliver(&self, sink: &dyn EventSink) {
        let me = thread::current().id();
        let mut st = self.state();
        loop {
            let Some(&target) = st.waits.get(&me) else { return };
            if st.delivered >= target {
                st.waits.remove(&me);
                return;
            }
            match st.drainer {
                Some(t) if t == me => return,
                Some(_) => st = self.idle.wait(st).unwrap_or_else(|p| p.into_inner()),
                None => break,
            }
        }
        st.drainer = Some(me);
        let mut guard = DrainGuard { out: self, in_flight: false };
        while let Some(u) = st.queue.pop_front() {
            guard.in_flight = true;
            drop(st);
            sink.emit(u);
            st = self.state();
            guard.in_flight = false;
            st.delivered += 1;
        }
        // The queue is empty: everything this thread queued, nested calls included, is delivered.
        st.waits.remove(&me);
        drop(st);
        drop(guard);
    }
}

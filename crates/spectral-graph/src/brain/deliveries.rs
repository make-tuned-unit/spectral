//! Deferred ledger writes. No caller removes a job while the database
//! operation is in flight. Waiters share the result, including failures.
use super::{Error, SafeRuntime};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

enum Write {
    Running(tokio::task::JoinHandle<anyhow::Result<()>>),
    Finished(Result<(), String>),
}

type Ticket = Arc<Mutex<Write>>;
type Jobs = HashMap<Arc<str>, Ticket>;

#[derive(Default)]
pub(super) struct Deliveries {
    jobs: Arc<Mutex<Jobs>>,
}

impl Deliveries {
    fn lock(&self) -> Result<MutexGuard<'_, Jobs>, Error> {
        self.jobs
            .lock()
            .map_err(|e| Error::Schema(format!("pending deliveries: {e}")))
    }

    pub(super) fn submit(
        &self,
        rt: &SafeRuntime,
        id: &str,
        write: impl Future<Output = anyhow::Result<()>> + Send + 'static,
    ) -> Result<(), Error> {
        let mut jobs = self.lock()?;
        if let Some(existing) = jobs.get(id).cloned() {
            // The occurrence is the idempotency key. Never replace a handle
            // with a retry that could race the original or hide its error.
            drop(jobs);
            return self.join(rt, id, existing);
        }
        let pending = Arc::downgrade(&self.jobs);
        let key: Arc<str> = id.into();
        let task_key = Arc::clone(&key);
        // Registration and successful removal serialize on the map lock.
        // A failed, panicked or cancelled task stays available for inspection.
        let task = rt.spawn(async move {
            write.await?;
            if let Some(jobs) = pending.upgrade() {
                jobs.lock()
                    .map_err(|e| anyhow::anyhow!("pending deliveries: {e}"))?
                    .remove(&task_key);
            }
            Ok(())
        });
        jobs.insert(key, Arc::new(Mutex::new(Write::Running(task))));
        Ok(())
    }

    fn join(&self, rt: &SafeRuntime, id: &str, ticket: Ticket) -> Result<(), Error> {
        // Wait only under the individual ticket lock. The writer itself
        // never needs this lock. Other occurrences can start and finish.
        let mut state = ticket
            .lock()
            .map_err(|e| Error::Schema(format!("delivery {id}: {e}")))?;
        if let Write::Running(handle) = &mut *state {
            let result = rt
                .block_on(handle)
                .map_err(|e| format!("delivery write task {id}: {e}"))
                .and_then(|r| r.map_err(|e| format!("delivery write {id}: {e}")));
            *state = Write::Finished(result);
        }
        if let Write::Finished(Err(error)) = &*state {
            let mut jobs = self.lock()?;
            // Another observer may already have reported this error and a
            // caller may have retried. Never remove a newer attempt.
            if jobs.get(id).is_some_and(|t| Arc::ptr_eq(t, &ticket)) {
                jobs.remove(id);
            }
            return Err(Error::Schema(error.clone()));
        }
        Ok(())
    }

    pub(super) fn wait(&self, rt: &SafeRuntime, id: &str) -> Result<(), Error> {
        let ticket = self.lock()?.get(id).cloned();
        if let Some(ticket) = ticket {
            self.join(rt, id, ticket)?;
        }
        Ok(())
    }

    pub(super) fn flush(&self, rt: &SafeRuntime) -> Result<(), Error> {
        let snapshot: Vec<_> = self
            .lock()?
            .iter()
            .map(|(id, ticket)| (Arc::clone(id), Arc::clone(ticket)))
            .collect();
        let mut first = None;
        for (id, ticket) in snapshot {
            if let Err(e) = self.join(rt, &id, ticket) {
                first.get_or_insert(e);
            }
        }
        first.map_or(Ok(()), Err)
    }

    #[cfg(test)]
    pub(super) fn finished(&self, id: &str) -> bool {
        let ticket = self.lock().unwrap().get(id).cloned();
        ticket.is_some_and(|t| match &*t.lock().unwrap() {
            Write::Running(task) => task.is_finished(),
            Write::Finished(_) => true,
        })
    }

    #[cfg(test)]
    pub(super) fn observers(&self, id: &str) -> Option<usize> {
        self.lock()
            .unwrap()
            .get(id)
            .map(|t| Arc::strong_count(t) - 1)
    }
}

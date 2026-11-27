//! Runs work on the thread that owns a `!Send` value, from handles that are `Send + Sync`.
//!
//! The browser's Matrix client cannot leave the page's one thread, but Bevy resources must be
//! `Send + Sync`. [`LocalActor`] keeps the value on its own thread: callers post a job, the
//! actor hands it a clone of the value and runs the job's future on the thread's executor,
//! and the result comes back over a one-shot channel. Only the jobs and their results cross,
//! never the value.
//!
//! The executor is injected as a spawn function, so the browser passes
//! `wasm_bindgen_futures::spawn_local` and tests pass a single-threaded pool.

use std::future::Future;
use std::pin::Pin;

use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;

/// A future that stays on the thread it was made on.
pub type LocalFuture = Pin<Box<dyn Future<Output = ()> + 'static>>;

type Job<S> = Box<dyn FnOnce(S) -> LocalFuture + Send>;

/// The actor stopped before it could run or finish the job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the thread that owns the value has stopped")]
pub struct ActorStopped;

/// A `Send + Sync` handle to a value of type `S` that lives on one thread.
pub struct LocalActor<S> {
    jobs: mpsc::UnboundedSender<Job<S>>,
}

impl<S> Clone for LocalActor<S> {
    fn clone(&self) -> Self {
        Self {
            jobs: self.jobs.clone(),
        }
    }
}

impl<S: Clone + 'static> LocalActor<S> {
    /// Start the actor over `state`, running its loop and every job with `spawn`. Call it on
    /// the thread that should own `state`.
    pub fn start<Spawn>(state: S, spawn: Spawn) -> Self
    where
        Spawn: Fn(LocalFuture) + Clone + 'static,
    {
        let (jobs, mut queue) = mpsc::unbounded::<Job<S>>();
        let run = spawn.clone();
        spawn(Box::pin(async move {
            while let Some(job) = queue.next().await {
                run(job(state.clone()));
            }
        }));
        Self { jobs }
    }
}

impl<S: 'static> LocalActor<S> {
    /// Run `job` on the actor's thread with a clone of the value, and return what it returns.
    ///
    /// Jobs start in the order they were posted. Dropping the returned future does not
    /// cancel the job.
    ///
    /// # Errors
    /// [`ActorStopped`] when the actor's thread is gone before the job finishes.
    pub fn call<R, F, Fut>(
        &self,
        job: F,
    ) -> impl Future<Output = Result<R, ActorStopped>> + Send + 'static
    where
        R: Send + 'static,
        F: FnOnce(S) -> Fut + Send + 'static,
        Fut: Future<Output = R> + 'static,
    {
        let (reply, result) = oneshot::channel::<R>();
        let posted = self.post(move |state| async move {
            // The caller may have stopped waiting; the job's effects stand regardless.
            drop(reply.send(job(state).await));
        });
        async move {
            if !posted {
                return Err(ActorStopped);
            }
            result.await.map_err(|_| ActorStopped)
        }
    }

    /// Run `job` on the actor's thread and do not wait. Returns whether the actor was there
    /// to take it.
    pub fn post<F, Fut>(&self, job: F) -> bool
    where
        F: FnOnce(S) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + 'static,
    {
        let job: Job<S> = Box::new(move |state| Box::pin(job(state)));
        self.jobs.unbounded_send(job).is_ok()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use futures_channel::oneshot;
    use futures_executor::LocalPool;
    use futures_util::task::LocalSpawnExt;

    use super::{ActorStopped, LocalActor, LocalFuture};

    /// A value that is not `Send`: the actor must never need it to be.
    type Log = Rc<RefCell<Vec<&'static str>>>;

    fn actor(pool: &LocalPool) -> (LocalActor<Log>, Log) {
        let log = Log::default();
        let spawner = pool.spawner();
        let actor = LocalActor::start(Rc::clone(&log), move |future: LocalFuture| {
            spawner.spawn_local(future).expect("the pool is alive");
        });
        (actor, log)
    }

    #[test]
    fn a_job_runs_on_the_value_and_its_result_comes_back() {
        let mut pool = LocalPool::new();
        let (actor, log) = actor(&pool);

        let answer = pool.run_until(actor.call(|log| async move {
            log.borrow_mut().push("ran");
            log.borrow().len()
        }));

        assert_eq!(answer, Ok(1));
        assert_eq!(*log.borrow(), ["ran"]);
    }

    #[test]
    fn jobs_start_in_the_order_they_were_posted() {
        let mut pool = LocalPool::new();
        let (actor, log) = actor(&pool);

        let first = actor.call(|log| async move { log.borrow_mut().push("first") });
        let second = actor.call(|log| async move { log.borrow_mut().push("second") });
        pool.run_until(async {
            first.await.expect("first");
            second.await.expect("second");
        });

        assert_eq!(*log.borrow(), ["first", "second"]);
    }

    #[test]
    fn a_slow_job_does_not_hold_up_or_mix_up_a_later_one() {
        let mut pool = LocalPool::new();
        let (actor, log) = actor(&pool);
        let (open, gate) = oneshot::channel::<()>();

        let slow = actor.call(|log| async move {
            gate.await.expect("gate");
            log.borrow_mut().push("slow done");
            "slow"
        });
        let quick = actor.call(|log| async move {
            log.borrow_mut().push("quick done");
            "quick"
        });
        let (slow_answer, quick_answer) = pool.run_until(async {
            let quick_answer = quick.await;
            open.send(()).expect("slow job waits");
            (slow.await, quick_answer)
        });

        assert_eq!(quick_answer, Ok("quick"));
        assert_eq!(slow_answer, Ok("slow"));
        assert_eq!(*log.borrow(), ["quick done", "slow done"]);
    }

    #[test]
    fn a_posted_job_runs_without_anyone_waiting_for_it() {
        let mut pool = LocalPool::new();
        let (actor, log) = actor(&pool);

        assert!(actor.post(|log| async move { log.borrow_mut().push("posted") }));
        pool.run_until_stalled();

        assert_eq!(*log.borrow(), ["posted"]);
    }

    #[test]
    fn a_stopped_actor_says_so_instead_of_hanging() {
        let pool = LocalPool::new();
        let (actor, _log) = actor(&pool);
        drop(pool);

        let outcome = futures_executor::block_on(actor.call(|_| async { 1 }));

        assert_eq!(outcome, Err(ActorStopped));
        assert!(!actor.post(|_| async {}));
    }
}

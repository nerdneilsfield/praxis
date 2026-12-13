use crate::Result;
use std::{
    io,
    process::{Child, ExitStatus},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    Running,
    Cancelled,
    Completed,
}

struct State {
    phase: Phase,
    groups: Vec<i32>,
}

struct Inner {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Clone)]
pub(crate) struct Cancellation {
    inner: Arc<Inner>,
}

impl Cancellation {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    phase: Phase::Running,
                    groups: Vec::new(),
                }),
                wake: Condvar::new(),
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap()
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.state().phase == Phase::Cancelled
    }

    pub(crate) fn is_completed(&self) -> bool {
        self.state().phase == Phase::Completed
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err("turn cancelled".into())
        } else {
            Ok(())
        }
    }

    /// Move an active turn to cancelled and kill the process groups it has
    /// registered. A turn that has already completed cannot be cancelled.
    pub(crate) fn cancel(&self) -> bool {
        let mut state = self.state();
        if state.phase != Phase::Running {
            return false;
        }
        state.phase = Phase::Cancelled;
        for group in &state.groups {
            kill_group(*group);
        }
        self.inner.wake.notify_all();
        true
    }

    /// Write a successful turn event and close cancellation as one transition.
    /// A cancel either prevents the event or arrives after it and is refused.
    pub(crate) fn commit<T>(&self, write: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut state = self.state();
        if state.phase != Phase::Running {
            return Err("turn cancelled".into());
        }
        let value = write()?;
        state.phase = Phase::Completed;
        self.inner.wake.notify_all();
        Ok(value)
    }

    /// Run a side effect only while the turn is still running.
    pub(crate) fn while_running<T>(&self, run: impl FnOnce() -> Result<T>) -> Result<T> {
        let state = self.state();
        if state.phase != Phase::Running {
            return Err("turn cancelled".into());
        }
        run()
    }

    /// Stop accepting cancellation after the turn has ended, successfully or
    /// not. A late request carrying this turn's id cannot reach a later turn.
    pub(crate) fn close(&self) {
        let mut state = self.state();
        state.phase = Phase::Completed;
        self.inner.wake.notify_all();
    }

    /// Wait briefly for cancellation without blocking the confirmation thread
    /// when the daemon's control connection goes away.
    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        let state = self.state();
        let (state, _) = self
            .inner
            .wake
            .wait_timeout_while(state, timeout, |state| state.phase == Phase::Running)
            .unwrap();
        state.phase == Phase::Cancelled
    }

    fn register(&self, group: i32) -> Result<ProcessGroup> {
        let mut state = self.state();
        if state.phase != Phase::Running {
            drop(state);
            kill_group(group);
            return Err("turn cancelled".into());
        }
        state.groups.push(group);
        Ok(ProcessGroup {
            cancellation: self.clone(),
            group,
        })
    }

    fn kill(&self, group: i32) {
        let state = self.state();
        if state.groups.contains(&group) {
            kill_group(group);
        }
    }
}

/// A live process group. The child stays unreaped while the group is checked
/// for exit, so its id cannot be reused before it is unregistered.
pub(crate) struct ProcessGroup {
    cancellation: Cancellation,
    group: i32,
}

impl ProcessGroup {
    pub(crate) fn new(cancellation: &Cancellation, group: i32) -> Result<Self> {
        cancellation.register(group)
    }

    pub(crate) fn wait(&self, child: &mut Child) -> io::Result<ExitStatus> {
        loop {
            let mut state = self.cancellation.state();
            if let Some(status) = child.try_wait()? {
                state.groups.retain(|group| *group != self.group);
                return Ok(status);
            }
            drop(state);
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub(crate) fn kill(&self) {
        self.cancellation.kill(self.group);
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        let mut state = self.cancellation.state();
        if state.groups.contains(&self.group) {
            kill_group(self.group);
            state.groups.retain(|group| *group != self.group);
        }
    }
}

fn kill_group(group: i32) {
    unsafe {
        libc::killpg(group, libc::SIGKILL);
    }
}

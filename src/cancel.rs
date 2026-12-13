use crate::Result;
use std::{
    io,
    mem::MaybeUninit,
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
        state.groups.clear();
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
        for group in &state.groups {
            kill_group(*group);
        }
        state.groups.clear();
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
            finished: false,
        })
    }

    fn kill(&self, group: i32) {
        let state = self.state();
        if state.groups.contains(&group) {
            kill_group(group);
        }
    }

    fn finish_group(&self, group: i32) {
        let mut state = self.state();
        state.groups.retain(|registered| *registered != group);
        kill_group(group);
    }
}

/// A live process group. The child stays unreaped while the group is checked
/// for exit, so its id cannot be reused before it is unregistered.
pub(crate) struct ProcessGroup {
    cancellation: Cancellation,
    group: i32,
    finished: bool,
}

impl ProcessGroup {
    pub(crate) fn new(cancellation: &Cancellation, group: i32) -> Result<Self> {
        cancellation.register(group)
    }

    pub(crate) fn wait(&self, child: &mut Child) -> io::Result<ExitStatus> {
        loop {
            if self.observe_exit(child)?.is_some() {
                self.cancellation.finish_group(self.group);
                return child.wait();
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub(crate) fn kill(&self) {
        self.cancellation.kill(self.group);
    }

    /// Observe a leader that has exited without reaping it. Until `stop` or
    /// `wait` runs, the unreaped leader keeps its process-group id reserved.
    pub(crate) fn observe_exit(&self, child: &Child) -> io::Result<Option<i64>> {
        let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id() as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == -1 {
            return Err(io::Error::last_os_error());
        }
        let info = unsafe { info.assume_init() };
        let (pid, code, status) = siginfo_fields(&info);
        if pid == 0 {
            return Ok(None);
        }
        Ok(Some(if code == libc::CLD_EXITED {
            i64::from(status)
        } else {
            128 + i64::from(status)
        }))
    }

    /// Kill the whole group before reaping its leader. Keeping the leader
    /// unreaped until the signal is sent prevents its group id from being
    /// reused by an unrelated process.
    pub(crate) fn stop(mut self, child: &mut Child) -> io::Result<ExitStatus> {
        self.cancellation.finish_group(self.group);
        let status = child.wait()?;
        self.finished = true;
        Ok(status)
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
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

#[cfg(target_os = "linux")]
fn siginfo_fields(info: &libc::siginfo_t) -> (libc::pid_t, libc::c_int, libc::c_int) {
    unsafe { (info.si_pid(), info.si_code, info.si_status()) }
}

#[cfg(not(target_os = "linux"))]
fn siginfo_fields(info: &libc::siginfo_t) -> (libc::pid_t, libc::c_int, libc::c_int) {
    (info.si_pid, info.si_code, info.si_status)
}

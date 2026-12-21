use crate::Result;
use std::{
    future::poll_fn,
    io,
    mem::MaybeUninit,
    process::{Child, ExitStatus},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    task::Poll,
    time::{Duration, Instant},
};
use tokio::sync::Notify;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    Running,
    Cancelled,
    Completed,
}

struct State {
    phase: Phase,
    closed: bool,
    groups: Vec<i32>,
    reason: String,
    user_cancelled: bool,
}

struct Inner {
    state: Mutex<State>,
    wake: Condvar,
    notify: Notify,
}

#[derive(Clone)]
pub(crate) struct Cancellation {
    inner: Arc<Inner>,
    ancestors: Arc<Vec<Arc<Inner>>>,
    deadline: Option<Instant>,
}

impl Cancellation {
    pub(crate) fn new() -> Self {
        Self {
            inner: Self::new_inner(),
            ancestors: Arc::new(Vec::new()),
            deadline: None,
        }
    }

    pub(crate) fn follow(&self) -> Self {
        let mut ancestors = self.ancestors.as_ref().clone();
        ancestors.push(self.inner.clone());
        Self {
            inner: Self::new_inner(),
            ancestors: Arc::new(ancestors),
            deadline: self.deadline,
        }
    }

    pub(crate) fn follow_with_deadline(
        &self,
        deadline: Option<Instant>,
    ) -> (Self, Option<Instant>) {
        let mut cancellation = self.follow();
        let deadline = self.deadline.into_iter().chain(deadline).min();
        cancellation.deadline = deadline;
        (cancellation, deadline)
    }

    fn new_inner() -> Arc<Inner> {
        Arc::new(Inner {
            state: Mutex::new(State {
                phase: Phase::Running,
                closed: false,
                groups: Vec::new(),
                reason: "cancelled".into(),
                user_cancelled: false,
            }),
            wake: Condvar::new(),
            notify: Notify::new(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap()
    }

    fn ancestors_running<'a>(
        &'a self,
        state: &MutexGuard<'a, State>,
    ) -> Result<Vec<MutexGuard<'a, State>>> {
        if state.phase != Phase::Running || self.expired() {
            return Err("turn cancelled".into());
        }
        let mut guards = Vec::with_capacity(self.ancestors.len());
        for ancestor in self.ancestors.iter() {
            let guard = ancestor.state.lock().unwrap();
            if guard.phase != Phase::Running {
                return Err("turn cancelled".into());
            }
            guards.push(guard);
        }
        Ok(guards)
    }

    // A child can finish before the parent deadline watcher gets CPU time.
    fn expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    fn cancel_state(&self) -> Phase {
        match self.state().phase {
            Phase::Completed => Phase::Completed,
            Phase::Cancelled => Phase::Cancelled,
            Phase::Running => {
                if self.expired()
                    || self
                        .ancestors
                        .iter()
                        .any(|ancestor| ancestor.state.lock().unwrap().phase == Phase::Cancelled)
                {
                    Phase::Cancelled
                } else {
                    Phase::Running
                }
            }
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel_state() == Phase::Cancelled
    }

    /// Wait until this cancellation (or an ancestor) is cancelled, or its deadline expires.
    pub(crate) async fn cancelled(&self) {
        match self.cancel_state() {
            Phase::Cancelled => return,
            Phase::Completed => std::future::pending::<()>().await,
            Phase::Running => {}
        }
        let mut waiters = Vec::with_capacity(1 + self.ancestors.len());
        loop {
            waiters.push(Box::pin(self.inner.notify.notified()));
            for ancestor in self.ancestors.iter() {
                waiters.push(Box::pin(ancestor.notify.notified()));
            }
            for waiter in &mut waiters {
                waiter.as_mut().enable();
            }
            match self.cancel_state() {
                Phase::Cancelled => return,
                Phase::Completed => std::future::pending::<()>().await,
                Phase::Running => {}
            }
            let wait_any = poll_fn(|cx| {
                for waiter in &mut waiters {
                    if waiter.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(());
                    }
                }
                Poll::Pending
            });
            match self.deadline {
                Some(deadline) => {
                    tokio::select! {
                        () = wait_any => {}
                        () = tokio::time::sleep_until(deadline.into()) => {}
                    }
                }
                None => wait_any.await,
            }
            match self.cancel_state() {
                Phase::Cancelled => return,
                Phase::Completed => std::future::pending::<()>().await,
                Phase::Running => waiters.clear(),
            }
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.state().closed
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
        self.cancel_with("cancelled", false)
    }

    pub(crate) fn cancel_by_user(&self) -> bool {
        self.cancel_with("cancelled", true)
    }

    pub(crate) fn is_user_cancelled(&self) -> bool {
        self.state().user_cancelled
    }

    /// Cancel for a stated reason. The reason is what `turn_cancelled` records.
    pub(crate) fn cancel_because(&self, reason: &str) -> bool {
        self.cancel_with(reason, false)
    }

    fn cancel_with(&self, reason: &str, user: bool) -> bool {
        let mut state = self.state();
        if state.phase != Phase::Running {
            return false;
        }
        state.reason = reason.to_owned();
        state.user_cancelled = user;
        state.phase = Phase::Cancelled;
        for group in &state.groups {
            kill_group(*group);
        }
        state.groups.clear();
        self.inner.wake.notify_all();
        self.inner.notify.notify_waiters();
        true
    }

    /// The reason recorded for a cancellation, including one inherited from
    /// the turn that owns this one.
    pub(crate) fn reason(&self) -> String {
        let state = self.state();
        if state.phase == Phase::Cancelled {
            return state.reason.clone();
        }
        drop(state);
        if self.is_cancelled() {
            "所有者回合已结束".into()
        } else {
            "cancelled".into()
        }
    }

    /// Write a successful turn event and close cancellation as one transition.
    /// A cancel either prevents the event or arrives after it and is refused.
    pub(crate) fn commit<T>(&self, write: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut state = self.state();
        let _ancestors = self.ancestors_running(&state)?;
        let value = write()?;
        state.phase = Phase::Completed;
        state.closed = true;
        self.inner.wake.notify_all();
        Ok(value)
    }

    /// Run a side effect only while the turn is still running.
    pub(crate) fn while_running<T>(&self, run: impl FnOnce() -> Result<T>) -> Result<T> {
        let state = self.state();
        let _ancestors = self.ancestors_running(&state)?;
        run()
    }

    /// Stop accepting cancellation after the turn has ended, successfully or
    /// not. A late request carrying this turn's id cannot reach a later turn.
    pub(crate) fn close(&self) {
        let mut state = self.state();
        if state.phase == Phase::Running {
            let ancestor_cancelled = self
                .ancestors
                .iter()
                .any(|ancestor| ancestor.state.lock().unwrap().phase == Phase::Cancelled);
            if ancestor_cancelled {
                state.reason = "所有者回合已结束".into();
                state.phase = Phase::Cancelled;
            } else if self.expired() {
                state.phase = Phase::Cancelled;
            } else {
                state.phase = Phase::Completed;
            }
        }
        state.closed = true;
        for group in &state.groups {
            kill_group(*group);
        }
        state.groups.clear();
        self.inner.wake.notify_all();
        if state.phase == Phase::Cancelled {
            self.inner.notify.notify_waiters();
        }
    }

    /// Wait briefly for cancellation (including ancestors and deadline) without
    /// blocking the confirmation thread when the daemon's control connection
    /// goes away.
    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        match self.cancel_state() {
            Phase::Cancelled => return true,
            Phase::Completed => return false,
            Phase::Running => {}
        }
        let mut end = Instant::now() + timeout;
        if let Some(deadline) = self.deadline {
            end = end.min(deadline);
        }
        const ANCESTOR_POLL: Duration = Duration::from_millis(25);
        loop {
            let now = Instant::now();
            if now >= end {
                return self.is_cancelled();
            }
            let remaining = end - now;
            let slice = if self.ancestors.is_empty() {
                remaining
            } else {
                remaining.min(ANCESTOR_POLL)
            };
            let state = self.state();
            if state.phase != Phase::Running {
                return state.phase == Phase::Cancelled;
            }
            let (state, _) = self
                .inner
                .wake
                .wait_timeout_while(state, slice, |state| state.phase == Phase::Running)
                .unwrap();
            let phase = state.phase;
            drop(state);
            if phase != Phase::Running {
                return phase == Phase::Cancelled;
            }
            if self.is_cancelled() {
                return true;
            }
        }
    }

    fn register(&self, group: i32) -> Result<()> {
        let mut state = self.state();
        if let Err(error) = self.ancestors_running(&state) {
            drop(state);
            kill_group(group);
            return Err(error);
        }
        state.groups.push(group);
        Ok(())
    }

    fn unregister(&self, group: i32) {
        let mut state = self.state();
        state.groups.retain(|registered| *registered != group);
    }

    fn contains(&self, group: i32) -> bool {
        self.state().groups.contains(&group)
    }

    fn process_cancellation(&self) -> Self {
        self.ancestors.first().map_or_else(
            || self.clone(),
            |ancestor| Self {
                inner: ancestor.clone(),
                ancestors: Arc::new(Vec::new()),
                deadline: self.deadline,
            },
        )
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
        let cancellation = cancellation.process_cancellation();
        cancellation.register(group)?;
        Ok(Self {
            cancellation,
            group,
            finished: false,
        })
    }

    /// Observe a leader that has exited without reaping it. Until stop runs, the unreaped leader keeps its process-group id reserved.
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

    const STOP_WAIT: Duration = Duration::from_secs(2);
    const STOP_POLL: Duration = Duration::from_millis(10);

    /// Kill the whole group before reaping its leader. Keeping the leader
    /// unreaped until the signal is sent prevents its group id from being
    /// reused by an unrelated process. If the process does not exit promptly
    /// after SIGKILL (e.g. kernel uninterruptible sleep), detach a reaper
    /// thread instead of blocking the turn indefinitely.
    pub(crate) fn stop(mut self, mut child: Child) -> io::Result<Option<ExitStatus>> {
        self.cancellation.unregister(self.group);
        self.finished = true;
        kill_group(self.group);
        let deadline = Instant::now() + Self::STOP_WAIT;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Some(status));
            }
            if Instant::now() >= deadline {
                tracing::warn!(
                    group = self.group,
                    pid = child.id(),
                    "process did not exit after SIGKILL; detaching reaper"
                );
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(None);
            }
            std::thread::sleep(Self::STOP_POLL);
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        if self.cancellation.contains(self.group) {
            self.cancellation.unregister(self.group);
            kill_group(self.group);
        }
    }
}

pub(crate) fn kill_group(group: i32) {
    unsafe {
        libc::killpg(group, libc::SIGKILL);
    }
}

/// Ask Linux to send `SIGTERM` to the child if the spawning OS thread exits.
#[cfg(target_os = "linux")]
pub(crate) fn set_pdeathsig(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

/// macOS has no parent-death signal, so the child is left to the cleanup
/// that stops its process group.
#[cfg(not(target_os = "linux"))]
pub(crate) fn set_pdeathsig(_command: &mut std::process::Command) {}

#[cfg(target_os = "linux")]
fn siginfo_fields(info: &libc::siginfo_t) -> (libc::pid_t, libc::c_int, libc::c_int) {
    unsafe { (info.si_pid(), info.si_code, info.si_status()) }
}

#[cfg(not(target_os = "linux"))]
fn siginfo_fields(info: &libc::siginfo_t) -> (libc::pid_t, libc::c_int, libc::c_int) {
    (info.si_pid, info.si_code, info.si_status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::process::{CommandExt, ExitStatusExt},
        process::Command,
    };

    fn spawn_group() -> Child {
        Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap()
    }

    #[test]
    fn cancelling_the_turn_kills_groups_of_nested_executions() {
        let turn = Cancellation::new();
        let (execution, _) = turn.follow_with_deadline(None);
        let mut child = spawn_group();
        let group = ProcessGroup::new(&execution, child.id() as i32).unwrap();
        assert!(turn.cancel());
        assert!(execution.is_cancelled());
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
        drop(group);
        // A group registered after the cancel is killed at once.
        let mut late = spawn_group();
        assert!(ProcessGroup::new(&execution, late.id() as i32).is_err());
        assert_eq!(late.wait().unwrap().signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn a_turn_commits_or_is_cancelled_but_never_both() {
        let committed = Cancellation::new();
        committed.commit(|| Ok(())).unwrap();
        assert!(!committed.cancel());
        assert!(!committed.is_cancelled());

        let cancelled = Cancellation::new();
        assert!(cancelled.cancel());
        assert!(cancelled.commit(|| Ok(())).is_err());
    }

    #[test]
    fn an_expired_deadline_cancels_the_execution_but_not_the_turn() {
        let turn = Cancellation::new();
        let (execution, deadline) = turn.follow_with_deadline(Some(Instant::now()));
        assert!(deadline.is_some());
        assert!(execution.is_cancelled());
        assert!(!turn.is_cancelled());
    }

    #[test]
    fn stopping_a_group_kills_background_members_and_reaps_the_leader() {
        let turn = Cancellation::new();
        let mut leader = Command::new("sh")
            .args(["-c", "sleep 60 & echo $!; wait"])
            .process_group(0)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(leader.stdout.as_mut().unwrap()),
            &mut line,
        )
        .unwrap();
        let background: i32 = line.trim().parse().unwrap();
        let group = ProcessGroup::new(&turn, leader.id() as i32).unwrap();
        assert_eq!(group.observe_exit(&leader).unwrap(), None);
        let status = group
            .stop(leader)
            .unwrap()
            .expect("killed leader should exit");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        // Killed members may linger as zombies until init reaps them.
        let dead = || {
            std::fs::read_to_string(format!("/proc/{background}/stat")).map_or(true, |stat| {
                stat.rsplit(") ").next().is_some_and(|s| s.starts_with('Z'))
            })
        };
        let end = Instant::now() + Duration::from_secs(2);
        while !dead() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(dead());
    }

    #[test]
    fn waiting_returns_when_deadline_expires_or_ancestor_cancels() {
        let turn = Cancellation::new();
        let (execution, _) =
            turn.follow_with_deadline(Some(Instant::now() + Duration::from_millis(30)));
        let started = Instant::now();
        assert!(execution.wait(Duration::from_secs(5)));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!turn.is_cancelled());

        let child = turn.follow();
        let canceller = turn.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            assert!(canceller.cancel());
        });
        let started = Instant::now();
        assert!(child.wait(Duration::from_secs(5)));
        assert!(started.elapsed() < Duration::from_secs(2));
        thread.join().unwrap();

        let done = Cancellation::new();
        done.commit(|| Ok(())).unwrap();
        assert!(!done.wait(Duration::from_secs(5)));
    }
}

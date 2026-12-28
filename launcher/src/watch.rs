// SPDX-License-Identifier: AGPL-3.0-only
//! Says when to look at the session processes again: one of them ended, or
//! published a new status. The window redraws for every message it receives, so
//! looking on a timer would redraw it all day while a desktop is open.
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use iced::Subscription;
use iced::futures::stream::{self, BoxStream, StreamExt};
use rustix::fs::inotify;
use rustix::process::{Pid, PidfdFlags, pidfd_open};
use tokio::io::unix::AsyncFd;

/// How session status files end; their logs are in the same directory.
pub const STATUS_SUFFIX: &str = ".status.json";
/// How often to look when the kernel cannot report the changes.
const FALLBACK: Duration = Duration::from_millis(250);

/// The processes to watch. A different set starts a new watch.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Watch {
    /// Where the sessions publish their status files.
    pub status_dir: PathBuf,
    pub processes: Vec<Process>,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Process {
    pub id: u32,
    /// When a closing process has had long enough.
    pub deadline: Option<Instant>,
}

impl Watch {
    pub fn subscription(self) -> Subscription<()> {
        Subscription::run_with(self, Self::changes)
    }
    pub fn changes(&self) -> BoxStream<'static, ()> {
        match self.events() {
            // Look once after the watches are in place, for anything that changed before.
            Ok(events) => stream::once(async {}).chain(events).boxed(),
            Err(_) => timer(),
        }
    }
    fn events(&self) -> io::Result<BoxStream<'static, ()>> {
        // The timer takes over if the status watch ever fails.
        let mut sources = vec![status_changes(&self.status_dir)?.chain(timer()).boxed()];
        for process in &self.processes {
            sources.extend(exit(process.id)?);
            if let Some(deadline) = process.deadline {
                sources.push(stream::once(tokio::time::sleep_until(deadline.into())).boxed());
            }
        }
        Ok(stream::select_all(sources).boxed())
    }
}

fn timer() -> BoxStream<'static, ()> {
    stream::repeat(()).then(|()| tokio::time::sleep(FALLBACK)).boxed()
}

/// Yields once, when the process ends. Nothing for one that is already gone.
fn exit(id: u32) -> io::Result<Option<BoxStream<'static, ()>>> {
    let pid = i32::try_from(id).ok().and_then(Pid::from_raw);
    let process = match pid.map(|pid| pidfd_open(pid, PidfdFlags::empty())) {
        Some(Ok(process)) => AsyncFd::new(process)?,
        None | Some(Err(rustix::io::Errno::SRCH)) => return Ok(None),
        Some(Err(error)) => return Err(error.into()),
    };
    Ok(Some(
        stream::once(async move {
            let _ = process.readable().await;
        })
        .boxed(),
    ))
}

/// Yields whenever a status file in `dir` is replaced. Ends if watching fails.
fn status_changes(dir: &Path) -> io::Result<impl stream::Stream<Item = ()> + Send + use<>> {
    let events = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC)?;
    inotify::add_watch(
        &events,
        dir,
        inotify::WatchFlags::MOVED_TO | inotify::WatchFlags::CLOSE_WRITE,
    )?;
    Ok(stream::unfold(AsyncFd::new(events)?, |events| async {
        loop {
            let mut ready = events.readable().await.ok()?;
            if let Ok(changed) = ready.try_io(|events| read_changes(events.get_ref())) {
                drop(ready);
                return changed.ok().map(|()| ((), events));
            }
        }
    }))
}

/// Empties the queue. Would block unless a status file was, or might have been, in it.
fn read_changes(events: &OwnedFd) -> io::Result<()> {
    let mut buffer = [MaybeUninit::uninit(); 4096];
    let mut reader = inotify::Reader::new(events, &mut buffer);
    let mut changed = false;
    loop {
        match reader.next() {
            // An event without a name is about the queue or the directory itself.
            Ok(event) => {
                changed |= event
                    .file_name()
                    .is_none_or(|name| name.to_bytes().ends_with(STATUS_SUFFIX.as_bytes()));
            }
            Err(rustix::io::Errno::AGAIN) if changed => return Ok(()),
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::{Child, Command, Stdio};

    use tokio::time::timeout;

    use super::*;

    const SOON: Duration = Duration::from_secs(10);
    /// Longer than the fallback timer, which must not be what reports a change.
    const QUIET: Duration = Duration::from_millis(600);

    fn block_on(test: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test);
    }
    /// Runs until its standard input closes, as a session does.
    fn process() -> Child {
        Command::new("cat").stdin(Stdio::piped()).spawn().unwrap()
    }
    fn watch(dir: &Path, child: &Child, deadline: Option<Instant>) -> BoxStream<'static, ()> {
        Watch {
            status_dir: dir.to_owned(),
            processes: vec![Process {
                id: child.id(),
                deadline,
            }],
        }
        .changes()
    }

    #[test]
    fn reports_a_new_status_and_the_end_of_a_process_and_nothing_else() {
        block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let mut child = process();
            let mut changes = watch(dir.path(), &child, None);
            assert_eq!(timeout(SOON, changes.next()).await, Ok(Some(())), "the first look");
            assert!(timeout(QUIET, changes.next()).await.is_err(), "nothing changed");

            fs::write(dir.path().join("session-1.log"), "a line").unwrap();
            fs::write(dir.path().join("session-1.status.tmp"), "{}").unwrap();
            assert!(
                timeout(QUIET, changes.next()).await.is_err(),
                "only a status file counts"
            );
            fs::rename(
                dir.path().join("session-1.status.tmp"),
                dir.path().join("session-1.status.json"),
            )
            .unwrap();
            assert_eq!(timeout(SOON, changes.next()).await, Ok(Some(())), "a new status");

            drop(child.stdin.take());
            assert_eq!(timeout(SOON, changes.next()).await, Ok(Some(())), "the end");
            child.wait().unwrap();
            assert!(
                timeout(QUIET, changes.next()).await.is_err(),
                "the end is reported once"
            );
        });
    }

    #[test]
    fn a_process_that_does_not_close_is_looked_at_when_its_time_is_up() {
        block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let mut child = process();
            let deadline = Instant::now() + QUIET;
            let mut changes = watch(dir.path(), &child, Some(deadline));
            assert_eq!(timeout(SOON, changes.next()).await, Ok(Some(())), "the first look");
            assert_eq!(timeout(SOON, changes.next()).await, Ok(Some(())), "the deadline");
            assert!(Instant::now() >= deadline);
            child.kill().unwrap();
            assert_eq!(timeout(SOON, changes.next()).await, Ok(Some(())), "the end");
            child.wait().unwrap();
        });
    }

    #[test]
    fn looks_on_a_timer_when_changes_cannot_be_watched() {
        block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let mut child = process();
            let mut changes = watch(&dir.path().join("missing"), &child, None);
            for _ in 0..3 {
                assert_eq!(timeout(SOON, changes.next()).await, Ok(Some(())));
            }
            child.kill().unwrap();
            child.wait().unwrap();
        });
    }
}

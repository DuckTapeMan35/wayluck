//! wayluck's portal backend: xdg-desktop-portal-wlr, started by wayluck
//! itself over a Wayland connection of its own, which makes it the one
//! client that may capture the screen (see capture::guard). Nothing else
//! can, the same program started by anyone else included: the connection
//! is the credential, and only wayluck hands it out.

use super::{programs, session_env};
use crate::{Wayluck, state::ClientState};
use rustix::io::{FdFlags, fcntl_setfd};
use smithay::reexports::calloop::{
    channel::{self, Event},
    timer::{TimeoutAction, Timer},
};
use std::{
    io,
    os::{
        fd::{AsRawFd, BorrowedFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// Where distributions put xdg-desktop-portal-wlr ($WAYLUCK_PORTAL first).
const PLACES: [&str; 2] = [
    "/usr/libexec/xdg-desktop-portal-wlr",
    "/usr/lib/xdg-desktop-portal-wlr",
];

/// How long after it stops before it's started again.
const AGAIN_AFTER: Duration = Duration::from_secs(1);

fn program() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WAYLUCK_PORTAL") {
        return Some(path.into());
    }
    PLACES.iter().map(PathBuf::from).find(|p| p.is_file())
}

impl Wayluck {
    /// Start the portal backend, replacing any already running: until it
    /// is, nothing may capture the screen.
    pub fn start_portal(&mut self) {
        let Some(program) = program() else {
            return tracing::warn!(
                "no xdg-desktop-portal-wlr (set WAYLUCK_PORTAL): nothing may capture the screen"
            );
        };
        if let Err(e) = self.spawn_portal(&program) {
            tracing::warn!("couldn't start {}: {e}", program.display());
        }
    }

    fn spawn_portal(&mut self, program: &Path) -> io::Result<()> {
        let (ours, theirs) = UnixStream::pair()?;
        let trusted = ClientState {
            captures: true,
            ..Default::default()
        };
        self.display_handle
            .insert_client(ours, Arc::new(trusted))
            .map_err(io::Error::other)?;
        let fd = theirs.as_raw_fd();
        let mut command = programs::command(program);
        // -r: take over from one D-Bus started already, which can't
        // capture anything anyway.
        command
            .arg("-r")
            .envs(session_env(self))
            .env("WAYLAND_SOCKET", fd.to_string());
        // SAFETY: runs in the child between fork and exec, where only
        // async-signal-safe calls may be made: fcntl is one system call on
        // an fd the parent keeps open until spawn returns. libwayland closes
        // it on exec again once connected, so its children don't get it.
        unsafe {
            command.pre_exec(move || {
                let fd = BorrowedFd::borrow_raw(fd);
                fcntl_setfd(fd, FdFlags::empty()).map_err(io::Error::from)
            });
        }
        let mut child = command.spawn()?;
        drop(theirs);
        tracing::info!("portal backend started: {}", program.display());

        // It stopping (replaced, or crashed): started again, after a while.
        let (told, heard) = channel::channel::<()>();
        std::thread::spawn(move || {
            match child.wait() {
                Ok(status) => tracing::warn!("portal backend stopped: {status}"),
                Err(e) => tracing::warn!("portal backend: {e}"),
            }
            let _ = told.send(());
        });
        let program = program.to_path_buf();
        self.loop_handle
            .insert_source(heard, move |event, _, state| {
                if let Event::Msg(()) = event {
                    let program = program.clone();
                    let again = Timer::from_duration(AGAIN_AFTER);
                    let restart = state.loop_handle.insert_source(again, move |_, _, state| {
                        if let Err(e) = state.spawn_portal(&program) {
                            tracing::warn!("couldn't start {} again: {e}", program.display());
                        }
                        TimeoutAction::Drop
                    });
                    if let Err(e) = restart {
                        tracing::warn!("can't start the portal backend again: {e}");
                    }
                }
            })
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(())
    }
}

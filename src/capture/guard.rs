use crate::{Wayluck, entities::WindowId, state::ClientState};
use smithay::{
    output::Output,
    reexports::wayland_server::{Client, backend::ClientId},
};
use std::{
    sync::atomic::{AtomicU8, Ordering},
    time::{Duration, Instant},
};

/// How captures are guarded.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Guard {
    /// Only the portal backend, and only what was chosen: always, outside
    /// the test harness.
    On = 0,
    /// Anyone may capture anything: the test harness's default, since its
    /// screenshots come from an ordinary client.
    Off = 1,
    /// Any client sees the protocols, but only what was chosen may be
    /// captured: for testing grants without a portal backend.
    GrantsOnly = 2,
}

static GUARD: AtomicU8 = AtomicU8::new(Guard::On as u8);

fn guard() -> Guard {
    match GUARD.load(Ordering::Relaxed) {
        1 => Guard::Off,
        2 => Guard::GrantsOnly,
        _ => Guard::On,
    }
}

/// How long a choice waits for its first capture before it lapses.
const CLAIM_PATIENCE: Duration = Duration::from_secs(10);

/// How long a claimed choice lasts without being captured (a paused
/// stream): after that, sharing it again means choosing it again.
const IDLE_PATIENCE: Duration = Duration::from_secs(30);

/// Only the test harness changes it.
#[cfg_attr(not(feature = "test-harness"), allow(dead_code))]
pub fn set_guard(to: Guard) {
    GUARD.store(to as u8, Ordering::Relaxed);
}

/// What a choice lets be captured.
#[derive(Clone, PartialEq, Debug)]
pub enum Granted {
    Output(Output),
    Window(WindowId),
}

pub struct Grant {
    what: Granted,
    /// Who captures it, once someone has.
    by: Option<ClientId>,
    /// When it was chosen, or last captured.
    last: Instant,
}

impl Grant {
    fn alive(&self, now: Instant) -> bool {
        let patience = if self.by.is_some() {
            IDLE_PATIENCE
        } else {
            CLAIM_PATIENCE
        };
        now - self.last <= patience
    }
}

/// May client see the capture protocols? Only wayluck's portal backend
/// (or anyone, in the test harness).
pub fn may_see(client: &Client) -> bool {
    guard() != Guard::On
        || client
            .get_data::<ClientState>()
            .is_some_and(|state| state.captures)
}

impl Wayluck {
    /// The user chose what in the picker: it may be captured, once.
    pub fn grant_capture(&mut self, what: Granted) {
        tracing::info!("capture granted: {what:?}");
        self.capture_grants.push(Grant {
            what,
            by: None,
            last: Instant::now(),
        });
    }

    /// May client capture what now? Only with a grant: one it claimed
    /// already, or one nobody has yet (which it claims).
    pub fn may_capture(&mut self, client: &Client, what: &Granted) -> bool {
        if guard() == Guard::Off {
            return true;
        }
        if !may_see(client) {
            return false;
        }
        let now = Instant::now();
        self.capture_grants.retain(|g| g.alive(now));
        let id = client.id();
        let mine = (self.capture_grants.iter_mut())
            .filter(|g| &g.what == what)
            .find(|g| g.by.as_ref().is_none_or(|by| *by == id));
        match mine {
            Some(grant) => {
                grant.by = Some(id);
                grant.last = now;
                true
            }
            None => {
                tracing::warn!("capture of {what:?} refused: not chosen in the picker");
                false
            }
        }
    }
}

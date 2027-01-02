use super::protocol::{
    wayluck_wm_manager_v1::WayluckWmManagerV1,
    wayluck_wm_transaction_v1::{self, WayluckWmTransactionV1},
    wayluck_wm_window_v1,
};
use crate::{
    Wayluck,
    entities::outlines::OutlineChange,
    render::{blur::Mode, shadow::Spec},
    windows::{Change, Curve, Setting, Spring, WindowChange},
};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, Resource, WEnum,
};
use std::{
    sync::{Mutex, MutexGuard},
    time::Duration,
};

pub struct Transaction {
    manager: WayluckWmManagerV1,
    pending: Mutex<Pending>,
}

#[derive(Default)]
struct Pending {
    changes: Vec<Change>,
    instant: bool,
    committed: bool,
}

impl Transaction {
    pub(super) fn new(manager: &WayluckWmManagerV1) -> Self {
        Self {
            manager: manager.clone(),
            pending: Mutex::default(),
        }
    }

    /// What it has so far, unless it's committed: then that's an error.
    fn open(&self, transaction: &WayluckWmTransactionV1) -> Option<MutexGuard<'_, Pending>> {
        let pending = self.pending.lock().unwrap();
        if pending.committed {
            transaction.post_error(
                wayluck_wm_transaction_v1::Error::AlreadyCommitted,
                "a change or commit after commit",
            );
            return None;
        }
        Some(pending)
    }
}

pub(super) fn add(transaction: &WayluckWmTransactionV1, change: Change) {
    let pending = transaction
        .data::<Transaction>()
        .and_then(|t| t.open(transaction));
    if let Some(mut pending) = pending {
        pending.changes.push(change);
    }
}

impl Dispatch<WayluckWmTransactionV1, Transaction> for Wayluck {
    fn request(
        state: &mut Self,
        _client: &Client,
        transaction: &WayluckWmTransactionV1,
        request: wayluck_wm_transaction_v1::Request,
        data: &Transaction,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wayluck_wm_transaction_v1::Request::Destroy => {}
            wayluck_wm_transaction_v1::Request::Instant => {
                if let Some(mut pending) = data.open(transaction) {
                    pending.instant = true;
                }
            }
            wayluck_wm_transaction_v1::Request::Commit => commit(state, transaction, data),
        }
    }
}

fn commit(state: &mut Wayluck, transaction: &WayluckWmTransactionV1, data: &Transaction) {
    let Some(mut pending) = data.open(transaction) else {
        return;
    };
    pending.committed = true;
    let mut changes = std::mem::take(&mut pending.changes);
    if pending.instant {
        let instant: Vec<_> = (changes.iter())
            .filter_map(|c| match c {
                Change::Window(id, WindowChange::Place(..) | WindowChange::LeaveTo(..)) => {
                    Some(Change::Window(*id, WindowChange::Instant))
                }
                Change::Outline(id, OutlineChange::Place(..) | OutlineChange::LeaveTo(_)) => {
                    Some(Change::Outline(*id, OutlineChange::Instant))
                }
                _ => None,
            })
            .collect();
        changes.extend(instant);
    }
    drop(pending);
    let result = if state.wm.manager.as_ref() == Some(&data.manager) {
        state.apply(changes, transaction.clone())
    } else {
        Err("not from the window manager")
    };
    if let Err(why) = result {
        transaction.failed(why.into());
    }
}

pub(super) fn spec(blur: u32, spread: i32, x: i32, y: i32, color: u32) -> Spec {
    Spec {
        blur,
        spread,
        offset: (x, y).into(),
        color,
    }
}

pub(super) fn spring(
    transaction: &WayluckWmTransactionV1,
    stiffness: f64,
    damping: f64,
) -> Option<Setting> {
    let Some(spring) = Spring::new(stiffness, damping) else {
        transaction.post_error(
            wayluck_wm_transaction_v1::Error::InvalidSpring,
            "a spring's stiffness is below 0, or its damping isn't above 0",
        );
        return None;
    };
    Some(Setting::Spring(spring))
}

pub(super) fn curve_setting(
    transaction: &WayluckWmTransactionV1,
    duration: u32,
    curve: &[u8],
) -> Option<Setting> {
    let (floats, rest) = curve.as_chunks::<4>();
    let samples = floats.iter().map(|f| f32::from_ne_bytes(*f));
    let curve = Curve::new(samples.collect()).filter(|_| rest.is_empty());
    let Some(curve) = curve else {
        transaction.post_error(
            wayluck_wm_transaction_v1::Error::InvalidCurve,
            "the curve isn't 2 to 1024 floats, all numbers",
        );
        return None;
    };
    let duration = Duration::from_millis(duration.into());
    Some(Setting::Curve { duration, curve })
}

pub(super) fn mode_of(blur: WEnum<wayluck_wm_window_v1::Blur>) -> Mode {
    match blur.into_result() {
        Ok(wayluck_wm_window_v1::Blur::Client) => Mode::Client,
        Ok(wayluck_wm_window_v1::Blur::Off) => Mode::Off,
        Ok(wayluck_wm_window_v1::Blur::On) => Mode::On,
        Err(_) => Mode::Client,
    }
}

use std::{collections::HashMap, future::poll_fn, os::fd::OwnedFd, pin::Pin};
use zbus::{
    Connection, ObjectPath, OwnedObjectPath, Proxy,
    export::futures_core::Stream as _,
    wire::{OwnedVariant, Variant},
};

const MONITOR: u32 = 1;
const WINDOW: u32 = 2;
const CURSOR_HIDDEN: u32 = 1;
const CANCELLED: u32 = 1;

pub struct Shared {
    pub streams: Vec<Stream>,
    _bus: Connection,
}

#[derive(Debug)]
pub struct Stream {
    pub node: u32,
    pub at: Option<(i32, i32)>,
    pub size: Option<(i32, i32)>,
}

type Results = HashMap<String, OwnedVariant>;

pub fn share() -> Option<(Shared, OwnedFd)> {
    match zbus::block_on(ask()) {
        Ok(Some((shared, pipewire))) => {
            tracing::info!("X screen: shared {:?}", shared.streams);
            Some((shared, pipewire))
        }
        Ok(None) => {
            tracing::info!("X screen: nothing shared");
            None
        }
        Err(e) => {
            tracing::warn!("X screen: can't ask the portal: {e}");
            None
        }
    }
}

async fn ask() -> zbus::Result<Option<(Shared, OwnedFd)>> {
    let bus = Connection::session().await?;
    let portal = Proxy::new(
        &bus,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.ScreenCast",
    )
    .await?;
    let options = HashMap::from([("session_handle_token", Variant::from("wayluck"))]);
    let create = async |o| portal.call("CreateSession", &(o,)).await;
    let Some(created) = request(&bus, "create", options, create).await? else {
        return Ok(None);
    };
    let session = created.get("session_handle").and_then(path_of);
    let Some(session) = session else {
        return Err(zbus::Error::Failure("no session handle".into()));
    };
    let cursors: u32 = portal
        .get_property("AvailableCursorModes")
        .await
        .unwrap_or(0);
    let mut options = HashMap::from([
        ("types", Variant::from(MONITOR | WINDOW)),
        ("multiple", Variant::from(true)),
    ]);
    if cursors & CURSOR_HIDDEN != 0 {
        options.insert("cursor_mode", Variant::from(CURSOR_HIDDEN));
    }
    let select = async |o| portal.call("SelectSources", &(&session, o)).await;
    if request(&bus, "select", options, select).await?.is_none() {
        return Ok(None);
    }
    let start = async |o| portal.call("Start", &(&session, "", o)).await;
    let Some(started) = request(&bus, "start", HashMap::new(), start).await? else {
        return Ok(None);
    };
    let streams = started.get("streams").map(|s| s.try_clone());
    let streams = streams.transpose()?.map(Vec::try_from).transpose()?;
    let streams: Vec<(u32, Results)> = streams.unwrap_or_default();
    let streams = (streams.into_iter())
        .map(|(node, properties)| Stream {
            node,
            at: properties.get("position").and_then(pair),
            size: properties.get("size").and_then(pair),
        })
        .collect();
    let empty: HashMap<&str, Variant> = HashMap::new();
    let fd: zbus::OwnedFd = portal
        .call("OpenPipeWireRemote", &(&session, empty))
        .await?;
    let shared = Shared { streams, _bus: bus };
    Ok(Some((shared, fd.into())))
}

async fn request<'a>(
    bus: &Connection,
    token: &'a str,
    mut options: HashMap<&'a str, Variant<'a>>,
    call: impl AsyncFnOnce(HashMap<&'a str, Variant<'a>>) -> zbus::Result<OwnedObjectPath>,
) -> zbus::Result<Option<Results>> {
    let sender = bus
        .unique_name()
        .map(|n| n.trim_start_matches(':').replace('.', "_"));
    let path = format!(
        "/org/freedesktop/portal/desktop/request/{}/{token}",
        sender.unwrap_or_default()
    );
    let answer = Proxy::new(
        bus,
        "org.freedesktop.portal.Desktop",
        path,
        "org.freedesktop.portal.Request",
    )
    .await?;
    // Listened for before it's asked, so the answer can't be missed.
    let mut answers = answer.receive_signal("Response").await?;
    options.insert("handle_token", Variant::from(token));
    call(options).await?;
    let answer = poll_fn(|cx| Pin::new(&mut answers).poll_next(cx)).await;
    let Some(answer) = answer else {
        return Err(zbus::Error::Failure("the portal went".into()));
    };
    let (response, results): (u32, Results) = answer.body().deserialize()?;
    match response {
        0 => Ok(Some(results)),
        CANCELLED => Ok(None),
        _ => Err(zbus::Error::Failure(format!("{token} failed"))),
    }
}

fn path_of(value: &OwnedVariant) -> Option<ObjectPath<'static>> {
    match &**value {
        Variant::Str(s) => ObjectPath::try_from(s.to_string()).ok(),
        Variant::ObjectPath(p) => Some(p.to_owned()),
        _ => None,
    }
}

fn pair(value: &OwnedVariant) -> Option<(i32, i32)> {
    <(i32, i32)>::try_from(value.try_clone().ok()?).ok()
}

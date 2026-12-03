use std::{
    collections::HashMap,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
};
use zbus::{
    Connection, OwnedFd, OwnedObjectPath,
    connection::Builder,
    message::Header,
    object_server::SignalEmitter,
    wire::{OwnedVariant, Variant},
};

pub type Stream = (u32, (i32, i32), (i32, i32));

pub struct Portal {
    bus: Child,
    _connection: Connection,
    pub asked: Arc<Mutex<u32>>,
}

#[derive(Clone)]
struct ScreenCast {
    streams: Option<Vec<Stream>>,
    asked: Arc<Mutex<u32>>,
}

impl Portal {
    pub fn start(dir: &Path, streams: Option<Vec<Stream>>) -> Portal {
        let socket = dir.join("bus");
        let address = format!("unix:path={}", socket.display());
        let bus = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile"])
            .arg(format!("--address={address}"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("can't start dbus-daemon");
        super::wait_for(|| socket.exists().then_some(()), "the bus");
        let asked = Arc::new(Mutex::new(0));
        let screen_cast = ScreenCast {
            streams,
            asked: asked.clone(),
        };
        let connection = super::wait_for(
            || {
                let builder = Builder::address(address.as_str())
                    .name("org.freedesktop.portal.Desktop")
                    .serve_at("/org/freedesktop/portal/desktop", screen_cast.clone());
                zbus::block_on(builder.build()).ok()
            },
            "the portal",
        );
        Portal {
            bus,
            _connection: connection,
            asked,
        }
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        let _ = self.bus.kill();
        let _ = self.bus.wait();
    }
}

type Options = HashMap<String, OwnedVariant>;

#[zbus::interface(name = "org.freedesktop.portal.ScreenCast")]
impl ScreenCast {
    #[zbus(property)]
    fn available_cursor_modes(&self) -> u32 {
        7
    }

    async fn create_session(
        &self,
        options: Options,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> OwnedObjectPath {
        let session = Variant::from("/org/freedesktop/portal/desktop/session/1/wayluck");
        let results = HashMap::from([("session_handle", session)]);
        answer(&header, &emitter, &options, 0, results).await
    }

    async fn select_sources(
        &self,
        _session: OwnedObjectPath,
        options: Options,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> OwnedObjectPath {
        *self.asked.lock().unwrap() += 1;
        answer(&header, &emitter, &options, 0, HashMap::new()).await
    }

    async fn start(
        &self,
        _session: OwnedObjectPath,
        _parent: String,
        options: Options,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> OwnedObjectPath {
        let Some(streams) = &self.streams else {
            return answer(&header, &emitter, &options, 1, HashMap::new()).await;
        };
        let streams: Vec<(u32, HashMap<&str, Variant>)> = (streams.iter())
            .map(|&(node, at, size)| {
                let properties = HashMap::from([
                    ("position", Variant::from(at)),
                    ("size", Variant::from(size)),
                ]);
                (node, properties)
            })
            .collect();
        let results = HashMap::from([("streams", Variant::from(streams))]);
        answer(&header, &emitter, &options, 0, results).await
    }

    fn open_pipe_wire_remote(&self, _session: OwnedObjectPath, _options: Options) -> OwnedFd {
        let memory = rustix::fs::memfd_create("pipewire", rustix::fs::MemfdFlags::CLOEXEC);
        memory.unwrap().into()
    }
}

async fn answer(
    header: &Header<'_>,
    emitter: &SignalEmitter<'_>,
    options: &Options,
    response: u32,
    results: HashMap<&str, Variant<'_>>,
) -> OwnedObjectPath {
    let sender = header
        .sender()
        .unwrap()
        .trim_start_matches(':')
        .replace('.', "_");
    let token = options.get("handle_token").unwrap();
    let token: &str = token.downcast_ref().unwrap();
    let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let path = OwnedObjectPath::try_from(path).unwrap();
    let request = SignalEmitter::new(emitter.connection(), path.clone()).unwrap();
    request
        .emit(
            "org.freedesktop.portal.Request",
            "Response",
            &(response, results),
        )
        .await
        .unwrap();
    path
}

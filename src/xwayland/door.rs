use super::{
    requests::{Heard, Known, Requests, u16_at},
    stand_in::StandIn,
};
use crate::Wayluck;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use smithay::reexports::{
    calloop::{
        Interest, LoopHandle, Mode, PostAction, RegistrationToken,
        channel::{self, Event, Sender},
        generic::Generic,
        timer::{TimeoutAction, Timer},
    },
    x11rb::{
        connection::Connection as _,
        protocol::xproto::{AtomEnum, ConnectionExt as _},
        rust_connection::{DefaultStream, RustConnection},
    },
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, IoSlice, IoSliceMut, Read, Write},
    mem::MaybeUninit,
    net::Shutdown,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixListener, UnixStream},
    },
    thread,
    time::Duration,
};

/// How many X displays there are to choose from.
pub(super) const DISPLAYS: u32 = 33;

/// The most file descriptors one read brings (X sends a few at a time).
const MOST_FDS: usize = 16;

/// The kind of cookie Xwayland asks for.
const COOKIE_NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";

/// How long Xwayland runs with no X program connected, by default.
const IDLE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
struct Key {
    cookie: [u8; 16],
}

enum Said {
    Ready(Option<Known>),
    Heard(Heard),
    Left,
}

/// The display, and who's waiting at it.
pub struct Door {
    number: u32,
    waiting: Vec<UnixStream>,
    xwayland: Option<u32>,
    open: bool,
    known: Option<Known>,
    started: bool,
    programs: usize,
    idle_after: Duration,
    idle: Option<RegistrationToken>,
    said: Sender<Said>,
    key: Option<Key>,
    authority: Option<OwnedFd>,
    _lock: Lock,
}

struct Reader {
    requests: Requests,
    said: Sender<Said>,
    stand_in: StandIn,
}

#[derive(Clone, Copy)]
pub(super) struct Way {
    xwayland: u32,
    key: Option<Key>,
}

impl Wayluck {
    pub fn open_x_door(&mut self, handle: &LoopHandle<'static, Wayluck>) {
        let opened = (0..DISPLAYS).find_map(|n| {
            let claimed = claim(n)?;
            Some((n, claimed, Lock::take(n)?))
        });
        let Some((number, claimed, lock)) = opened else {
            return tracing::warn!("no X clients: every X display is taken");
        };
        let path = format!("/tmp/.X11-unix/X{number}");
        let listeners = [UnixListener::bind(&path), Ok(claimed)];
        for listener in listeners {
            let listener = match listener.and_then(|l| l.set_nonblocking(true).map(|_| l)) {
                Ok(listener) => listener,
                Err(e) => return tracing::warn!("no X clients: can't listen on :{number}: {e}"),
            };
            let source = Generic::new(listener, Interest::READ, Mode::Level);
            let inserted = handle.insert_source(source, |_, listener, state| {
                while let Ok((stream, _)) = listener.accept() {
                    state.x_knock(stream);
                }
                Ok(PostAction::Continue)
            });
            if let Err(e) = inserted {
                return tracing::warn!("no X clients: {e}");
            }
        }
        let (said, heard) = channel::channel();
        let inserted = handle.insert_source(heard, |event, _, state| match event {
            Event::Msg(Said::Ready(atoms)) => state.x_door_ready(atoms),
            Event::Msg(Said::Heard(Heard::Strut(window, strut))) => {
                state.x_strut_changed(window, strut)
            }
            Event::Msg(Said::Left) => state.x_program_left(),
            Event::Closed => {}
        });
        if let Err(e) = inserted {
            return tracing::warn!("no X clients: {e}");
        }
        let made =
            Key::make().inspect_err(|e| tracing::warn!("X programs can go round the door: {e}"));
        let (key, authority) = made.ok().unzip();
        tracing::info!("X programs connect to :{number}");
        self.x_display = Some(format!(":{number}").into());
        self.x_door = Some(Door {
            number,
            waiting: Vec::new(),
            xwayland: None,
            open: false,
            known: None,
            started: false,
            said,
            key,
            authority,
            programs: 0,
            idle_after: IDLE,
            idle: None,
            _lock: lock,
        });
    }

    pub(super) fn x_authority(&self) -> Option<BorrowedFd<'_>> {
        Some(self.x_door.as_ref()?.authority.as_ref()?.as_fd())
    }

    fn x_knock(&mut self, stream: UnixStream) {
        let Some(door) = &mut self.x_door else {
            return;
        };
        if let Some(idle) = door.idle.take() {
            self.loop_handle.remove(idle);
        }
        if let (true, Some(xwayland)) = (door.open, door.xwayland) {
            if pass_through(stream, xwayland, door.known, door.key, &door.said) {
                door.programs += 1;
            }
            return;
        }
        door.waiting.push(stream);
        if !door.started {
            door.started = true;
            tracing::info!("an X program at :{}: starting Xwayland", door.number);
            let handle = self.loop_handle.clone();
            self.start_xwayland(&handle);
        }
    }

    pub(super) fn x_door_turn_away(&mut self) {
        if let Some(door) = &mut self.x_door {
            door.waiting.clear();
            door.started = false;
            door.xwayland = None;
        }
    }

    pub(super) fn x_door_open(&mut self, xwayland: u32) {
        let Some(door) = &mut self.x_door else {
            return;
        };
        door.authority = None;
        door.xwayland = Some(xwayland);
        let said = door.said.clone();
        let way = Way {
            xwayland,
            key: door.key,
        };
        let looked_up = thread::Builder::new()
            .name("X lookups".into())
            .spawn(move || said.send(Said::Ready(known(way))));
        if let Err(e) = looked_up {
            tracing::warn!("can't look up what the door needs to know of X: {e}");
            self.x_door_ready(None);
        }
    }

    fn x_door_ready(&mut self, known: Option<Known>) {
        let Some(door) = &mut self.x_door else {
            return;
        };
        let Some(xwayland) = door.xwayland else {
            return;
        };
        if known.is_none() {
            tracing::warn!(
                "can't look up what the door needs to know of X: X programs pass through unread"
            );
        }
        door.open = true;
        door.known = known;
        for stream in door.waiting.drain(..) {
            if pass_through(stream, xwayland, known, door.key, &door.said) {
                door.programs += 1;
            }
        }
        self.x_maybe_idle();
    }

    fn x_program_left(&mut self) {
        if let Some(door) = &mut self.x_door {
            door.programs = door.programs.saturating_sub(1);
        }
        self.x_maybe_idle();
    }

    fn x_maybe_idle(&mut self) {
        let Some(door) = &mut self.x_door else {
            return;
        };
        if !door.open || door.programs > 0 || !door.waiting.is_empty() || door.idle.is_some() {
            return;
        }
        let timer = Timer::from_duration(door.idle_after);
        let stop = self.loop_handle.insert_source(timer, |_, _, state| {
            state.x_stop();
            TimeoutAction::Drop
        });
        match stop {
            Ok(token) => door.idle = Some(token),
            Err(e) => tracing::warn!("Xwayland won't stop when it's idle: {e}"),
        }
    }

    fn x_stop(&mut self) {
        let Some(door) = &mut self.x_door else {
            return;
        };
        door.idle = None;
        if door.programs > 0 || !door.waiting.is_empty() {
            return;
        }
        tracing::info!("no X program for {:?}: stopping Xwayland", door.idle_after);
        // Dropping smithay's Xwayland only marks its Wayland connection
        // closed, for when clients are next dispatched: X itself is asked
        // to let wayluck's window manager go, and Xwayland (started to quit
        // when none is left) quits.
        if let Some(way) = door.way() {
            let asked = thread::Builder::new()
                .name("X stop".into())
                .spawn(move || let_wm_go(way));
            if let Err(e) = asked {
                tracing::warn!("Xwayland won't stop: {e}");
            }
        }
        door.started = false;
        door.open = false;
        door.xwayland = None;
        door.known = None;
        let made =
            Key::make().inspect_err(|e| tracing::warn!("X programs can go round the door: {e}"));
        (door.key, door.authority) = made.ok().unzip();
        self.x_hints = None;
        if let Some(xwayland) = self.xwayland.take() {
            self.loop_handle.remove(xwayland);
        }
    }

    #[cfg(feature = "test-harness")]
    pub fn x_idle_after(&mut self, idle: Duration) {
        if let Some(door) = &mut self.x_door {
            door.idle_after = idle;
        }
    }
}

fn let_wm_go(way: Way) -> Option<()> {
    let conn = way.connect()?;
    let root = conn.setup().roots.first()?.root;
    let check = conn.intern_atom(false, b"_NET_SUPPORTING_WM_CHECK").ok()?;
    let check = check.reply().ok()?.atom;
    let wm = conn
        .get_property(false, root, check, AtomEnum::WINDOW, 0, 1)
        .ok()?;
    let wm = wm.reply().ok()?.value32()?.next()?;
    conn.kill_client(wm).ok()?.check().ok()
}

fn known(way: Way) -> Option<Known> {
    let conn = way.connect()?;
    let atom = |name: &str| {
        let reply = conn
            .intern_atom(false, name.as_bytes())
            .ok()?
            .reply()
            .ok()?;
        Some(reply.atom)
    };
    let extension = |name: &[u8]| {
        let reply = conn.query_extension(name).ok()?.reply().ok()?;
        Some(reply.present.then_some(reply.major_opcode))
    };
    Some(Known {
        root: conn.setup().roots.first()?.root,
        strut: atom("_NET_WM_STRUT")?,
        strut_partial: atom("_NET_WM_STRUT_PARTIAL")?,
        security: extension(b"SECURITY")?,
        shm: extension(b"MIT-SHM")?,
    })
}

fn pass_through(
    program: UnixStream,
    xwayland: u32,
    known: Option<Known>,
    key: Option<Key>,
    said: &Sender<Said>,
) -> bool {
    let server = match reach(xwayland) {
        Ok(server) => server,
        Err(e) => {
            tracing::warn!("can't reach Xwayland at :{xwayland}: {e}");
            return false;
        }
    };
    let (Ok(program_back), Ok(server_back)) = (program.try_clone(), server.try_clone()) else {
        tracing::warn!("can't pass an X program through");
        return false;
    };
    let said = said.clone();
    let spawned = [
        thread::Builder::new()
            .name("X program to Xwayland".into())
            .spawn(move || {
                let mut program = program;
                let mut server = server;
                let Ok(little) = let_in(&mut program, &mut server, key.as_ref()) else {
                    // It went before it said who it is: so does this.
                    let _ = server.shutdown(Shutdown::Both);
                    let _ = said.send(Said::Left);
                    return;
                };
                let reader = known.map(|known| Reader {
                    requests: Requests::new(known, little),
                    said: said.clone(),
                    stand_in: StandIn::new(Way { xwayland, key }),
                });
                carry(program, server, reader);
                let _ = said.send(Said::Left);
            }),
        thread::Builder::new()
            .name("Xwayland to X program".into())
            .spawn(move || carry(server_back, program_back, None)),
    ];
    let [to, back] = spawned;
    match (to, back) {
        (Ok(_), Ok(_)) => true,
        // Without the way there, it's never heard leaving.
        (Err(e), _) => {
            tracing::warn!("can't pass an X program through: {e}");
            false
        }
        (_, Err(e)) => {
            tracing::warn!("can't pass an X program through: {e}");
            true
        }
    }
}

fn carry(from: UnixStream, mut to: UnixStream, mut reader: Option<Reader>) {
    let mut bytes = vec![0; 64 * 1024];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MOST_FDS))];
    let mut out = Vec::new();
    // File descriptors that came with bytes held back: they go with them.
    let mut held: Vec<OwnedFd> = Vec::new();
    loop {
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let read = recvmsg(
            &from,
            &mut [IoSliceMut::new(&mut bytes)],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        );
        let read = match read {
            Ok(read) if read.bytes > 0 => read.bytes,
            _ => break,
        };
        held.extend(control.drain().flat_map(|message| match message {
            RecvAncillaryMessage::ScmRights(fds) => fds.collect(),
            _ => Vec::new(),
        }));
        let going = match &mut reader {
            Some(Reader {
                requests,
                said,
                stand_in,
            }) => {
                out.clear();
                let mut stand_in = || stand_in.drawable();
                for heard in requests.pass(&bytes[..read], &mut out, &mut stand_in) {
                    let _ = said.send(Said::Heard(heard));
                }
                &out[..]
            }
            None => &bytes[..read],
        };
        if going.is_empty() {
            continue;
        }
        if send(&to, going, &held).is_err() {
            break;
        }
        held.clear();
    }
    let _ = to.shutdown(Shutdown::Write);
    let _ = to.flush();
}

fn let_in(
    program: &mut UnixStream,
    server: &mut UnixStream,
    key: Option<&Key>,
) -> io::Result<bool> {
    let mut head = [0; 12];
    program.read_exact(&mut head)?;
    let little = head[0] == b'l';
    // What it brought (each padded to 4): read past.
    let padded = |n: u16| (n as usize).div_ceil(4) * 4;
    let brought = padded(u16_at(&head, 6, little)) + padded(u16_at(&head, 8, little));
    io::copy(&mut program.take(brought as u64), &mut io::sink())?;
    let (name, data): (&[u8], &[u8]) = match key {
        Some(key) => (COOKIE_NAME, &key.cookie),
        None => (&[], &[]),
    };
    let u16_bytes = |n: usize| {
        let n = n as u16;
        if little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        }
    };
    let mut setup = head[..6].to_vec();
    setup.extend(u16_bytes(name.len()));
    setup.extend(u16_bytes(data.len()));
    setup.extend([0, 0]);
    for part in [name, data] {
        setup.extend(part);
        setup.resize(setup.len().next_multiple_of(4), 0);
    }
    server.write_all(&setup)?;
    Ok(little)
}

fn send(to: &UnixStream, bytes: &[u8], fds: &[OwnedFd]) -> io::Result<()> {
    let fds: Vec<BorrowedFd> = fds.iter().map(|fd| fd.as_fd()).collect();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MOST_FDS))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() {
        control.push(SendAncillaryMessage::ScmRights(&fds));
    }
    let sent = sendmsg(
        to,
        &[IoSlice::new(bytes)],
        &mut control,
        SendFlags::NOSIGNAL,
    )?;
    // The rest (a full socket buffer takes part), without them.
    let mut rest = &bytes[sent..];
    let mut to = to;
    while !rest.is_empty() {
        let sent = to.write(rest)?;
        if sent == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        rest = &rest[sent..];
    }
    Ok(())
}

impl Key {
    fn make() -> io::Result<(Key, OwnedFd)> {
        let mut cookie = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut cookie)?;
        // One entry, for any host and display (FamilyWild): Xwayland reads
        // it whatever display it's given.
        let field = |bytes: &[u8]| {
            let mut field = (bytes.len() as u16).to_be_bytes().to_vec();
            field.extend(bytes);
            field
        };
        let mut entry = 0xffff_u16.to_be_bytes().to_vec();
        for bytes in [&b""[..], b"", COOKIE_NAME, &cookie] {
            entry.extend(field(bytes));
        }
        let memory = rustix::fs::memfd_create("wayluck-xauth", rustix::fs::MemfdFlags::CLOEXEC)?;
        File::from(memory.try_clone()?).write_all(&entry)?;
        Ok((Key { cookie }, memory))
    }
}

impl Door {
    pub fn xwayland(&self) -> Option<u32> {
        self.xwayland
    }

    pub(super) fn way(&self) -> Option<Way> {
        Some(Way {
            xwayland: self.xwayland?,
            key: self.key,
        })
    }
}

impl Way {
    /// A connection of wayluck's own to Xwayland.
    pub(super) fn connect(self) -> Option<RustConnection> {
        let stream = reach(self.xwayland).ok()?;
        let (stream, _) = DefaultStream::from_unix_stream(stream).ok()?;
        let (name, data) = match self.key {
            Some(key) => (COOKIE_NAME.to_vec(), key.cookie.to_vec()),
            None => (Vec::new(), Vec::new()),
        };
        RustConnection::connect_to_stream_with_auth_info(stream, 0, name, data).ok()
    }
}

pub(super) fn claim(number: u32) -> Option<UnixListener> {
    let claimed = UnixListener::bind_addr(&abstract_name(number).ok()?).ok()?;
    let lock = format!("/tmp/.X{number}-lock");
    let locked = fs::exists(&lock).unwrap_or(true) && !holder_gone(&lock);
    (!locked).then_some(claimed)
}

fn reach(number: u32) -> io::Result<UnixStream> {
    UnixStream::connect_addr(&abstract_name(number)?)
}

fn abstract_name(number: u32) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(format!("/tmp/.X11-unix/X{number}").as_bytes())
}

struct Lock {
    number: u32,
}

impl Lock {
    fn take(number: u32) -> Option<Lock> {
        let path = format!("/tmp/.X{number}-lock");
        let created = OpenOptions::new().write(true).create_new(true).open(&path);
        let mut file = match created {
            Ok(file) => file,
            Err(_) if holder_gone(&path) => {
                fs::remove_file(&path).ok()?;
                return Self::take(number);
            }
            Err(_) => return None,
        };
        let pid = rustix::process::getpid().as_raw_nonzero();
        writeln!(file, "{pid:>10}").ok()?;
        // Its socket may be a dead server's, left behind.
        let _ = fs::remove_file(format!("/tmp/.X11-unix/X{number}"));
        let _ = fs::create_dir_all("/tmp/.X11-unix");
        Some(Lock { number })
    }
}

fn holder_gone(path: &str) -> bool {
    let mut pid = String::new();
    let read = File::open(path).and_then(|mut f| f.read_to_string(&mut pid));
    let pid = read.ok().and_then(|_| pid.trim().parse().ok());
    let pid = pid.and_then(rustix::process::Pid::from_raw);
    pid.is_some_and(|pid| rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH))
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(format!("/tmp/.X11-unix/X{}", self.number));
        let _ = fs::remove_file(format!("/tmp/.X{}-lock", self.number));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_whose_socket_is_held_isnt_claimed() {
        let held = UnixListener::bind_addr(&abstract_name(32).unwrap()).unwrap();
        assert!(claim(32).is_none());
        drop(held);
        assert!(claim(32).is_some());
    }

    #[test]
    fn a_display_locked_by_a_live_process_isnt_claimed() {
        let lock = "/tmp/.X31-lock";
        let pid = rustix::process::getpid().as_raw_nonzero();
        fs::write(lock, format!("{pid:>10}\n")).unwrap();
        let claimed = claim(31);
        fs::remove_file(lock).unwrap();
        assert!(claimed.is_none());
    }

    #[test]
    fn a_display_locked_by_a_gone_process_is_claimed() {
        let lock = "/tmp/.X30-lock";
        // Past the kernel's largest pid: no process has it.
        fs::write(lock, format!("{:>10}\n", 4_194_305)).unwrap();
        let claimed = claim(30);
        fs::remove_file(lock).unwrap();
        assert!(claimed.is_some());
    }
}

mod harness;
use harness::{Session, portal::Portal, wm::Wm};
use x11rb::{
    connection::Connection as _,
    protocol::{
        shm::ConnectionExt as _,
        xproto::{ConnectionExt as _, ImageFormat},
    },
    rust_connection::RustConnection,
};

fn read_root(session: &Session) -> (RustConnection, Result<Vec<u8>, ()>) {
    let (conn, screen) = RustConnection::connect(Some(&session.x_display)).unwrap();
    let screen = &conn.setup().roots[screen];
    let (root, width, height) = (screen.root, screen.width_in_pixels, screen.height_in_pixels);
    let image = conn.get_image(ImageFormat::Z_PIXMAP, root, 0, 0, width, height, !0);
    let image = image.unwrap().reply().map(|i| i.data).map_err(|_| ());
    (conn, image)
}

#[test]
fn what_the_user_shares_is_read() {
    let session = Session::start();
    let _wm = Wm::start(&session);
    let portal = Portal::start(session.dir(), Some(vec![(42, (0, 0), (1920, 1080))]));
    let (_conn, image) = read_root(&session);
    assert!(image.is_ok());
    assert_eq!(*portal.asked.lock().unwrap(), 1);
}

#[test]
fn the_user_is_asked_once_a_connection() {
    let session = Session::start();
    let _wm = Wm::start(&session);
    let portal = Portal::start(session.dir(), Some(vec![(42, (0, 0), (1920, 1080))]));
    let (conn, _) = read_root(&session);
    let root = conn.setup().roots[0].root;
    let again = conn.get_image(ImageFormat::Z_PIXMAP, root, 0, 0, 10, 10, !0);
    assert!(again.unwrap().reply().is_ok());
    assert_eq!(*portal.asked.lock().unwrap(), 1);
    let (_other, _) = read_root(&session);
    assert_eq!(*portal.asked.lock().unwrap(), 2);
}

#[test]
fn with_nothing_chosen_reading_fails() {
    let session = Session::start();
    let _wm = Wm::start(&session);
    let _portal = Portal::start(session.dir(), None);
    let (conn, image) = read_root(&session);
    assert!(image.is_err());
    conn.get_input_focus().unwrap().reply().unwrap();
}

#[test]
fn with_no_portal_reading_fails_both_ways() {
    let session = Session::start();
    let _wm = Wm::start(&session);
    let (conn, image) = read_root(&session);
    assert!(image.is_err());
    let screen = &conn.setup().roots[0];
    let (root, width, height) = (screen.root, screen.width_in_pixels, screen.height_in_pixels);
    let memory = rustix::fs::memfd_create("x-test", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
    rustix::fs::ftruncate(&memory, width as u64 * height as u64 * 4).unwrap();
    let segment = conn.generate_id().unwrap();
    conn.shm_attach_fd(segment, memory, false).unwrap();
    let image = conn.shm_get_image(root, 0, 0, width, height, !0, 2, segment, 0);
    assert!(image.unwrap().reply().is_err());
    conn.get_input_focus().unwrap().reply().unwrap();
}

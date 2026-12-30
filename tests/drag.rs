mod harness;

use harness::{
    Session,
    capture::{Screenshot, screenshot},
    wait_for,
    wayland::Window,
    wm::{PLACE, Wm},
};

const GREEN: u32 = 0x00ff00;
const RED: u32 = 0xff0000;

fn shown(session: &Session, what: &str, f: impl Fn(&Screenshot) -> bool) {
    wait_for(|| f(&screenshot(session)).then_some(()), what);
}

#[test]
fn a_dragged_icon_follows_the_pointer_until_its_dropped() {
    let mut session = Session::start();
    let wm = Wm::start(&session);
    let window = Window::open(&session, 0xff00ff00);
    wm.window("victim");
    session.window("victim");
    let (x, y, ..) = PLACE;
    session.point(x + 50, y + 50);
    session.command("button 272 down");
    session.wait_for(
        || (!window.seen().buttons.is_empty()).then_some(()),
        "the button",
    );

    let _icon = window.drag(0xffff0000, (20, 20), (-10, -5));
    shown(&session, "the icon, from where its client says", |s| {
        s.at(x + 41, y + 46) == RED
            && s.at(x + 59, y + 64) == RED
            && s.at(x + 38, y + 50) == GREEN
            && s.at(x + 50, y + 43) == GREEN
    });

    session.point(x + 150, y + 100);
    shown(&session, "the icon where the pointer went", |s| {
        s.at(x + 150, y + 100) == RED && s.at(x + 50, y + 50) == GREEN
    });

    session.command("button 272 up");
    shown(&session, "the icon gone", |s| {
        s.at(x + 150, y + 100) == GREEN
    });
}

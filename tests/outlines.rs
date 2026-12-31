mod harness;

use harness::{
    Session,
    capture::screenshot,
    wait_for,
    wayland::Window,
    wm::{Outline, Transaction, Wm},
};
use std::time::Duration;

const RED: u32 = 0xff0000;
const GREEN: u32 = 0x00ff00;
const BLUE: u32 = 0x0000ff;
const PLACE: (i32, i32, i32, i32) = (100, 100, 400, 300);

fn wait_for_color(session: &Session, (x, y): (i32, i32), color: u32) {
    wait_for(
        || (screenshot(session).at(x, y) == color).then_some(()),
        &format!("{color:06x} at {x},{y}"),
    );
}

#[test]
fn an_outline_is_drawn_inside_its_rectangle_until_hidden() {
    let session = Session::start();
    let wm = Wm::start(&session);
    let outline = wm.outline();
    wm.change_outline(|tx| outline.line(tx, 10, 0xffff0000, 0));
    wm.place_outline(&outline, PLACE);
    wait_for_color(&session, (105, 200), RED);
    let shot = screenshot(&session);
    assert_eq!(shot.at(494, 394), RED, "its far corner");
    assert_ne!(shot.at(95, 200), RED, "drawn outside");
    assert_ne!(shot.at(115, 200), RED, "wider than its line");

    wm.place_outline(&outline, (300, 100, 400, 300));
    wait_for_color(&session, (305, 200), RED);
    assert_ne!(screenshot(&session).at(105, 200), RED, "still there too");

    wm.change_outline(|tx| outline.hide(tx));
    wait_for(
        || (screenshot(&session).at(305, 200) != RED).then_some(()),
        "it to be hidden",
    );
    assert_eq!(wm.failed(), 0);
}

#[test]
fn an_outline_is_clipped_where_it_is() {
    let session = Session::start();
    let wm = Wm::start(&session);
    let outline = wm.outline();
    wm.change_outline(|tx| {
        outline.line(tx, 10, 0xffff0000, 0);
        outline.clip(tx, 0, 0, 200, 300);
    });
    wm.place_outline(&outline, PLACE);
    wait_for_color(&session, (290, 105), RED);
    assert_ne!(screenshot(&session).at(310, 105), RED, "past its clip");

    wm.place_outline(&outline, (200, 100, 400, 300));
    wait_for_color(&session, (390, 105), RED);
    assert_ne!(screenshot(&session).at(410, 105), RED, "past its clip");

    wm.change_outline(|tx| outline.clip(tx, 0, 0, 0, 0));
    wait_for_color(&session, (590, 105), RED);
}

#[test]
fn an_outline_is_below_windows_and_above_those_placed_before_it() {
    let session = Session::start();
    let wm = Wm::start(&session);
    let (under, over) = (wm.outline(), wm.outline());
    wm.change_outline(|tx| {
        over.line(tx, 10, 0xffff0000, 0);
        under.line(tx, 10, 0xff0000ff, 0);
    });
    wm.place_outline(&over, PLACE);
    wm.place_outline(&under, PLACE);
    wait_for_color(&session, (105, 200), BLUE);
    wm.place_outline(&over, PLACE);
    wait_for_color(&session, (105, 200), RED);

    let _window = Window::open(&session, 0xff00ff00);
    let id = wm.window("victim").id;
    wm.place(id, PLACE, false, None);
    wait_for_color(&session, (105, 200), GREEN);
}

#[test]
fn a_destroyed_outline_is_gone_and_one_without_a_size_fails() {
    let session = Session::start();
    let wm = Wm::start(&session);
    let outline = wm.outline();
    wm.change_outline(|tx| outline.line(tx, 10, 0xffff0000, 0));
    wm.place_outline(&outline, PLACE);
    wait_for_color(&session, (105, 200), RED);

    wm.place_outline(&outline, (0, 0, 0, 300));
    wait_for(|| (wm.failed() == 1).then_some(()), "it to fail");

    outline.destroy();
    wm.flush();
    wait_for(
        || (screenshot(&session).at(105, 200) != RED).then_some(()),
        "it to be gone",
    );
}

const LINEAR: &[f32] = &[0.0, 1.0];
const ELSEWHERE: (i32, i32, i32, i32) = (600, 100, 400, 300);

fn placed_outline(session: &Session) -> (Wm, Outline) {
    let wm = Wm::start(session);
    let outline = wm.outline();
    wm.change_outline(|tx| outline.line(tx, 10, 0xffff0000, 0));
    wm.place_outline(&outline, PLACE);
    wait_for_color(session, (105, 200), RED);
    (wm, outline)
}

fn left_edge(session: &Session) -> Option<i32> {
    let shot = screenshot(session);
    (0..1280).find(|x| shot.at(*x, 200) == RED)
}

#[test]
fn an_outline_placed_elsewhere_moves_there_with_its_clip() {
    let session = Session::start();
    let (wm, outline) = placed_outline(&session);
    wm.set_curve(1000, LINEAR);
    wm.change_outline(|tx| outline.clip(tx, 0, 0, 200, 300));
    wm.place_outline(&outline, ELSEWHERE);
    let x = wait_for(
        || left_edge(&session).filter(|x| (150..550).contains(x)),
        "it to be on its way",
    );
    assert!(x < 600, "at {x}");
    wait_for(
        || (left_edge(&session) == Some(600)).then_some(()),
        "it to be there",
    );
}

#[test]
fn an_outline_leaves_and_turns_around_if_placed_again() {
    let session = Session::start();
    let (wm, outline) = placed_outline(&session);
    wm.set_curve(60_000, LINEAR);
    wm.change_outline(|tx| outline.leave_to(tx, -600, 100, 400, 300));
    wait_for(
        || left_edge(&session).filter(|x| *x < 100),
        "it to be leaving",
    );
    wm.change_outline(|tx| {
        let (x, y, w, h) = PLACE;
        outline.place(tx, wm.scene(), x, y, w, h);
        outline.start_from(tx, 900, 100, 400, 300);
    });
    std::thread::sleep(Duration::from_millis(200));
    let x = left_edge(&session).expect("not drawn");
    assert!((50..=100).contains(&x), "at {x}");

    wm.set_curve(300, LINEAR);
    wm.change_outline(|tx| outline.leave_to(tx, 600, 100, 400, 300));
    wait_for(
        || left_edge(&session).is_none().then_some(()),
        "it to be gone",
    );
    assert_eq!(wm.failed(), 0);
}

#[test]
fn an_outline_starts_where_told_unless_instant() {
    let session = Session::start();
    let (wm, outline) = placed_outline(&session);
    wm.set_curve(60_000, LINEAR);
    let place = |tx: &Transaction| {
        let (x, y, w, h) = PLACE;
        outline.place(tx, wm.scene(), x, y, w, h);
        outline.start_from(tx, 600, 100, 400, 300);
    };
    wm.change_outline(place);
    wait_for(
        || left_edge(&session).filter(|x| *x > 550),
        "it to start there",
    );
    wm.change_outline(|tx| {
        place(tx);
        outline.instant(tx);
    });
    wait_for_left_edge(&session, 100);
    wm.change_outline(place);
    wait_for(
        || left_edge(&session).filter(|x| *x > 550),
        "it to start there again",
    );
    wm.change_outline(|tx| {
        place(tx);
        tx.instant();
    });
    wait_for_left_edge(&session, 100);

    wm.change_outline(|tx| outline.start_from(tx, 0, 0, 10, 10));
    wait_for(|| (wm.failed() == 1).then_some(()), "it to fail");
}

fn wait_for_left_edge(session: &Session, x: i32) {
    wait_for(
        || (left_edge(session) == Some(x)).then_some(()),
        &format!("it at {x}"),
    );
}

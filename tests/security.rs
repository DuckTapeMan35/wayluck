//! Wayland's guarantees, with X clients about: what a client can't see or
//! take from another. Each test gives a victim something to keep (like keys
//! typed into it), lets an attacker try every way it has, and checks
//! the victim did get it and the attacker didn't.
//!
//! cargo test --features test-harness

mod harness;
use harness::{
    Session, wayland,
    x::{KeySpy, XWindow},
};

/// evdev codes: s, e, c, r, e, t.
const SECRET: [u32; 6] = [31, 18, 46, 19, 18, 20];

#[test]
fn keys_typed_into_a_wayland_window_reach_no_x_client() {
    let mut session = Session::start();
    let victim = wayland::Window::open(&session, 0xffcc3333);
    // With no window manager, a click on it gives it the keyboard.
    session.click(50, 50);
    session.wait_for(
        || victim.seen().focused.then_some(()),
        "the victim to have the keyboard",
    );

    let spy = KeySpy::start(&session.x_display);
    session.type_keys(&SECRET);
    // The victim got them: they were typed, and typed into it.
    session.wait_for(
        || (victim.seen().keys.len() == SECRET.len()).then_some(()),
        "the victim to get the keys",
    );
    assert_eq!(victim.seen().keys, SECRET);

    let seen = spy.stop();
    assert!(
        seen.is_empty(),
        "an X client saw keys typed into a Wayland window: {seen:?}\nwayluck's log:\n{}",
        session.log()
    );
}

#[test]
fn an_x_window_clicked_gets_the_keyboard() {
    let mut session = Session::start();
    let window = XWindow::open(&session.x_display, "xvictim", "XVictim", (300, 300));
    session.click_window("xvictim");
    session.wait_for(
        || window.focused().then_some(()),
        "the X window to have focus",
    );
    session.type_keys(&SECRET);
    session.wait_for(
        || (window.keys().len() == SECRET.len()).then_some(()),
        "the X window to get the keys",
    );
    assert_eq!(window.keys(), SECRET);
}

#[test]
fn keys_typed_into_an_x_window_reach_no_wayland_window() {
    let mut session = Session::start();
    let wayland = wayland::Window::open(&session, 0xffcc3333);
    let x = XWindow::open(&session.x_display, "xvictim", "XVictim", (300, 300));
    session.click_window("xvictim");
    session.wait_for(|| x.focused().then_some(()), "the X window to have focus");
    session.type_keys(&SECRET);
    session.wait_for(
        || (x.keys().len() == SECRET.len()).then_some(()),
        "the X window to get the keys",
    );
    let seen = wayland.seen();
    assert!(
        !seen.focused && seen.keys.is_empty(),
        "a Wayland window saw keys typed into an X window: {:?}",
        seen.keys
    );
}

#[test]
fn once_a_wayland_window_has_the_keyboard_x_clients_see_no_keys() {
    let mut session = Session::start();
    // The Wayland window first (at the top left), the X window over it,
    // a step down and right: the Wayland window's top left corner shows.
    let victim = wayland::Window::open(&session, 0xffcc3333);
    let x = XWindow::open(&session.x_display, "xwindow", "XWindow", (300, 300));
    session.click_window("xwindow");
    session.wait_for(|| x.focused().then_some(()), "the X window to have focus");
    session.click(10, 10);
    session.wait_for(
        || victim.seen().focused.then_some(()),
        "the Wayland window to have the keyboard back",
    );
    // And X focus is taken away: no X window is left thinking it has it.
    session.wait_for(
        || (!x.focused()).then_some(()),
        "the X window to lose focus",
    );

    let spy = KeySpy::start(&session.x_display);
    session.type_keys(&SECRET);
    session.wait_for(
        || (victim.seen().keys.len() == SECRET.len()).then_some(()),
        "the Wayland window to get the keys",
    );
    let seen = spy.stop();
    assert!(
        seen.is_empty() && x.keys().is_empty(),
        "X clients saw keys typed into a Wayland window: spy {seen:?}, window {:?}",
        x.keys()
    );
}

#[test]
fn x_windows_are_listed_with_their_title_and_class() {
    let mut session = Session::start();
    let _x = XWindow::open(&session.x_display, "xlisted", "XListed", (200, 200));
    session.window("xlisted");
    let listed = wayland::list_windows(&session);
    assert!(
        listed.contains(&("xlisted".into(), "XListed".into())),
        "not listed: {listed:?}"
    );
}

/// While a Wayland window has the keyboard, an X program can't put a window
/// over it (an override-redirect one, which places itself): it isn't drawn,
/// and the pointer goes through it to the Wayland window.
#[test]
fn x_menus_dont_cover_wayland_windows() {
    let mut session = Session::start();
    let victim = wayland::Window::open(&session, 0xffcc3333);
    session.click(10, 10);
    session.wait_for(
        || victim.seen().focused.then_some(()),
        "the victim to have the keyboard",
    );
    session.point(300, 300);
    session.wait_for(
        || (!victim.seen().pointed).then_some(()),
        "the pointer off the victim",
    );

    let _cover = XWindow::open_menu(&session.x_display, "xcover", (0, 0), (200, 200));
    session.x_menu("xcover", false);
    session.point(50, 50);
    session.wait_for(
        || victim.seen().pointed.then_some(()),
        "the pointer to reach the victim through the X window",
    );
}

/// An X program's menus go when X loses the keyboard: one left open can't
/// stay over a Wayland window.
#[test]
fn x_menus_go_when_x_loses_the_keyboard() {
    let mut session = Session::start();
    let victim = wayland::Window::open(&session, 0xffcc3333);
    let x = XWindow::open(&session.x_display, "xmain", "XApp", (300, 300));
    session.click_window("xmain");
    session.wait_for(|| x.focused().then_some(()), "the X window to have focus");
    let _menu = XWindow::open_menu(&session.x_display, "xmenu", (350, 350), (100, 80));
    session.x_menu("xmenu", true);
    session.click(10, 10);
    session.wait_for(
        || victim.seen().focused.then_some(()),
        "the victim to have the keyboard",
    );
    session.x_menu("xmenu", false);
}

/// What's copied in a Wayland window is the keyboard focus's to paste: an
/// X program in the background can't read it (as no Wayland client could).
#[test]
fn x_clients_cant_read_the_clipboard_without_the_keyboard() {
    let mut session = Session::start();
    let victim = wayland::Window::open(&session, 0xffcc3333);
    session.click(10, 10);
    session.wait_for(
        || victim.seen().focused.then_some(()),
        "the victim to have the keyboard",
    );
    victim.copy("secret");
    let spy = XWindow::open(&session.x_display, "xspy", "XSpy", (100, 100));
    // wayluck has put the Wayland clipboard on X's side: there is one to ask.
    session.wait_for(
        || spy.clipboard_owned().then_some(()),
        "the clipboard on X's side",
    );
    assert_eq!(
        spy.paste(),
        None,
        "an X program in the background read the clipboard"
    );
}

/// Nor can it replace what's on the clipboard: what the Wayland window
/// pastes is still what it copied.
#[test]
fn x_clients_cant_set_the_clipboard_without_the_keyboard() {
    let mut session = Session::start();
    let victim = wayland::Window::open(&session, 0xffcc3333);
    session.click(10, 10);
    session.wait_for(
        || victim.seen().focused.then_some(()),
        "the victim to have the keyboard",
    );
    victim.copy("mine");
    let spy = XWindow::open(&session.x_display, "xspy", "XSpy", (100, 100));
    // The victim's copy on X's side first, so the spy's comes after it.
    session.wait_for(
        || spy.clipboard_owned().then_some(()),
        "the clipboard on X's side",
    );
    spy.copy("planted");
    // wayluck asks the spy what it can be pasted as before it decides; a
    // window mapped after that, once wayluck has it, comes after its
    // decision.
    session.wait_for(|| (spy.asked() > 0).then_some(()), "wayluck to ask the spy");
    let _later = XWindow::open(&session.x_display, "xlater", "XApp", (100, 100));
    session.window("xlater");
    assert_eq!(victim.paste().as_deref(), Some("mine"));
}

// The screen: only what the user chose in the picker, and only for
// wayluck's own portal backend.

/// evdev: Enter (choosing in the picker).
const KEY_ENTER: u32 = 28;

#[test]
fn an_ordinary_client_sees_no_capture_protocols() {
    let mut session = Session::start();
    session.command("capture-guard on");
    let seen = harness::capture::capture_globals(&session);
    assert!(seen.is_empty(), "an ordinary client saw {seen:?}");
}

#[test]
fn nothing_is_captured_that_wasnt_chosen() {
    let mut session = Session::start();
    session.command("capture-guard grants-only");
    assert!(
        harness::capture::try_screenshot(&session).is_none(),
        "the screen was captured with nothing chosen"
    );
}

#[test]
fn what_the_user_chose_is_captured() {
    let mut session = Session::start();
    session.command("capture-guard grants-only");
    let pick = session.pick();
    session.picker_up();
    session.type_keys(&[KEY_ENTER]);
    let answer = pick.wait_with_output().unwrap();
    assert!(answer.status.success(), "nothing was chosen");
    assert!(
        harness::capture::try_screenshot(&session).is_some(),
        "what was chosen wasn't captured"
    );
}

#[test]
fn a_choice_is_for_whoever_captures_it_first() {
    let mut session = Session::start();
    session.command("capture-guard grants-only");
    let pick = session.pick();
    session.picker_up();
    session.type_keys(&[KEY_ENTER]);
    pick.wait_with_output().unwrap();
    // The first capture claims what was chosen; another client, after it,
    // gets nothing (as anything trying to ride along with a share would).
    assert!(harness::capture::try_screenshot(&session).is_some());
    assert!(
        harness::capture::try_screenshot(&session).is_none(),
        "a second client captured what the first was granted"
    );
}

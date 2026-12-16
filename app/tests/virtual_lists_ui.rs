//! Structural/allocation budgets, not FPS. Synthetic 257-entry models only.
//! OOM restriction: written, NOT RUN. No renderer override or service wiring.
// Only the toggle fixture is used here; other gallery scenes are optional.
#[allow(dead_code)] // Fixture module only, not this crate's test code or production.
#[path = "../examples/support/gallery.rs"]
mod gallery;
use i_slint_backend_testing::{mock_elapsed_time, ElementHandle};
use i_slint_core::{
    input::{BackendMouseEvent, TouchPhase},
    lengths::LogicalPoint,
};
use mc_server_manager_lib::*;
use slint::{
    platform::{Key, PointerEventButton, WindowEvent},
    ComponentHandle, Model, ModelRc, VecModel,
};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, time::Duration};

fn e(a: &AppWindow, id: &str) -> ElementHandle {
    ElementHandle::find_by_element_id(a, id)
        .next()
        .unwrap_or_else(|| panic!("missing {id}"))
}
fn metrics(a: &AppWindow, id: &str) -> Vec<f64> {
    e(a, id)
        .accessible_label()
        .unwrap()
        .split(';')
        .map(|v| v.replace(',', ".").parse().unwrap())
        .collect()
}
fn names(a: &AppWindow, id: &str) -> Vec<String> {
    ElementHandle::find_by_element_id(a, id)
        .filter_map(|item| item.accessible_label())
        .map(|v| v.to_string())
        .collect()
}
fn key(a: &AppWindow, text: impl Into<slint::SharedString>) {
    let text = text.into();
    a.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    a.window().dispatch_event(WindowEvent::KeyReleased { text });
    slint::platform::update_timers_and_animations();
    // Force the same viewport materialization a frame would request. This is
    // NOT a scroll/focus setter and cannot reveal a wrong keyboard target.
    let _ = ElementHandle::find_by_element_id(a, "InstalledModRow::name").count();
    let _ = ElementHandle::find_by_element_id(a, "ServerCard::name").count();
}
fn click(a: &AppWindow, item: &ElementHandle) {
    let p = item.absolute_position();
    let s = item.size();
    let position = slint::LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.);
    a.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    a.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    a.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}
fn inside(item: &ElementHandle, viewport: &ElementHandle) {
    let p = item.absolute_position();
    let s = item.size();
    let v = viewport.absolute_position();
    let vs = viewport.size();
    assert!(
        p.x >= v.x - 0.1
            && p.y >= v.y - 0.1
            && p.x + s.width <= v.x + vs.width + 0.1
            && p.y + s.height <= v.y + vs.height + 0.1,
        "keyboard must reveal the whole live row/card: {p:?}+{s:?} inside {v:?}+{vs:?}"
    );
}
fn installed_row(a: &AppWindow, index: usize) -> ElementHandle {
    let name = format!("fixture-{index:03}-Ж.jar");
    row_named(a, &name)
}
fn row_named(a: &AppWindow, name: &str) -> ElementHandle {
    ElementHandle::find_by_element_id(a, "ModsTab::installed-row")
        .find(|item| item.accessible_label().as_deref() == Some(name))
        .unwrap_or_else(|| {
            panic!(
                "missing live installed row {name}: {:?}, metrics={:?}, live={:?}",
                a.window().size(),
                metrics(a, "ModsTab::list-metrics"),
                names(a, "InstalledModRow::name")
            )
        })
}
fn child(row: &ElementHandle, id: &str) -> ElementHandle {
    row.query_descendants().match_id(id).find_first().unwrap()
}
fn installed_state(model: &ModelRc<InstalledMod>) -> Vec<(String, bool, bool)> {
    model
        .iter()
        .map(|r| (r.name.to_string(), r.enabled, r.selected))
        .collect()
}

// For the unfiltered 257-row fixture, check both the retained pixel value
// and the actual delegates. A saved offset alone cannot prove restoration.
fn check_installed_view(a: &AppWindow, stage: &str, expected_y: f32) {
    let list = e(a, "ModsTab::installed-list");
    let top = list.absolute_position().y;
    let height = list.size().height;
    let probe = metrics(a, "ModsTab::list-metrics");
    let live = ElementHandle::find_by_element_id(a, "ModsTab::installed-row")
        .map(|r| {
            (
                r.accessible_item_index(),
                r.accessible_label(),
                r.absolute_position().y - top,
                r.size().height,
            )
        })
        .collect::<Vec<_>>();
    let y = a.global::<ModsModel>().get_installed_scroll_y();
    let first = (-expected_y / 48.).floor() as usize;
    let end = ((height - expected_y) / 48.).ceil() as usize;
    assert!(
        (y - expected_y).abs() < 0.1
            && (probe[2] - f64::from(expected_y)).abs() < 0.1
            && probe[1] == 257.
            && (probe[3] - f64::from(height)).abs() < 0.1
            && live.len() == end - first,
        "{stage}: {:?}, expected y={expected_y} rows {first}..{end}, actual y={y}, \
         top={top}, height={height}, metrics={probe:?}, live={live:?}",
        a.window().size()
    );
    for (index, (id, name, relative_y, h)) in (first..end).zip(&live) {
        let expected_name = format!("fixture-{index:03}-Ж.jar");
        assert_eq!(*id, Some(index), "{stage}: {live:?}");
        assert_eq!(name.as_deref(), Some(expected_name.as_str()), "{stage}");
        assert_eq!(*h, 48., "{stage}: {live:?}");
        assert!(
            (relative_y - (index as f32 * 48. + expected_y)).abs() < 0.1,
            "{stage}: wrong position for {index} at y={expected_y}: {live:?}"
        );
    }
}

fn remount_installed(a: &AppWindow, before: f32, cap: f64) {
    let m = a.global::<ModsModel>();
    let source = m.get_installed();
    let projection = m.get_installed_rows();
    let state = installed_state(&source);
    let creations = metrics(a, "ModsTab::list-metrics")[0];
    m.set_active_page("search".into());
    e(a, "ModsTab::query");
    assert!(
        ElementHandle::find_by_element_id(a, "ModsTab::installed-list")
            .next()
            .is_none()
    );
    assert_eq!(m.get_installed_scroll_y(), before, "offset while unmounted");
    m.set_active_page("installed".into());
    let first_layout = metrics(a, "ModsTab::list-metrics");
    // An ElementHandle walk materializes the repeater once. Run the backend's
    // normal change-handler/layout cycle, without time, input or a scroll setter.
    mock_elapsed_time(Duration::ZERO);
    let restored = m.get_installed_scroll_y();
    let settled = metrics(a, "ModsTab::list-metrics");
    eprintln!("Installed remount: before={before}, first={first_layout:?}, restored={restored}, settled={settled:?}");
    assert!((first_layout[2] - f64::from(before)).abs() < 0.1);
    assert!(
        (restored - before).abs() < 0.1,
        "lost pixel offset on remount"
    );
    assert!(settled[0] > creations && settled[0] - creations <= cap);
    assert_eq!(m.get_installed(), source);
    assert_eq!(m.get_installed_rows(), projection);
    assert_eq!(installed_state(&source), state);
    check_installed_view(a, "after Search → Installed", before);
}

// Native wheel sign and clock timing. Negative deltas move DOWN.
fn wheel_clock_and_direction(a: &AppWindow, cap: f64, bottom: f32) {
    let m = a.global::<ModsModel>();
    m.set_installed_scroll_y(0.);
    mock_elapsed_time(Duration::ZERO);
    check_installed_view(a, "clock start", 0.);

    // A negative detent scrolls down.
    wheel(a, -60.);
    assert!(
        (offset(a) - -60. * ease_out(16.)).abs() < 0.1,
        "first frame: {}",
        offset(a)
    );
    // One delayed tick is placed by `animation-tick()`, not by counting 16ms
    // frames: elapsed is 16ms virtual + 64ms real = 80ms.
    mock_elapsed_time(Duration::ZERO);
    mock_elapsed_time(Duration::from_millis(64));
    assert!(
        (offset(a) - -60. * ease_out(80.)).abs() < 0.1,
        "delayed tick must not stretch the glide: {}",
        offset(a)
    );
    settle();
    check_installed_view(a, "delayed tick settled", -60.);

    // Two detents without a clock turn share both the curve and the destination.
    m.set_installed_scroll_y(0.);
    mock_elapsed_time(Duration::ZERO);
    wheel(a, -60.);
    wheel(a, -60.);
    let expected = -120. * ease_out(16.);
    assert!(
        (offset(a) - expected).abs() < 0.1,
        "two fast detents: {} != {expected}",
        offset(a)
    );
    settle();
    check_installed_view(a, "fast detents settled", -120.);

    // A positive detent scrolls up.
    wheel(a, 60.);
    assert!(
        (offset(a) - (-120. + 60. * ease_out(16.))).abs() < 0.1,
        "upward first frame: {}",
        offset(a)
    );
    settle();
    check_installed_view(a, "upward detent", -60.);

    glide_to(a, || wheel(a, -100000.), bottom, cap);
    glide_to(a, || wheel(a, 100000.), 0., cap);
    assert_eq!(m.get_installed_scroll_y(), 0.);
}

fn wheel_bursts_and_interruptions(a: &AppWindow, cap: f64, bottom: f32) {
    let m = a.global::<ModsModel>();
    let list = e(a, "ModsTab::installed-list");
    // Mixed Moved/Cancelled events, including delivery of the first sample's
    // change handlers at the same tick. Check every frame, not just the sum.
    glide_to(
        a,
        || {
            wheel(a, -60.);
            mock_elapsed_time(Duration::ZERO);
            list.scroll(0., -36.);
        },
        -96.,
        cap,
    );

    // After a real tick the next input adds to the destination, but only
    // its own first eased step is visible immediately.
    wheel(a, -60.);
    mock_elapsed_time(Duration::ZERO);
    mock_elapsed_time(Duration::from_millis(64));
    let mid = -96. - 60. * ease_out(80.);
    check_installed_view(a, "in flight before extension", mid);
    wheel(a, -30.);
    check_installed_view(a, "extension first frame", mid - 30. * ease_out(16.));
    settle();
    check_installed_view(a, "extension kept both deltas", -186.);

    // A smaller reverse detent must immediately move up, not merely reduce
    // the outstanding downward distance. No old tail may resume afterwards.
    wheel(a, -60.);
    wheel(a, -60.);
    let reversed = offset(a) + 12.;
    glide_to(a, || wheel(a, 12.), reversed, cap);
    mock_elapsed_time(Duration::from_millis(400));
    check_installed_view(a, "reversal retired old target", reversed);

    // Clamp the combined destination before sampling, even with further
    // outward events. The first inward step has no overscroll debt.
    glide_to(
        a,
        || {
            wheel(a, -60.);
            wheel(a, -100000.);
            wheel(a, -60.);
        },
        bottom,
        cap,
    );
    glide_to(a, || wheel(a, 60.), bottom + 60., cap);

    // An armed timer runs before changed handlers in this backend. Deliberately
    // do not deliver the seek with a zero-time turn before the due frame.
    wheel(a, 60.);
    wheel(a, 60.);
    mock_elapsed_time(Duration::ZERO);
    m.set_installed_scroll_y(-480.);
    mock_elapsed_time(Duration::from_millis(16));
    check_installed_view(a, "pending seek beats due timer", -480.);
    settle();
    check_installed_view(a, "seek retired accumulated target", -480.);

    // A new wheel may also arrive before the seek's changed handler. Its
    // origin must be the new offset, and a zero phase must not cancel it.
    wheel(a, 60.);
    m.set_installed_scroll_y(-720.);
    wheel(a, 60.);
    wheel(a, 36.);
    wheel(a, 0.);
    check_installed_view(a, "upward burst after seek", -720. + 96. * ease_out(16.));
    settle();
    check_installed_view(a, "only post-seek deltas survive", -624.);

    // The scrollbar's wheel path writes content-y directly, unlike a drag.
    let bar = child(&list, "ScrollView::vertical-bar");
    wheel(a, -60.);
    mock_elapsed_time(Duration::ZERO);
    let native = offset(a) - 36.;
    bar.scroll(0., -36.);
    mock_elapsed_time(Duration::from_millis(16));
    check_installed_view(a, "scrollbar beats due timer", native);
    settle();
    check_installed_view(a, "no orphan after scrollbar", native);

    wheel(a, -60.);
    wheel(a, -60.);
    mock_elapsed_time(Duration::ZERO);
    let sample = offset(a);
    remount_installed(a, sample, cap);
    settle();
    check_installed_view(a, "remount retained sample only", sample);
    glide_to(a, || wheel(a, 100000.), 0., cap);
}

fn wheel_over_row_controls(a: &AppWindow) {
    let m = a.global::<ModsModel>();
    let calls = Rc::new(RefCell::new(Vec::<(String, bool)>::new()));
    let recorded = calls.clone();
    m.on_toggle(move |name, enabled| recorded.borrow_mut().push((name.to_string(), enabled)));
    let deletes = Rc::new(RefCell::new(Vec::new()));
    let removed = deletes.clone();
    m.on_request_delete(move |name| removed.borrow_mut().push(name.to_string()));
    e(a, "ModsTab::installed-list").scroll(0., 100000.);
    settle();
    assert_eq!(offset(a), 0.);
    for id in [
        "InstalledModRow::toggle",
        "InstalledModRow::update",
        "InstalledModRow::delete",
    ] {
        let row = installed_row(a, 3);
        let control = child(&row, id);
        let target = control.absolute_position();
        let size = control.size();
        let x = target.x + size.width / 2.;
        let y = target.y + size.height / 2.;
        let position = slint::LogicalPosition::new(x, y);
        // i-slint-core's internal event uses its own lengths::LogicalPoint.
        let wheel_position = LogicalPoint::new(x, y);
        let checked_before = control.accessible_checked();
        for phase in [TouchPhase::Cancelled, TouchPhase::Moved] {
            a.window()
                .dispatch_event(WindowEvent::PointerMoved { position });
            a.window()
                .dispatch_event(WindowEvent::internal(BackendMouseEvent::Wheel {
                    position: wheel_position,
                    delta_x: 0.,
                    delta_y: -60.,
                    phase,
                }));
            // Only the first frame is guaranteed; a full glide would leave the
            // control far below the pointer, which is what we are proving.
            let after_one_frame = offset(a);
            assert!(
                after_one_frame < -1.,
                "a wheel over {id} must scroll the list: {after_one_frame}"
            );
        }
        assert!(
            calls.borrow().is_empty() && deletes.borrow().is_empty(),
            "a wheel must never activate a row control: {:?} {:?}",
            calls.borrow(),
            deletes.borrow()
        );
        let same = installed_row(a, 3);
        assert_eq!(
            child(&same, id).accessible_checked(),
            checked_before,
            "a wheel must not change a control's value"
        );
        // Return to the top for the next control.
        e(a, "ModsTab::installed-list").scroll(0., 100000.);
        settle();
        assert_eq!(offset(a), 0.);
    }
    assert!(calls.borrow().is_empty() && deletes.borrow().is_empty());
}

// Slint 1.18.1 dispatches every wheel phase to the first TouchArea under the
// cursor (`items/input_items.rs:185-207`) BEFORE the Flickable processes it.
// The installed viewport accepts scroll-event on a child covering its content,
// so winit's standalone `Moved` and the testing backend's PointerScrolled →
// Cancelled take the SAME path: the Flickable sees neither, so no physics
// binding and no private `running_animation` accumulator is ever created. The
// viewport then owns the motion: its first frame is applied during dispatch and
// the remaining frames by a 16ms timer, re-anchored on every new input.
fn wheel(a: &AppWindow, delta_y: f32) {
    let list = e(a, "ModsTab::installed-list");
    let p = list.absolute_position();
    let s = list.size();
    let position = LogicalPoint::new(p.x + s.width / 2., p.y + s.height / 2.);
    a.window()
        .dispatch_event(WindowEvent::internal(BackendMouseEvent::Wheel {
            position,
            delta_x: 0.,
            delta_y,
            phase: TouchPhase::Moved,
        }));
}

fn wheel_installed(a: &AppWindow, cap: f64, bottom: f32) {
    let m = a.global::<ModsModel>();
    let initial = installed_state(&m.get_installed());
    let interior = -5443.;
    // Two consecutive detents from the top, each a complete glide.
    glide_to(a, || wheel(a, -60.), -60., cap);
    glide_to(a, || wheel(a, -60.), -120., cap);
    check_installed_view(a, "two detents", -120.);
    remount_installed(a, -120., cap);

    // A distant detent clamps its target to the extent, then glides to it.
    glide_to(a, || wheel(a, interior + 120.), interior, cap);
    check_installed_view(a, "distant detent", interior);
    remount_installed(a, interior, cap);

    glide_to(a, || wheel(a, -100000.), bottom, cap);
    check_installed_view(a, "wheel bottom", bottom);
    remount_installed(a, bottom, cap);
    glide_to(a, || wheel(a, 120.), bottom + 120., cap);
    glide_to(a, || wheel(a, 100000.), 0., cap);
    check_installed_view(a, "wheel top", 0.);

    // Regression: an external seek while a gesture is still inside its 180ms
    // window. The seek wins immediately, the glide is dropped, and the next
    // detent is re-anchored at the seeked pixel, so it carries exactly its own
    // delta. `mock_elapsed_time(0)` delivers change handlers without firing a
    // timer frame, which is what a Rust-side property change looks like.
    wheel(a, -60.);
    assert!(
        (offset(a) - -60. * ease_out(16.)).abs() < 0.1,
        "the wheel applies its first eased frame itself: {}",
        offset(a)
    );
    m.set_installed_scroll_y(interior);
    mock_elapsed_time(Duration::ZERO);
    check_installed_view(a, "seek wins over glide", interior);
    glide_to(a, || wheel(a, -60.), interior - 60., cap);
    check_installed_view(a, "detent after seek", interior - 60.);
    mock_elapsed_time(Duration::from_millis(400));
    check_installed_view(a, "seek leaves no orphan motion", interior - 60.);

    // A second seek while the same detent is still running.
    wheel(a, -60.);
    m.set_installed_scroll_y(interior);
    mock_elapsed_time(Duration::ZERO);
    check_installed_view(a, "seek again mid-detent", interior);
    glide_to(a, || wheel(a, 60.), interior + 60., cap);
    check_installed_view(a, "upward detent after seek", interior + 60.);

    // Resize clamps a settled position without inventing motion.
    let original = a.window().size();
    a.window().set_size(slint::LogicalSize::new(940., 620.));
    glide_to(
        a,
        || wheel(a, -100000.),
        e(a, "ModsTab::installed-list").size().height - 257. * 48.,
        cap,
    );
    let small = offset(a);
    a.window().set_size(slint::LogicalSize::new(1280., 820.));
    mock_elapsed_time(Duration::ZERO);
    let large = e(a, "ModsTab::installed-list").size().height - 257. * 48.;
    assert!(large > small);
    check_installed_view(a, "grow clamps wheel bottom", large);
    a.window().set_size(original);
    mock_elapsed_time(Duration::from_millis(200));
    check_installed_view(a, "resize does not pin bottom", large);

    // Shrink and grow the real projection between detents. No old direction
    // reappears when the range grows back.
    glide_to(
        a,
        || e(a, "ModsTab::installed-list").scroll(0., 100000.),
        0.,
        cap,
    );
    glide_to(a, || wheel(a, -60.), -60., cap);
    let source = m.get_installed();
    for i in 1..257 {
        let mut row = source.row_data(i).unwrap();
        row.hidden = true;
        source.set_row_data(i, row);
    }
    mock_elapsed_time(Duration::ZERO);
    assert_eq!(offset(a), 0.);
    assert_eq!(names(a, "InstalledModRow::name"), ["fixture-000-Ж.jar"]);
    for i in 1..257 {
        let mut row = source.row_data(i).unwrap();
        row.hidden = false;
        source.set_row_data(i, row);
    }
    mock_elapsed_time(Duration::ZERO);
    check_installed_view(a, "projection restored", 0.);
    mock_elapsed_time(Duration::from_millis(400));
    check_installed_view(a, "no stale motion after filtering", 0.);
    assert_eq!(installed_state(&m.get_installed()), initial);
}

// The viewport's own quadratic ease-out glide. Elapsed time comes from
// `animation-tick()`, so a delayed mock tick shifts a frame to its correct
// position instead of stretching the 180ms span. The first frame is applied
// during dispatch at a virtual 16ms; later frames use the real clock.
fn ease_out(ms: f32) -> f32 {
    let t = (ms / 180.).min(1.);
    1. - (1. - t) * (1. - t)
}
fn offset(a: &AppWindow) -> f32 {
    a.global::<ModsModel>().get_installed_scroll_y()
}
fn glide_frames(a: &AppWindow) -> Vec<f32> {
    let mut seen = vec![offset(a)];
    // Deliver change handlers so the 16ms repeating timer is armed first.
    mock_elapsed_time(Duration::ZERO);
    for _ in 0..20 {
        mock_elapsed_time(Duration::from_millis(16));
        let y = offset(a);
        if (y - seen[seen.len() - 1]).abs() < 0.01 {
            break;
        }
        seen.push(y);
    }
    seen
}
// Completion for geometry-only checks: one armed frame well past 180ms.
fn settle() {
    mock_elapsed_time(Duration::ZERO);
    mock_elapsed_time(Duration::from_millis(200));
}
// One detent, delivered by `dispatch`, must glide to `target`: every frame at
// its clock-derived eased position, monotone, decelerating, exact at the end,
// and bounded by the rows the gesture actually passes over.
fn glide_to(a: &AppWindow, dispatch: impl FnOnce(), target: f32, cap: f64) {
    let from = offset(a);
    let before = metrics(a, "ModsTab::list-metrics")[0];
    dispatch();
    let seen = glide_frames(a);
    check_installed_view(a, "glide settled", target);
    assert!(
        seen.len() > 1,
        "a wheel detent must glide, not jump: {seen:?}"
    );
    for (frame, y) in seen.iter().enumerate() {
        let ms = (16. + 16. * frame as f32).min(180.);
        let expected = from + (target - from) * ease_out(ms);
        assert!(
            (y - expected).abs() < 0.1,
            "frame {frame} at {ms}ms: {y} != {expected}, {seen:?}"
        );
    }
    let mut previous_step = f32::MAX;
    for pair in seen.windows(2) {
        let step = (pair[1] - pair[0]) * (target - pair[0]).signum();
        assert!(step > 0., "a glide moves only toward its target: {seen:?}");
        assert!(
            step <= previous_step + 0.01,
            "a glide decelerates: {seen:?}"
        );
        previous_step = step;
    }
    let rows = ((target - from).abs() / 48.).ceil() as f64;
    let built = metrics(a, "ModsTab::list-metrics")[0] - before;
    assert!(
        built <= rows + 2.,
        "one gesture may construct each visited row once: {before} -> {built}, travel {rows}, cap {cap}"
    );
    assert_eq!(metrics(a, "ModsTab::list-metrics")[1], 257.);
}
fn server_card(a: &AppWindow, index: usize) -> ElementHandle {
    let name = format!("Server-{index:03}-Ж");
    let mut matches = ElementHandle::find_by_element_id(a, "ServersScreen::card")
        .filter(|item| item.accessible_item_index() == Some(index));
    let card = matches.next().unwrap_or_else(|| {
        panic!(
            "missing live server card {index} at {:?}, grid={:?}, live={:?}",
            a.window().size(),
            metrics(a, "ServersScreen::grid-metrics"),
            names(a, "ServerCard::name")
        )
    });
    assert!(matches.next().is_none(), "duplicate card {index}");
    assert_eq!(card.accessible_item_index(), Some(index));
    assert_eq!(
        child(&card, "ServerCard::name")
            .accessible_label()
            .as_deref(),
        Some(name.as_str())
    );
    card
}

fn server_body(a: &AppWindow, index: usize) -> ElementHandle {
    let grid = e(a, "ServersScreen::grid");
    let card = server_card(a, index);
    inside(&card, &grid);
    let area = child(&card, "ServerCard::area");
    let focus = child(&card, "ServerCard::focus");
    let size = a.window().size();
    let columns = match size.width {
        940 => 2,
        1280 => 3,
        1536 => 4,
        _ => panic!("unexpected grid fixture {size:?}"),
    };
    let width = (size.width as f32 - 40. - (columns - 1) as f32 * 16.) / columns as f32;
    let x = 20. + (index % columns) as f32 * (width + 16.);
    let y = 92. + (index / columns) as f32 * 166. + a.global::<ServersModel>().get_scroll_y();
    for (item, height) in [(&card, 150.), (&focus, 150.), (&area, 100.)] {
        let p = item.absolute_position();
        let s = item.size();
        assert!(
            (p.x - x).abs() < 0.1
                && (p.y - y).abs() < 0.1
                && (s.width - width).abs() < 0.1
                && s.height == height,
            "card {index} at {size:?}: {p:?}+{s:?}, expected ({x},{y}) {width}×{height}"
        );
    }
    area
}

fn check_server_open(
    a: &AppWindow,
    opened: &RefCell<Vec<String>>,
    before: usize,
    index: usize,
    focus: &str,
) {
    // last() conflates a missed Return with opening the previous card again.
    // Keep the actual callback slice, independently of focus and accessibility.
    assert_eq!(
        &opened.borrow()[before..],
        [format!("server-{index:03}")],
        "{focus} activation at {:?}, grid={:?}, names={:?}, focus={:?}",
        a.window().size(),
        metrics(a, "ServersScreen::grid-metrics"),
        names(a, "ServerCard::name"),
        names(a, "ServerCard::probe-focus")
    );
    let card = server_card(a, index);
    inside(&card, &e(a, "ServersScreen::grid"));
    assert_eq!(
        child(&card, "ServerCard::probe-focus")
            .accessible_label()
            .as_deref(),
        Some(focus),
        "focus on {index} at {:?}",
        a.window().size()
    );
}

fn click_server(a: &AppWindow, opened: &RefCell<Vec<String>>, index: usize) {
    let before = opened.borrow().len();
    click(a, &server_body(a, index));
    check_server_open(a, opened, before, index, "logical");
}

fn navigate_server(a: &AppWindow, opened: &RefCell<Vec<String>>, movement: Key, index: usize) {
    let before = opened.borrow().len();
    key(a, movement);
    assert_eq!(opened.borrow().len(), before, "navigation cannot activate");
    key(a, Key::Return);
    check_server_open(a, opened, before, index, "keyboard");
}

fn last_server(a: &AppWindow, columns: usize) {
    let grid = e(a, "ServersScreen::grid");
    let tail = server_card(a, 256);
    inside(&tail, &grid);
    let last_top = (256 / columns) as f32 * 166.;
    assert_eq!(
        a.global::<ServersModel>().get_scroll_y(),
        grid.size().height - last_top - 150.
    );
    assert_eq!(
        tail.absolute_position().y + 150.,
        grid.absolute_position().y + grid.size().height
    );
    let x = grid.absolute_position().x + (256 % columns) as f32 * (tail.size().width + 16.);
    assert!((tail.absolute_position().x - x).abs() < 0.1);
}
fn installed(a: &AppWindow, expected_update: &str) {
    let m = a.global::<ModsModel>();
    m.set_ready(true);
    m.set_installed_snapshot(true);
    let source = ModelRc::new(VecModel::from(
        (0..257)
            .map(|i| InstalledMod {
                name: format!("fixture-{i:03}-Ж.jar").into(),
                display_name: format!("fixture-{i:03}-Ж").into(),
                enabled: i % 2 == 0,
                selected: i % 11 == 0,
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ));
    let expected: BTreeSet<_> = source.iter().map(|r| r.name.to_string()).collect();
    m.set_installed(source.clone());
    m.set_installed_rows(mods_presentation::visible_installed(source.clone()));
    a.global::<ServerView>().set_active_tab("mods".into());
    a.global::<Nav>().set_current_screen("server".into());
    let list = e(a, "ModsTab::installed-list");
    let initial = metrics(a, "ModsTab::list-metrics");
    let cap = (initial[3] / 48.).ceil() * 3. + 8.;
    assert!(
        initial[0] > 0. && initial[0] <= cap && cap < 100.,
        "{initial:?}"
    );
    assert_eq!(
        child(&installed_row(a, 0), "InstalledModRow::update")
            .accessible_label()
            .as_deref(),
        Some(expected_update)
    );
    // Testing-backend Cancelled path: every large jump is an eased glide now.
    // Frames are proven once in `wheel_installed`; here a single late tick
    // settles each jump and the budget still bounds rows actually visited.
    let bottom = list.size().height - 257. * 48.;
    for delta in [-100000., 100000.].into_iter().cycle().take(40) {
        let before = metrics(a, "ModsTab::list-metrics")[0];
        list.scroll(0., delta);
        settle();
        let target = if delta < 0. { bottom } else { 0. };
        check_installed_view(a, "single wheel jump", target);
        assert!(metrics(a, "ModsTab::list-metrics")[0] - before <= 257. + 2.);
    }
    // A bottom-only clamp would not restore an interior partial row.
    let interior = -113. * 48. - 19.;
    glide_to(a, || list.scroll(0., interior), interior, cap);
    check_installed_view(a, "single distant wheel", interior);
    remount_installed(a, interior, cap);
    glide_to(
        a,
        || e(a, "ModsTab::installed-list").scroll(0., 100000.),
        0.,
        cap,
    );
    check_installed_view(a, "return to first row", 0.);
    wheel_installed(a, cap, bottom);
    wheel_clock_and_direction(a, cap, bottom);
    wheel_bursts_and_interruptions(a, cap, bottom);
    wheel_over_row_controls(a);
    // A physical click still reaches the row's own control after a glide.
    e(a, "ModsTab::installed-list").scroll(0., 100000.);
    settle();
    check_installed_view(a, "before post-glide click", 0.);
    let clicks = Rc::new(RefCell::new(Vec::<(String, bool)>::new()));
    let recorded = clicks.clone();
    m.on_toggle(move |name, enabled| recorded.borrow_mut().push((name.to_string(), enabled)));
    click(a, &child(&installed_row(a, 0), "InstalledModRow::toggle"));
    assert_eq!(*clicks.borrow(), [("fixture-000-Ж.jar".to_owned(), false)]);
    let list = e(a, "ModsTab::installed-list");
    let mut seen = BTreeSet::new();
    // Frame-by-frame easing is proven in `wheel_installed`; for this 257-step
    // traversal one clock jump settles each detent, keeping the row-reachability
    // coverage without ~12 backend turns per row.
    for _ in 0..257 {
        let visible = names(a, "InstalledModRow::name");
        assert!(!visible.is_empty());
        assert!(visible.windows(2).all(|v| v[0] < v[1]), "source order");
        seen.extend(visible);
        let expected = (offset(a) - 48.).max(bottom);
        let before = metrics(a, "ModsTab::list-metrics")[0];
        list.scroll(0., -48.);
        settle();
        assert!(
            (offset(a) - expected).abs() < 0.1,
            "row step must land on its target: {} != {expected}",
            offset(a)
        );
        assert!(metrics(a, "ModsTab::list-metrics")[0] - before <= 3.);
    }
    assert_eq!(
        seen, expected,
        "every row remains reachable; no window gaps"
    );
    let before = m.get_installed_scroll_y();
    check_installed_view(a, "row-by-row bottom", bottom);
    let mut last = source.row_data(256).unwrap();
    last.enabled = false;
    last.selected = true;
    source.set_row_data(256, last.clone());
    e(a, "ModsTab::installed-row");
    assert!(
        (m.get_installed_scroll_y() - before).abs() < 0.1,
        "status update preserves scroll"
    );
    remount_installed(a, before, cap);
    let tail = installed_row(a, 256);
    inside(&tail, &e(a, "ModsTab::installed-list"));
    assert_eq!(
        child(&tail, "InstalledModRow::toggle").accessible_checked(),
        Some(false)
    );
    for index in 0..256 {
        let mut row = source.row_data(index).unwrap();
        row.hidden = true;
        source.set_row_data(index, row);
    }
    m.set_installed_query("fixture-256".into());
    m.set_visible_count(1);
    mock_elapsed_time(Duration::ZERO);
    assert_eq!(
        names(a, "InstalledModRow::name"),
        vec![last.name.to_string()]
    );
    assert_eq!(m.get_installed().row_count(), 257, "filter is only a view");
    assert!(
        m.get_installed_scroll_y().abs() < 0.1,
        "short view clamps offset"
    );
    last.hidden = true;
    source.set_row_data(256, last.clone());
    m.set_visible_count(0);
    e(a, "ModsTab::no-installed-matches");
    assert!(names(a, "InstalledModRow::name").is_empty());
    assert_eq!(m.get_installed_rows().row_count(), 0);
    assert!(m.get_installed_scroll_y().abs() < 0.1);
    last.hidden = false;
    source.set_row_data(256, last.clone());
    for index in 0..256 {
        let mut row = source.row_data(index).unwrap();
        row.hidden = false;
        source.set_row_data(index, row);
    }
    m.set_installed_query("".into());
    m.set_visible_count(257);
    mock_elapsed_time(Duration::ZERO);
    check_installed_view(a, "filter cleared", 0.);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = calls.clone();
    m.on_toggle(move |name, value| recorded.borrow_mut().push((name.to_string(), value)));
    let update = child(&installed_row(a, 0), "InstalledModRow::update");
    assert_eq!(update.accessible_label().as_deref(), Some(expected_update));
    click(a, &update);
    key(a, Key::Tab); // first Delete
    key(a, Key::Tab); // next row's Toggle
    for index in 1..31 {
        key(a, " ");
        assert_eq!(
            calls.borrow().len(),
            index,
            "Tab to row {index}: focused toggle {:?}, metrics={:?}",
            m.get_focused_toggle_name(),
            metrics(a, "ModsTab::list-metrics")
        );
        assert_eq!(
            calls.borrow().last().unwrap().0,
            format!("fixture-{index:03}-Ж.jar"),
            "real Tab crosses virtual viewport boundaries without skipping rows"
        );
        key(a, Key::Tab);
        key(a, Key::Tab);
        key(a, Key::Tab);
    }
    key(a, Key::End);
    key(a, " ");
    assert_eq!(calls.borrow().last().unwrap().0, last.name.as_str());
    check_installed_view(a, "keyboard End", bottom);
    inside(&installed_row(a, 256), &e(a, "ModsTab::installed-list"));
    key(a, Key::Backtab); // Conditional Delete in the previous virtual row.
    let previous = installed_row(a, 255);
    inside(&previous, &e(a, "ModsTab::installed-list"));
    let delete = previous
        .query_descendants()
        .match_id("InstalledModRow::delete")
        .find_first()
        .unwrap();
    assert_eq!(
        delete
            .query_descendants()
            .match_id("FileAction::probe-focus")
            .find_first()
            .unwrap()
            .accessible_label()
            .as_deref(),
        Some("focused")
    );
    key(a, Key::Tab);
    key(a, " ");
    assert_eq!(calls.borrow().last().unwrap().0, last.name.as_str());
    key(a, Key::Home);
    key(a, " ");
    assert_eq!(calls.borrow().last().unwrap().0, "fixture-000-Ж.jar");
    wheel(a, -60.);
    assert!(
        (offset(a) - -60. * ease_out(16.)).abs() < 0.1,
        "the wheel applies its first eased frame itself: {}",
        offset(a)
    );
    check_installed_view(a, "keyboard interrupt start", -60. * ease_out(16.));
    key(a, Key::Home);
    check_installed_view(a, "Home cancels downward wheel", 0.);
    mock_elapsed_time(Duration::from_millis(400));
    check_installed_view(a, "Home leaves no orphan motion", 0.);
    key(a, " ");
    assert_eq!(calls.borrow().last().unwrap().0, "fixture-000-Ж.jar");
    // Reflow the existing conditional workspace, not an always-mounted
    // replacement. Reacquire live handles after each geometry change.
    let original = a.window().size();
    for (width, height) in [(1280., 820.), (940., 620.)] {
        a.window().set_size(slint::LogicalSize::new(width, height));
        key(a, Key::End);
        key(a, " ");
        assert_eq!(calls.borrow().last().unwrap().0, last.name.as_str());
        let viewport = e(a, "ModsTab::installed-list").size().height;
        check_installed_view(a, "End after resize", viewport - 257. * 48.);
        inside(&installed_row(a, 256), &e(a, "ModsTab::installed-list"));
        key(a, Key::Home);
        key(a, " ");
        assert_eq!(calls.borrow().last().unwrap().0, "fixture-000-Ж.jar");
        inside(&installed_row(a, 0), &e(a, "ModsTab::installed-list"));
    }
    a.window().set_size(original);
    let selected = Rc::new(RefCell::new(Vec::new()));
    let recorded = selected.clone();
    m.on_select_row(move |name| recorded.borrow_mut().push(name.to_string()));
    m.set_selecting(true);
    key(a, Key::Tab); // Skip the now-disabled enable switch, reach row checkbox.
    key(a, " ");
    assert_eq!(selected.borrow().last().unwrap(), "fixture-000-Ж.jar");
    key(a, Key::End);
    key(a, " ");
    assert_eq!(selected.borrow().last().unwrap(), last.name.as_str());
    key(a, Key::Backtab);
    key(a, " ");
    assert_eq!(selected.borrow().last().unwrap(), "fixture-255-Ж.jar");
    inside(&installed_row(a, 255), &e(a, "ModsTab::installed-list"));
    key(a, Key::Tab);
    key(a, " ");
    assert_eq!(selected.borrow().last().unwrap(), last.name.as_str());
    assert_eq!(selected.borrow().len(), 4, "one selection per Space");
    m.set_selecting(false);
}
fn controlled_recycle(a: &AppWindow) {
    let m = a.global::<ModsModel>();
    let source = ModelRc::new(VecModel::from(
        (0..257)
            .map(|i| InstalledMod {
                name: format!("fixture-{i:03}-Ж.jar").into(),
                enabled: true,
                selected: i % 7 == 0,
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ));
    m.set_installed(source.clone());
    m.set_installed_rows(mods_presentation::visible_installed(source.clone()));
    m.set_installed_scroll_y(0.);
    mock_elapsed_time(Duration::ZERO);
    let calls = Rc::new(RefCell::new(Vec::<(String, bool)>::new()));
    let recorded = calls.clone();
    // Intentionally withhold acknowledgement, as the async controller does.
    m.on_toggle(move |name, value| recorded.borrow_mut().push((name.to_string(), value)));
    let toggle = child(&installed_row(a, 0), "InstalledModRow::toggle");
    let p = toggle.absolute_position();
    let s = toggle.size();
    let position = slint::LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.);
    a.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    a.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    // The same view index retains its delegate on row_changed.
    // Its TouchArea is still pressed, but the model now names a different JAR.
    let mut replacement = source.row_data(0).unwrap();
    replacement.name = "replacement.jar".into();
    source.set_row_data(0, replacement.clone());
    a.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert!(
        calls.borrow().is_empty(),
        "A→B under a held pointer must not toggle B"
    );
    let toggle = child(&row_named(a, "replacement.jar"), "InstalledModRow::toggle");
    toggle.mock_single_click(PointerEventButton::Left);
    assert_eq!(*calls.borrow(), vec![("replacement.jar".to_owned(), false)]);
    assert_eq!(
        toggle.accessible_checked(),
        Some(true),
        "intent alone cannot commit state"
    );
    let before = installed_state(&source);
    assert!(gallery::acknowledge_fixture_toggle(a, "fixture-000-Ж.jar", false).is_err());
    assert_eq!(
        installed_state(&source),
        before,
        "a retired filename cannot authorize its replacement"
    );
    // Reconciliation must also retire logical keyboard focus, not transfer an
    // old focused switch to the new model identity at the same view index.
    click(
        a,
        &child(&row_named(a, "replacement.jar"), "InstalledModRow::update"),
    );
    key(a, Key::Backtab);
    replacement.name = "replacement-focus.jar".into();
    source.set_row_data(0, replacement.clone());
    key(a, " ");
    assert_eq!(
        calls.borrow().len(),
        1,
        "old keyboard focus must not toggle a new identity"
    );
    let toggle = child(
        &row_named(a, "replacement-focus.jar"),
        "InstalledModRow::toggle",
    );
    let p = toggle.absolute_position();
    let s = toggle.size();
    let position = slint::LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.);
    a.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    a.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    replacement.enabled = false;
    source.set_row_data(0, replacement);
    a.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert_eq!(
        calls.borrow().len(),
        1,
        "status acknowledgement during a press cancels that stale gesture"
    );
    let toggle = child(
        &row_named(a, "replacement-focus.jar"),
        "InstalledModRow::toggle",
    );
    let p = toggle.absolute_position();
    let s = toggle.size();
    let position = slint::LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.);
    a.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    a.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    m.set_selecting(true);
    a.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert_eq!(
        calls.borrow().len(),
        1,
        "selection-mode admission must cancel a held enable-switch gesture"
    );
    m.set_selecting(false);
    let bottom = e(a, "ModsTab::installed-list").size().height - 257. * 48.;
    // One gesture is an eased sweep, so its constructor budget is the number of
    // rows it actually passes through, asserted per gesture below.
    for delta in [-100000., 100000.].into_iter().cycle().take(8) {
        let before = metrics(a, "ModsTab::list-metrics")[0];
        e(a, "ModsTab::installed-list").scroll(0., delta);
        settle();
        let target = if delta < 0. { bottom } else { 0. };
        assert!((offset(a) - target).abs() < 0.1);
        assert!(metrics(a, "ModsTab::list-metrics")[0] - before <= 257. + 2.);
    }
    e(a, "ModsTab::installed-list").scroll(0., -100000.);
    settle();
    assert!(
        ElementHandle::find_by_element_id(a, "ModsTab::installed-row")
            .all(|r| r.accessible_label().as_deref() != Some("replacement-focus.jar"))
    );
    let last_name = "fixture-256-Ж.jar";
    let row = row_named(a, last_name);
    inside(&row, &e(a, "ModsTab::installed-list"));
    let toggle = child(&row, "InstalledModRow::toggle");
    let before = installed_state(&source);
    for _ in 0..2 {
        toggle.mock_single_click(PointerEventButton::Left);
    }
    assert_eq!(
        &calls.borrow()[1..],
        &[(last_name.to_owned(), false), (last_name.to_owned(), false)]
    );
    assert_eq!(
        installed_state(&source),
        before,
        "delayed/failed requests cannot change any local state"
    );
    key(a, " ");
    assert_eq!(
        calls.borrow().len(),
        3,
        "recycled pointer activation cannot leave stale keyboard admission"
    );
    e(a, "ModsTab::installed-list").scroll(0., 100000.);
    settle();
    gallery::acknowledge_fixture_toggle(a, last_name, false).unwrap(); // Completion while offscreen.
    let after = installed_state(&source);
    assert_eq!(
        &after[..256],
        &before[..256],
        "completion changes no neighbour/status/selection"
    );
    assert_eq!(
        after[256],
        (format!("{last_name}.disabled"), false, before[256].2)
    );
    e(a, "ModsTab::installed-list").scroll(0., -100000.);
    settle();
    let disabled = format!("{last_name}.disabled");
    let toggle = child(&row_named(a, &disabled), "InstalledModRow::toggle");
    assert_eq!(
        toggle.accessible_checked(),
        Some(false),
        "recreated delegate reads acknowledged status"
    );
    assert!(toggle
        .accessible_label()
        .unwrap()
        .ends_with(disabled.as_str()));
    toggle.mock_single_click(PointerEventButton::Left);
    assert_eq!(calls.borrow().last(), Some(&(disabled.clone(), true)));
    assert_eq!(toggle.accessible_checked(), Some(false));
    gallery::acknowledge_fixture_toggle(a, &disabled, true).unwrap();
    assert_eq!(
        child(&row_named(a, last_name), "InstalledModRow::toggle").accessible_checked(),
        Some(true)
    );
    // Also cover full source replacement, not only the stable-model fixture
    // repair. Custom hosts must bind the matching filtered view explicitly.
    let snapshot = ModelRc::new(VecModel::from(source.iter().collect::<Vec<_>>()));
    let mut first = snapshot.row_data(0).unwrap();
    first.name = "new-snapshot.jar.disabled".into();
    first.enabled = false;
    snapshot.set_row_data(0, first);
    m.set_installed(snapshot.clone());
    m.set_installed_rows(mods_presentation::visible_installed(snapshot.clone()));
    e(a, "ModsTab::installed-list").scroll(0., 100000.);
    settle();
    let toggle = child(
        &row_named(a, "new-snapshot.jar.disabled"),
        "InstalledModRow::toggle",
    );
    assert_eq!(toggle.accessible_checked(), Some(false));
    toggle.mock_single_click(PointerEventButton::Left);
    assert_eq!(
        calls.borrow().last(),
        Some(&("new-snapshot.jar.disabled".to_owned(), true))
    );
    assert_eq!(toggle.accessible_checked(), Some(false));
    gallery::acknowledge_fixture_toggle(a, "new-snapshot.jar.disabled", true).unwrap();
    assert_eq!(
        child(&row_named(a, "new-snapshot.jar"), "InstalledModRow::toggle").accessible_checked(),
        Some(true)
    );
    filtered_pointer_targets(a);
}

// Continue with the live 257-row snapshot and its production FilterModel.
// Source row 0 disappears from the view; view index n now names source n+1.
fn filtered_pointer_targets(a: &AppWindow) {
    let m = a.global::<ModsModel>();
    let source = m.get_installed();
    let deletes = Rc::new(RefCell::new(Vec::new()));
    let recorded = deletes.clone();
    m.on_request_delete(move |name| recorded.borrow_mut().push(name.to_string()));
    let delete = child(&row_named(a, "new-snapshot.jar"), "InstalledModRow::delete");
    let p = delete.absolute_position();
    let s = delete.size();
    let position = slint::LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.);
    a.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    a.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    let mut first = source.row_data(0).unwrap();
    first.hidden = true;
    source.set_row_data(0, first);
    assert_eq!(m.get_installed_rows().row_count(), 256);
    assert_eq!(installed_row(a, 1).accessible_item_index(), Some(0));
    // Even before changed handlers run, a retained slot cannot apply the
    // old press to the new filename. A fresh click must work after delivery.
    a.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert!(deletes.borrow().is_empty());
    mock_elapsed_time(Duration::ZERO);
    click(a, &child(&installed_row(a, 1), "InstalledModRow::delete"));
    assert_eq!(*deletes.borrow(), ["fixture-001-Ж.jar"]);
    let before = installed_state(&source);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = calls.clone();
    m.on_toggle(move |name, enabled| recorded.borrow_mut().push((name.to_string(), enabled)));
    let list = e(a, "ModsTab::installed-list");
    let top_switch = |index: usize| {
        let expected = format!("fixture-{:03}-Ж.jar", index + 1);
        assert_eq!(source.row_data(index + 1).unwrap().name, expected);
        assert_eq!(
            m.get_installed_rows().row_data(index).unwrap().name,
            expected
        );
        let row = row_named(a, &expected);
        assert_eq!(row.accessible_item_index(), Some(index));
        inside(&row, &list);
        let switch = child(&row, "InstalledModRow::toggle");
        inside(&switch, &row);
        assert!(switch.accessible_label().unwrap().ends_with(&expected));
        assert_eq!(switch.accessible_checked(), Some(true));
        let p = switch.absolute_position();
        let size = switch.size();
        slint::LogicalPosition::new(p.x + size.width / 2., p.y + size.height / 2.)
    };
    let position = top_switch(0);
    let down = || {
        a.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        a.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
    };
    let up = || {
        a.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
    };
    down();
    up();
    assert_eq!(
        *calls.borrow(),
        vec![("fixture-001-Ж.jar".to_owned(), false)]
    );
    list.scroll(0., -32. * 48.);
    settle();
    assert_eq!(top_switch(32), position);
    // A release in the same turn as a seek must not activate the old slot.
    down();
    m.set_installed_scroll_y(-64. * 48.);
    up();
    assert_eq!(calls.borrow().len(), 1, "release during pending seek");
    mock_elapsed_time(Duration::ZERO);
    assert_eq!(top_switch(64), position);
    list.scroll(0., 32. * 48.);
    settle();
    assert_eq!(top_switch(32), position);
    // Mouse capture can consume wheel events. Force actual delegate destruction
    // through the external offset during the grab. Deliver each property change
    // without advancing time, and prove who occupies the point before release.
    // Even a return to the same name is not a new down.
    for return_to_origin in [false, true] {
        down();
        m.set_installed_scroll_y(-64. * 48.);
        mock_elapsed_time(Duration::ZERO);
        assert_eq!(top_switch(64), position);
        if return_to_origin {
            m.set_installed_scroll_y(-32. * 48.);
            mock_elapsed_time(Duration::ZERO);
            assert_eq!(top_switch(32), position);
        }
        up();
        key(a, " ");
        assert_eq!(calls.borrow().len(), 1, "recycled press or stale Space");
        if !return_to_origin {
            list.scroll(0., 32. * 48.);
            settle();
            assert_eq!(top_switch(32), position);
        }
    }
    down();
    up();
    assert_eq!(
        *calls.borrow(),
        vec![
            ("fixture-001-Ж.jar".to_owned(), false),
            ("fixture-033-Ж.jar".to_owned(), false)
        ]
    );
    assert_eq!(installed_state(&source), before, "no optimistic write");
}
fn servers(a: &AppWindow, expected_open: &str) {
    a.global::<Nav>().set_current_screen("servers".into());
    let model = ModelRc::new(VecModel::from(
        (0..257)
            .map(|i| ServerItem {
                id: format!("server-{i:03}").into(),
                name: format!("Server-{i:03}-Ж").into(),
                status: if i % 2 == 0 { "running" } else { "stopped" }.into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ));
    a.global::<ServersModel>().set_items(model.clone());
    let grid = e(a, "ServersScreen::grid");
    let initial = metrics(a, "ServersScreen::grid-metrics");
    let columns = initial[1] as usize;
    let cap = ((initial[3] / 150.).ceil() + 3.) * initial[1] * 2.;
    assert!(
        initial[0] > 0. && initial[0] <= cap && cap < 100.,
        "{initial:?}"
    );
    assert_eq!(
        server_card(a, 0).accessible_label().as_deref(),
        Some(expected_open)
    );
    grid.scroll(0., -37.);
    assert_eq!(a.global::<ServersModel>().get_scroll_y(), -37.);
    assert_eq!(
        metrics(a, "ServersScreen::grid-metrics")[0],
        initial[0],
        "a sub-row wheel step must not rebuild the whole window"
    );
    assert_eq!(
        server_card(a, columns).absolute_position().y,
        grid.absolute_position().y + 166. - 37.
    );
    for delta in [-100000., 100000.].into_iter().cycle().take(40) {
        let before = metrics(a, "ServersScreen::grid-metrics")[0];
        grid.scroll(0., delta);
        let after = metrics(a, "ServersScreen::grid-metrics");
        assert!(after[0] - before <= cap, "{before} -> {after:?}");
        if delta < 0. {
            last_server(a, columns);
        } else {
            assert_eq!(a.global::<ServersModel>().get_scroll_y(), 0.);
            inside(&server_card(a, 0), &grid);
        }
    }
    grid.scroll(0., 100000.);
    let mut seen = BTreeSet::new();
    for _ in 0..130 {
        seen.extend(names(a, "ServerCard::name"));
        grid.scroll(0., -166.);
    }
    assert_eq!(
        seen,
        model
            .iter()
            .map(|r| r.name.to_string())
            .collect::<BTreeSet<_>>()
    );
    last_server(a, columns);
    let offset = a.global::<ServersModel>().get_scroll_y();
    let mut last = model.row_data(256).unwrap();
    last.status = "starting".into();
    model.set_row_data(256, last);
    e(a, "ServersScreen::card");
    assert!((offset - a.global::<ServersModel>().get_scroll_y()).abs() < 0.1);
    a.global::<Nav>().set_current_screen("import".into());
    e(a, "ImportScreen::back");
    a.global::<Nav>().set_current_screen("servers".into());
    e(a, "ServersScreen::card");
    assert!((offset - a.global::<ServersModel>().get_scroll_y()).abs() < 0.1);
    last_server(a, columns);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let recorded = opened.clone();
    a.global::<ServersModel>()
        .on_open_server(move |id| recorded.borrow_mut().push(id.to_string()));
    click_server(a, &opened, 256);
    assert_eq!(*opened.borrow(), ["server-256"]);
    e(a, "ServersScreen::grid").scroll(0., 100000.);
    click_server(a, &opened, 0);
    navigate_server(a, &opened, Key::End, 256);
    last_server(a, columns);
    navigate_server(a, &opened, Key::Home, 0);
    navigate_server(a, &opened, Key::RightArrow, 1);
    navigate_server(a, &opened, Key::LeftArrow, 0);
    let original = a.window().size();
    for (width, height, columns) in [(1536., 820., 4), (940., 620., 2), (1280., 820., 3)] {
        // Reflow can recycle grid-row delegates. Enter the fresh first card
        // with a real pointer, then prove keyboard reveal without scrolling
        // or assigning focus/offsets from this test.
        a.window().set_size(slint::LogicalSize::new(width, height));
        let geometry = metrics(a, "ServersScreen::grid-metrics");
        assert_eq!(geometry[1], columns as f64);
        assert_eq!(geometry[2], 0.);
        assert_eq!(geometry[3], f64::from(height) - 116.);
        click_server(a, &opened, 0);
        navigate_server(a, &opened, Key::End, 256);
        last_server(a, columns);
        navigate_server(a, &opened, Key::UpArrow, 256 - columns);
        key(a, Key::Home);
        let step = columns
            * ((geometry[3] / 166.).floor() as usize)
                .saturating_sub(1)
                .max(1);
        navigate_server(a, &opened, Key::PageDown, step);
        key(a, Key::Home);
        // Independent hit at the last row after the keyboard-only sequence.
        // No wheel or offset setter to repair an incomplete reveal.
        key(a, Key::End);
        last_server(a, columns);
        click_server(a, &opened, 256);
        key(a, Key::Home);
    }
    a.window().set_size(original);
    click_server(a, &opened, 0);
    key(a, Key::End);
    last_server(a, columns);
    // Nonempty→empty destroys the conditional viewport. Its local request
    // state must retire with it, without retaining stale delegate handles.
    let snapshot = model.iter().collect::<Vec<_>>();
    a.global::<ServersModel>()
        .set_items(ModelRc::new(VecModel::from(vec![snapshot[0].clone()])));
    // Deliver ScrollView's content-height change, without any input or offset setter.
    slint::platform::update_timers_and_animations();
    inside(&server_card(a, 0), &e(a, "ServersScreen::grid"));
    assert!(a.global::<ServersModel>().get_scroll_y().abs() < 0.1);
    a.global::<ServersModel>().set_items(ModelRc::default());
    e(a, "ServersScreen::empty");
    assert_eq!(
        ElementHandle::find_by_element_id(a, "ServersScreen::grid").count(),
        0
    );
    a.global::<ServersModel>()
        .set_items(ModelRc::new(VecModel::from(snapshot)));
    click_server(a, &opened, 0);
    navigate_server(a, &opened, Key::End, 256);
    last_server(a, columns);
    navigate_server(a, &opened, Key::Home, 0);
    server_identity_changes(a, &opened);
}

fn server_identity_changes(a: &AppWindow, opened: &RefCell<Vec<String>>) {
    let servers = a.global::<ServersModel>();
    let items = servers.get_items();
    let original = items.row_data(0).unwrap();
    let mut replacement = original.clone();
    // Same label, status and slot; only the authoritative ID changes.
    replacement.id = "replacement".into();
    let before = opened.borrow().len();
    items.set_row_data(0, replacement.clone());
    key(a, Key::Return);
    items.set_row_data(0, original.clone());
    key(a, " ");
    assert_eq!(opened.borrow().len(), before, "no inherited keyboard lease");

    let managed = Rc::new(RefCell::new(Vec::new()));
    let calls = managed.clone();
    servers.on_open_server_settings(move |id| calls.borrow_mut().push(id.to_string()));
    for id in ["ServerCard::area", "ServerCard::manage"] {
        for return_to_origin in [false, true] {
            let target = child(&server_card(a, 0), id);
            let p = target.absolute_position();
            let size = target.size();
            let position =
                slint::LogicalPosition::new(p.x + size.width / 2., p.y + size.height / 2.);
            let button = PointerEventButton::Left;
            a.window()
                .dispatch_event(WindowEvent::PointerMoved { position });
            a.window()
                .dispatch_event(WindowEvent::PointerPressed { position, button });
            items.set_row_data(0, replacement.clone());
            if return_to_origin {
                mock_elapsed_time(Duration::ZERO);
                items.set_row_data(0, original.clone());
            }
            a.window()
                .dispatch_event(WindowEvent::PointerReleased { position, button });
            assert_eq!(opened.borrow().len(), before, "retargeted press: {id}");
            assert!(managed.borrow().is_empty(), "retargeted press: {id}");
            items.set_row_data(0, original.clone());
            mock_elapsed_time(Duration::ZERO);
        }
    }
    click(a, &child(&server_card(a, 0), "ServerCard::manage"));
    assert_eq!(*managed.borrow(), ["server-000"]);
    assert_eq!(opened.borrow().len(), before, "footer opened the body");
    click_server(a, opened, 0);
}

#[test]
fn large_lists_bound_delegate_work_and_preserve_order_filter_focus_and_scroll() {
    i_slint_backend_testing::init_integration_test_with_mock_time();
    for (language, update, open) in [
        ("en", "Update fixture-000-Ж.jar", "Open server Server-000-Ж"),
        (
            "ru",
            "Обновить fixture-000-Ж.jar",
            "Открыть сервер Server-000-Ж",
        ),
    ] {
        for (width, height) in [(940., 620.), (1280., 820.)] {
            eprintln!("virtual_lists_ui: {language} {width}×{height}");
            let app = AppWindow::new().unwrap();
            // The generated constructor registers the bundle, not backend init.
            slint::select_bundled_translation(language).unwrap();
            mods_presentation::bind_installed_viewport(&app);
            app.window()
                .set_size(slint::LogicalSize::new(width, height));
            app.show().unwrap();
            installed(&app, update);
            controlled_recycle(&app);
            servers(&app, open);
            app.hide().unwrap();
        }
    }
}

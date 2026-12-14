//! Theme/hover/transition presentation only. Real process independence is in
//! process::review_tests with owned harmless children, not this view fixture.
#[path = "../examples/support/gallery.rs"]
mod gallery;
use i_slint_backend_testing::ElementHandle;
use mc_server_manager_lib::{services::theme, AppWindow, Nav, ServersModel, Theme};
use slint::{
    platform::{Key, PointerEventButton, WindowEvent},
    ComponentHandle, Model,
};
use std::{cell::RefCell, rc::Rc};
fn child(parent: &ElementHandle, id: &str) -> ElementHandle {
    parent
        .query_descendants()
        .match_id(id)
        .find_first()
        .unwrap_or_else(|| panic!("missing {id}"))
}
fn move_to(app: &AppWindow, x: f32, y: f32) {
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(x, y),
    });
}
async fn wait(ms: u64) {
    // Deterministic pinned-backend time: ticks actual animation bindings,
    // Tooltip timers and conditional popup destruction, not a wall-clock guess.
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(ms));
}
fn key(app: &AppWindow, k: impl Into<slint::SharedString>) {
    let text = k.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}
fn rgb(text: &str) -> [f64; 3] {
    text.split(',')
        .map(|v| v.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap()
}
fn paints(card: &ElementHandle) -> Vec<[f64; 3]> {
    child(card, "ServerCard::probe-paints")
        .accessible_label()
        .unwrap()
        .split(';')
        .map(rgb)
        .collect()
}
fn outline(card: &ElementHandle) -> [f64; 3] {
    rgb(&child(card, "ServerCard::probe-outline")
        .accessible_label()
        .unwrap())
}
fn luminance(rgb: [f64; 3]) -> f64 {
    let c = rgb.map(|v| {
        let s = v / 255.;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    });
    c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722
}
fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
    let a = luminance(a);
    let b = luminance(b);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
fn close(a: [f64; 3], b: [f64; 3]) {
    assert!(
        a.into_iter().zip(b).all(|(a, b)| (a - b).abs() <= 2.),
        "color {a:?} vs {b:?}"
    );
}
async fn themes_and_hover(app: &AppWindow) {
    gallery::show(app, "servers-reference-stopped", "en", false).unwrap();
    app.window().set_size(slint::LogicalSize::new(1536., 820.));
    let card = ElementHandle::find_by_element_type_name(app, "ServerCard")
        .next()
        .unwrap();
    let action = child(&card, "ServerCard::start-stop");
    for name in theme::IDS[..7].iter().copied().chain(["light"]) {
        gallery::palette_named(app, name);
        move_to(app, 5., 5.);
        let values = paints(&card);
        let accent = app.global::<Theme>().get_accent();
        close(
            values[0],
            [
                accent.red() as f64,
                accent.green() as f64,
                accent.blue() as f64,
            ],
        );
        assert!(
            contrast(values[0], values[1]) >= 4.5,
            "{name} primary contrast {values:?}"
        );
        assert!(
            contrast(values[2], values[3]) >= 4.5,
            "{name} avatar contrast {values:?}"
        );
        let p = action.absolute_position();
        move_to(app, p.x + 10., p.y + 10.);
        let values = paints(&card);
        assert!(
            contrast(values[0], values[1]) >= 4.5,
            "{name} hover contrast {values:?}"
        );
        eprintln!("live palette {name}: primary/hover/avatar contrast >=4.5");
    }
    for base in ["light", "dark"] {
        gallery::palette_named(app, base);
        for (r, g, b) in [
            (255, 255, 0),
            (12, 10, 28),
            (255, 0, 0),
            (0, 255, 0),
            (112, 112, 112),
            (0, 0, 255),
        ] {
            move_to(app, 5., 5.);
            app.global::<Theme>()
                .set_accent(slint::Color::from_rgb_u8(r, g, b));
            let colors = paints(&card);
            close(colors[0], [r as f64, g as f64, b as f64]);
            assert!(contrast(colors[0], colors[1]) >= 4.5);
            assert!(contrast(colors[2], colors[3]) >= 4.5);
            let p = action.absolute_position();
            move_to(app, p.x + 10., p.y + 10.);
            let colors = paints(&card);
            assert!(contrast(colors[0], colors[1]) >= 4.5);
        }
    }
    gallery::palette_named(app, "kanagawa");
    move_to(app, 5., 5.);
    wait(230).await;
    let idle = outline(&card);
    let p = card.absolute_position();
    move_to(app, p.x + 200., p.y + 45.);
    let immediate = outline(&card);
    wait(70).await;
    let midway = outline(&card);
    wait(160).await;
    let hovered = outline(&card);
    close(immediate, idle);
    assert_ne!(midway, idle);
    assert_ne!(midway, hovered);
    let accent = app.global::<Theme>().get_accent();
    let edge = app.global::<Theme>().get_edge();
    let accent = [
        accent.red() as f64,
        accent.green() as f64,
        accent.blue() as f64,
    ];
    let edge = [edge.red() as f64, edge.green() as f64, edge.blue() as f64];
    close(
        hovered,
        std::array::from_fn(|i| accent[i] * 0.55 + edge[i] * 0.45),
    );
    assert!(card
        .query_descendants()
        .match_id("ServerCard::console")
        .find_first()
        .is_none());
    let gear = child(&card, "ServerCard::manage");
    let p = gear.absolute_position();
    move_to(app, p.x + 10., p.y + 10.);
    wait(230).await;
    close(outline(&card), hovered);
    let opens = Rc::new(RefCell::new(Vec::new()));
    let c = opens.clone();
    app.global::<ServersModel>()
        .on_open_server_settings(move |id| c.borrow_mut().push(id.to_string()));
    let c = opens.clone();
    app.global::<ServersModel>()
        .on_open_server(move |_| c.borrow_mut().push("unexpected body dispatch".into()));
    gear.mock_single_click(PointerEventButton::Left);
    assert_eq!(
        *opens.borrow(),
        ["comparison-0"],
        "footer click must not bubble to body"
    );
    move_to(app, 5., 5.);
    wait(70).await;
    let leaving = outline(&card);
    wait(160).await;
    close(outline(&card), idle);
    assert_ne!(leaving, idle);
    assert_ne!(leaving, hovered);
    child(&card, "ServerCard::body").mock_single_click(PointerEventButton::Left);
    move_to(app, 5., 5.);
    wait(230).await;
    close(outline(&card), idle);
    key(app, Key::Tab);
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    key(app, Key::Tab);
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
    close(outline(&card), accent);
    eprintln!("180ms actual animated binding, deterministic mock clock: idle={idle:?} immediate={immediate:?} 70ms={midway:?} settled={hovered:?} leaving70ms={leaving:?}; footer observed; pointer has no ring; real Tab body focus accent immediate");
    app.global::<Nav>().set_current_screen("import".into());
    ElementHandle::find_by_element_id(app, "ImportScreen::back")
        .next()
        .unwrap()
        .size();
}

struct Card {
    root: ElementHandle,
    action: ElementHandle,
}

// Both fixtures belong in the first row at every breakpoint. No wheel,
// offset setter or focus repair: require both live targets simultaneously.
fn live_pair(app: &AppWindow) -> [Card; 2] {
    let size = app.window().size();
    let cols = match size.width {
        940 => 2.,
        1280 => 3.,
        1536 => 4.,
        _ => panic!("unexpected fixture size {size:?}"),
    };
    let width = (size.width as f32 - 40. - 16. * (cols - 1.)) / cols;
    let servers = app.global::<ServersModel>();
    let items = servers.get_items();
    assert_eq!(items.row_count(), 2);
    let mut cards = ElementHandle::find_by_element_type_name(app, "ServerCard");
    let pair = std::array::from_fn(|i| {
        let (id, name) = [("polish-a", "Polish Alpha"), ("polish-b", "Polish Beta")][i];
        let row = items.row_data(i).unwrap();
        assert_eq!((row.id.as_str(), row.name.as_str()), (id, name));
        let root = cards
            .next()
            .unwrap_or_else(|| panic!("missing {id} at {size:?}"));
        assert_eq!(root.accessible_item_index(), Some(i));
        assert_eq!(
            child(&root, "ServerCard::name")
                .accessible_label()
                .as_deref(),
            Some(name)
        );
        let p = root.absolute_position();
        assert!(
            (p.x - 20. - i as f32 * (width + 16.)).abs() < 0.1,
            "{id} {p:?} at {size:?}"
        );
        assert!((p.y - 92.).abs() < 0.1 && (root.size().width - width).abs() < 0.1);
        assert_eq!(root.size().height, 150.);
        assert!(p.y + 150. <= size.height as f32);
        let action = child(&root, "ServerCard::start-stop");
        let pos = action.absolute_position();
        assert!((pos.x - p.x - 12.).abs() < 0.1 && (pos.y - p.y - 108.).abs() < 0.1);
        assert_eq!(action.size().height, 34.);
        assert!(action.size().width > 0.);
        let gear = child(&root, "ServerCard::manage");
        let delete = child(&root, "ServerCard::delete");
        assert!(pos.x + action.size().width + 4. <= gear.absolute_position().x + 0.1);
        assert!(delete.absolute_position().x + delete.size().width <= p.x + width - 12. + 0.1);
        assert_eq!(
            root.query_descendants()
                .match_id("ServerCard::restart")
                .find_first()
                .is_some(),
            row.status == "running"
        );
        let tip = format!(
            "{} · {name}",
            action
                .accessible_label()
                .unwrap_or_else(|| panic!("missing action label for {id} at {size:?}"))
        );
        assert_eq!(
            action.accessible_description().as_deref(),
            Some(tip.as_str())
        );
        Card { root, action }
    });
    assert!(cards.next().is_none());
    assert_eq!(servers.get_scroll_y(), 0.);
    assert!(!servers.get_list_confirm_delete() && !servers.get_list_confirm_restart());
    pair
}

fn set_status(app: &AppWindow, index: usize, status: &str) {
    let items = app.global::<ServersModel>().get_items();
    let mut row = items.row_data(index).unwrap();
    row.status = status.into();
    items.set_row_data(index, row);
}

fn wire_pair(app: &AppWindow) -> Rc<RefCell<Vec<String>>> {
    let servers = app.global::<ServersModel>();
    let original = servers.get_items();
    let mut a = original.row_data(1).unwrap();
    a.id = "polish-a".into();
    a.name = "Polish Alpha".into();
    let mut b = original.row_data(0).unwrap();
    b.id = "polish-b".into();
    b.name = "Polish Beta".into();
    servers.set_items(gallery::list(vec![a, b]));
    let log = Rc::new(RefCell::new(Vec::new()));
    for (command, from, to) in [
        ("stop", "running", "stopping"),
        ("start", "stopped", "starting"),
    ] {
        let calls = log.clone();
        let weak = app.as_weak();
        let record = move |id: slint::SharedString| {
            calls.borrow_mut().push(format!("{command}:{id}"));
            let app = weak.upgrade().unwrap();
            let items = app.global::<ServersModel>().get_items();
            let index = items.iter().position(|row| row.id == id).unwrap();
            assert_eq!(items.row_data(index).unwrap().status, from);
            set_status(&app, index, to);
        };
        if command == "stop" {
            servers.on_stop(record);
        } else {
            servers.on_start(record);
        }
    }
    let calls = log.clone();
    servers.on_open_server(move |id| calls.borrow_mut().push(format!("open:{id}")));
    servers.on_open_server_settings(|id| panic!("unexpected settings: {id}"));
    servers.on_rename(|id| panic!("unexpected rename: {id}"));
    log
}

fn check_action(card: &Card, label: &str, enabled: bool) {
    assert_eq!(card.action.accessible_label().as_deref(), Some(label));
    assert_eq!(card.action.accessible_enabled(), Some(enabled));
}

fn check_focus(card: &Card, focused: bool) {
    assert_eq!(
        child(&card.action, "IconButton::probe-focus")
            .accessible_label()
            .as_deref(),
        Some(if focused { "focused" } else { "unfocused" })
    );
}

fn press_alpha(app: &AppWindow, action: &ElementHandle) -> slint::LogicalPosition {
    let p = action.absolute_position();
    let position = slint::LogicalPosition::new(p.x + 10., p.y + 10.);
    move_to(app, position.x, position.y);
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    position
}

fn release_over(app: &AppWindow, action: &ElementHandle, position: slint::LogicalPosition) {
    let p = action.absolute_position();
    assert_eq!(position, slint::LogicalPosition::new(p.x + 10., p.y + 10.));
    assert!(action.size().width > 10. && action.size().height > 10.);
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

fn interrupted_actions(app: &AppWindow, log: &RefCell<Vec<String>>) {
    let [a, _] = live_pair(app);
    check_action(&a, "Stop", true);
    let position = press_alpha(app, &a.action);
    app.window().set_size(slint::LogicalSize::new(1280., 820.));
    let [fresh, _] = live_pair(app);
    check_action(&fresh, "Stop", true);
    eprintln!(
        "940→1280: old Stop valid={}, new Stop at {:?}",
        a.action.is_valid(),
        fresh.action.absolute_position()
    );
    release_over(app, &fresh.action, position);
    assert!(
        log.borrow().is_empty(),
        "release must not arm a remounted delegate"
    );

    // Same label, same geometry, same command, different server ID.
    let items = app.global::<ServersModel>().get_items();
    let original = items.row_data(0).unwrap();
    let mut replacement = original.clone();
    replacement.id = "replacement".into();
    let position = press_alpha(app, &fresh.action);
    items.set_row_data(0, replacement);
    check_action(&fresh, "Stop", true);
    release_over(app, &fresh.action, position);
    assert!(
        log.borrow().is_empty(),
        "held Stop targeted a different server"
    );
    items.set_row_data(0, original);

    // Unlike a reflow, a spontaneous Exit patches the same model row. The
    // old Stop press must not become an enabled Start at the same location.
    let position = press_alpha(app, &fresh.action);
    set_status(app, 0, "stopped");
    let [stopped, _] = live_pair(app);
    check_action(&stopped, "Start", true);
    release_over(app, &stopped.action, position);
    assert!(log.borrow().is_empty(), "held Stop turned into Start");
    // Positive control at the very same point, not a different hit box.
    assert_eq!(press_alpha(app, &stopped.action), position);
    release_over(app, &stopped.action, position);
    assert_eq!(*log.borrow(), ["start:polish-a"]);
    log.borrow_mut().clear();

    // Real Tab focus, then the command changes without pointer input.
    set_status(app, 0, "running");
    let [a, _] = live_pair(app);
    child(&a.root, "ServerCard::body").mock_single_click(PointerEventButton::Left);
    key(app, Key::Tab);
    check_focus(&a, true);
    set_status(app, 0, "stopped");
    check_action(&a, "Start", true);
    check_focus(&a, false);
    key(app, Key::Return);
    key(app, " ");
    assert_eq!(*log.borrow(), ["open:polish-a"]);
    key(app, Key::Backtab);
    key(app, Key::Tab);
    check_focus(&a, true);
    key(app, " ");
    assert_eq!(*log.borrow(), ["open:polish-a", "start:polish-a"]);
    check_action(&a, "Starting…", false);
    check_focus(&a, false);
    log.borrow_mut().clear();
}

async fn transition(app: &AppWindow, log: &RefCell<Vec<String>>, lang: &str, stopping: bool) {
    let (start, stop, starting, stopping_label) = if lang == "ru" {
        ("Запустить", "Остановить", "Запуск…", "Остановка…")
    } else {
        ("Start", "Stop", "Starting…", "Stopping…")
    };
    let (from, command, label, expected) = if stopping {
        ("running", stop, stopping_label, "stop:polish-a")
    } else {
        ("stopped", start, starting, "start:polish-a")
    };
    set_status(app, 0, from);
    set_status(app, 1, "stopped");
    let [a, b] = live_pair(app);
    check_action(&a, command, true);
    check_action(&b, start, true);
    check_focus(&a, false); // The following hint must be hover, not focus.
    let p = a.action.absolute_position();
    move_to(app, p.x + 10., p.y + 10.);
    wait(850).await;
    let tip = format!("{command} · Polish Alpha");
    assert!(
        ElementHandle::find_by_element_type_name(app, "IconHint")
            .any(|e| e.accessible_label().as_deref() == Some(tip.as_str())),
        "missing open {tip}"
    );
    a.action.mock_single_click(PointerEventButton::Left);
    assert_eq!(*log.borrow(), [expected]);
    let [a, b] = live_pair(app);
    check_action(&a, label, false);
    check_focus(&a, false);
    check_action(&b, start, true);
    let items = app.global::<ServersModel>().get_items();
    let state = if stopping { "stopping" } else { "starting" };
    assert_eq!(items.row_data(0).unwrap().status, state);
    assert_eq!(items.row_data(1).unwrap().status, "stopped");
    move_to(app, 5., 5.);
    key(app, Key::Return);
    key(app, " ");
    a.action.invoke_accessible_default_action();
    wait(1000).await;
    assert!(
        !ElementHandle::find_by_element_type_name(app, "IconHint").any(|e| e
            .accessible_label()
            .is_some_and(|t| t.contains("Polish Alpha"))),
        "stale hover or keyboard hint during {label}"
    );
    let [a, b] = live_pair(app);
    check_action(&a, label, false);
    check_action(&b, start, true);
    a.action.mock_single_click(PointerEventButton::Left);
    assert_eq!(*log.borrow(), [expected]);
    b.action.mock_single_click(PointerEventButton::Left);
    assert_eq!(*log.borrow(), [expected, "start:polish-b"]);
    let [a, b] = live_pair(app);
    check_action(&a, label, false);
    check_action(&b, starting, false);
    assert_eq!(items.row_data(0).unwrap().status, state);
    assert_eq!(items.row_data(1).unwrap().status, "starting");
    log.borrow_mut().clear();
}

#[test]
fn stopping_button_never_becomes_start_or_retains_hint_and_other_card_stays_independent() {
    i_slint_backend_testing::init_integration_test_with_mock_time();
    slint::spawn_local(async {
        let app = AppWindow::new().unwrap();
        gallery::wire_view_only(&app);
        app.show().unwrap();
        themes_and_hover(&app).await;
        gallery::show(&app, "servers-reference", "en", false).unwrap();
        app.window().set_size(slint::LogicalSize::new(940., 620.));
        let log = wire_pair(&app);
        interrupted_actions(&app, &log);
        for lang in ["en", "ru"] {
            slint::select_bundled_translation(lang).unwrap();
            for theme in ["dark", "light", "kanagawa"] {
                gallery::palette_named(&app, theme);
                for (w, h) in [(940., 620.), (1280., 820.), (1536., 820.)] {
                    app.window().set_size(slint::LogicalSize::new(w, h));
                    eprintln!("server transitions: {lang} {theme} {w}×{h}");
                    transition(&app, &log, lang, true).await;
                    transition(&app, &log, lang, false).await;
                }
            }
        }
        // Explicitly opt-in gallery transition demonstration: no real process
        // callbacks, and other presets never install these synthetic handlers.
        gallery::show(&app, "servers-stopping", "en", false).unwrap();
        gallery::wire_stopping_demo(&app);
        let items = app.global::<ServersModel>().get_items();
        app.global::<ServersModel>()
            .invoke_stop(items.row_data(0).unwrap().id.clone());
        app.global::<ServersModel>()
            .invoke_start(items.row_data(1).unwrap().id.clone());
        assert_eq!(items.row_data(0).unwrap().status, "stopping");
        assert_eq!(items.row_data(1).unwrap().status, "starting");
        app.hide().unwrap();
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop().unwrap();
}

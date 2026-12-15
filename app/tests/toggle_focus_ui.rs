//! Deterministic memory-only receipt/focus tests. NOT RUN locally (OOM).
#[path = "../examples/support/gallery.rs"]
mod gallery;
use i_slint_backend_testing::{mock_elapsed_time, ElementHandle};
use mc_server_manager_lib::*;
use slint::{
    platform::{Key, PointerEventButton, WindowEvent},
    ComponentHandle, Model, ModelRc, VecModel,
};
use std::{cell::RefCell, rc::Rc, time::Duration};

fn e(app: &AppWindow, id: &str) -> ElementHandle {
    ElementHandle::find_by_element_id(app, id)
        .next()
        .unwrap_or_else(|| panic!("missing {id}"))
}
fn child(row: &ElementHandle, id: &str) -> ElementHandle {
    row.query_descendants().match_id(id).find_first().unwrap()
}
fn row(app: &AppWindow, name: &str) -> ElementHandle {
    ElementHandle::find_by_element_id(app, "ModsTab::installed-row")
        .find(|r| r.accessible_label().as_deref() == Some(name))
        .unwrap()
}
fn tick(app: &AppWindow) {
    mock_elapsed_time(Duration::ZERO);
    let _ = ElementHandle::find_by_element_id(app, "InstalledModRow::toggle").count();
    mock_elapsed_time(Duration::ZERO);
}
fn key(app: &AppWindow, k: impl Into<slint::SharedString>) {
    let text = k.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    tick(app);
}
fn focus_switch(app: &AppWindow, name: &str) {
    // Update opens a real confirmation in this fixture; do not click it merely
    // to acquire focus. Traverse from the real non-mutating filter input.
    let index = app
        .global::<ModsModel>()
        .get_installed_rows()
        .iter()
        .position(|r| r.name == name)
        .unwrap();
    e(app, "ModsTab::installed-query").mock_single_click(PointerEventButton::Left);
    key(app, Key::Tab); // Clear filter.
    key(app, Key::Tab); // First row's switch.
    for _ in 0..index {
        for _ in 0..3 {
            key(app, Key::Tab);
        }
    }
    assert_eq!(app.global::<ModsModel>().get_focused_toggle_name(), name);
}
fn model(app: &AppWindow, collision: bool) -> ModelRc<InstalledMod> {
    // All257 entries remain present; collision variants are distinct rows.
    let mut rows = (0..257)
        .map(|i| InstalledMod {
            name: if i == 0 {
                "foo.jar".into()
            } else {
                format!("other-{i:03}.jar").into()
            },
            enabled: true,
            ..Default::default()
        })
        .collect::<Vec<_>>();
    if collision {
        rows[1].name = "foo.jar.disabled".into();
        rows[1].enabled = false;
    }
    let source = ModelRc::new(VecModel::from(rows));
    let m = app.global::<ModsModel>();
    m.set_installed(source.clone());
    m.set_installed_rows(mods_presentation::visible_installed(source.clone()));
    m.set_installed_scroll_y(0.);
    tick(app);
    source
}
fn mods(app: &AppWindow, lang: &str) {
    gallery::show(app, "plugins-reference-long", lang, false).unwrap();
    let _fixture = gallery::wire_plugins_demo(app);
    let source = model(app, false);
    let calls = Rc::new(RefCell::new(Vec::<(String, bool)>::new()));
    let captured = calls.clone();
    let weak = app.as_weak();
    app.global::<ModsModel>().on_toggle(move |name, enabled| {
        captured.borrow_mut().push((name.to_string(), enabled));
        gallery::acknowledge_fixture_toggle(&weak.upgrade().unwrap(), &name, enabled).unwrap();
    });
    focus_switch(app, "foo.jar");
    key(app, " ");
    assert_eq!(&*calls.borrow(), &[("foo.jar".to_owned(), false)]);
    assert_eq!(source.row_data(0).unwrap().name, "foo.jar.disabled");
    assert_eq!(
        app.global::<ModsModel>().get_focused_toggle_name(),
        "foo.jar.disabled"
    );
    // Native traversal continues from the acknowledged logical item.
    key(app, Key::Tab);
    assert_eq!(
        child(
            &child(&row(app, "foo.jar.disabled"), "InstalledModRow::update"),
            "FileAction::probe-focus"
        )
        .accessible_label()
        .as_deref(),
        Some("focused")
    );
    key(app, Key::Backtab);
    key(app, " ");
    assert_eq!(
        calls.borrow().last(),
        Some(&("foo.jar.disabled".to_owned(), true))
    );
    assert_eq!(
        app.global::<ModsModel>().get_focused_toggle_name(),
        "foo.jar"
    );
    key(app, " ");
    assert_eq!(calls.borrow().last(), Some(&("foo.jar".to_owned(), false)));
    // Successful delayed acknowledgement must not steal focus from another row.
    app.global::<ModsModel>().on_toggle(|_, _| {});
    let pending = gallery::fixture_toggle_request(app, "foo.jar.disabled", true).unwrap();
    key(app, Key::DownArrow);
    let other = app.global::<ModsModel>().get_focused_toggle_name();
    assert_ne!(other, "foo.jar.disabled");
    pending.acknowledge(app).unwrap();
    tick(app);
    assert_eq!(app.global::<ModsModel>().get_focused_toggle_name(), other);

    let source = model(app, true);
    focus_switch(app, "foo.jar");
    let before = source
        .iter()
        .map(|r| (r.name, r.enabled))
        .collect::<Vec<_>>();
    assert!(gallery::fixture_toggle_request(app, "foo.jar", false).is_err());
    assert!(gallery::fixture_toggle_request(app, "foo.jar.disabled", true).is_err());
    assert_eq!(
        source
            .iter()
            .map(|r| (r.name, r.enabled))
            .collect::<Vec<_>>(),
        before
    );
    assert_eq!(
        app.global::<ModsModel>().get_focused_toggle_name(),
        "foo.jar"
    );
    // Destination appears AFTER admission: the fake, like real hard_link,
    // must reject it without renaming the source or either destination row.
    let source = model(app, false);
    focus_switch(app, "foo.jar");
    let pending = gallery::fixture_toggle_request(app, "foo.jar", false).unwrap();
    let mut sibling = source.row_data(1).unwrap();
    sibling.name = "foo.jar.disabled".into();
    sibling.enabled = false;
    source.set_row_data(1, sibling);
    let before = source
        .iter()
        .map(|r| (r.name, r.enabled))
        .collect::<Vec<_>>();
    assert!(pending.acknowledge(app).is_err());
    tick(app);
    assert_eq!(
        source
            .iter()
            .map(|r| (r.name, r.enabled))
            .collect::<Vec<_>>(),
        before
    );
    assert_eq!(
        app.global::<ModsModel>().get_focused_toggle_name(),
        "foo.jar"
    );

    // A pending request cannot become valid again merely because two newer
    // successful renames returned to the original spelling/status (ABA).
    let source = model(app, false);
    focus_switch(app, "foo.jar");
    let pending = gallery::fixture_toggle_request(app, "foo.jar", false).unwrap();
    gallery::acknowledge_fixture_toggle(app, "foo.jar", false).unwrap();
    gallery::acknowledge_fixture_toggle(app, "foo.jar.disabled", true).unwrap();
    assert!(pending.acknowledge(app).is_err());
    tick(app);
    assert_eq!(source.row_data(0).unwrap().name, "foo.jar");
    assert!(source.row_data(0).unwrap().enabled);

    // Every retired context, including ABA, rejects the delayed fake receipt.
    for retirement in [
        "workspace",
        "server",
        "generation",
        "snapshot",
        "recycle",
        "metadata",
    ] {
        model(app, false);
        focus_switch(app, "foo.jar");
        let pending = gallery::fixture_toggle_request(app, "foo.jar", false).unwrap();
        let m = app.global::<ModsModel>();
        match retirement {
            "workspace" => {
                m.invoke_select_page("search".into());
                m.invoke_select_page("installed".into());
            }
            "server" => {
                let id = app.global::<ServerView>().get_server_id();
                app.global::<ServerView>()
                    .invoke_select_identity("other-server".into());
                app.global::<ServerView>().invoke_select_identity(id);
            }
            "generation" => m.set_focus_scope("different-generation".into()),
            "snapshot" => {
                model(app, false);
            }
            "metadata" => {
                let source = m.get_installed();
                let mut entry = source.row_data(0).unwrap();
                entry.modified = "replacement-object-stamp".into();
                source.set_row_data(0, entry);
                key(app, " ");
                assert!(m.get_focused_toggle_name().is_empty());
            }
            _ => {
                let source = m.get_installed();
                let mut entry = source.row_data(0).unwrap();
                entry.name = "replacement.jar".into();
                source.set_row_data(0, entry);
                key(app, " ");
                assert!(m.get_focused_toggle_name().is_empty());
            }
        }
        assert!(pending.acknowledge(app).is_err(), "{retirement}");
        tick(app);
        assert!(
            m.get_installed()
                .iter()
                .all(|r| r.name != "foo.jar.disabled"),
            "{retirement}"
        );
    }
    mods_focus_lease_and_tuple_regressions(app);
}
fn press(app: &AppWindow, target: &ElementHandle, down: bool) {
    let p = target.absolute_position();
    let size = target.size();
    let position = slint::LogicalPosition::new(p.x + size.width / 2., p.y + size.height / 2.);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    app.window().dispatch_event(if down {
        WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        }
    } else {
        WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        }
    });
}
fn mods_focus_lease_and_tuple_regressions(app: &AppWindow) {
    let m = app.global::<ModsModel>();
    // File acknowledgement is still allowed when ownership changes; restoration
    // is not, even if the user returns to the very same exact filename.
    for retire in [
        "focus-aba",
        "window-deactivation",
        "queued-restore",
        "queued-restore-toolbar",
    ] {
        model(app, false);
        focus_switch(app, "foo.jar");
        let pending = gallery::fixture_toggle_request(app, "foo.jar", false).unwrap();
        let ticket = m.get_toggle_focus_ticket();
        match retire {
            "focus-aba" => {
                key(app, Key::Tab);
                key(app, Key::Backtab);
                assert_eq!(m.get_focused_toggle_name(), "foo.jar");
            }
            "window-deactivation" => {
                app.window()
                    .dispatch_event(WindowEvent::WindowActiveChanged(false));
                app.window()
                    .dispatch_event(WindowEvent::WindowActiveChanged(true));
            }
            _ => {}
        }
        pending.acknowledge(app).unwrap();
        if retire.starts_with("queued-restore") {
            // Synchronous pointer focus transfer before processing the deferred
            // restore ticket, not mock_single_click's intervening clock turn.
            let query = e(app, "ModsTab::installed-query");
            press(app, &query, true);
            press(app, &query, false);
            if retire == "queued-restore-toolbar" {
                let pointer = m.get_focus_pointer_serial();
                let observer = m.get_focus_observer_serial();
                app.window().dispatch_event(WindowEvent::KeyPressed {
                    text: Key::Backtab.into(),
                });
                app.window().dispatch_event(WindowEvent::KeyReleased {
                    text: Key::Backtab.into(),
                });
                assert_eq!(m.get_focus_pointer_serial(), pointer);
                assert_ne!(
                    m.get_focus_observer_serial(),
                    observer,
                    "keyboard toolbar focus is observed without a live old delegate"
                );
            }
        } else {
            assert_eq!(m.get_toggle_focus_ticket(), ticket, "{retire}");
        }
        tick(app);
        assert_ne!(m.get_focused_toggle_name(), "foo.jar.disabled", "{retire}");
        if retire == "queued-restore" {
            key(app, "query keeps focus");
            assert_eq!(m.get_installed_query(), "query keeps focus");
            m.invoke_installed_query_edited("".into());
        }
    }
    let source = model(app, false);
    let mut entry = source.row_data(0).unwrap();
    entry.size_bytes = "1:2".into();
    entry.modified = "3:мир".into();
    source.set_row_data(0, entry);
    tick(app);
    focus_switch(app, "foo.jar");
    let calls = Rc::new(RefCell::new(Vec::new()));
    let captured = calls.clone();
    m.on_toggle(move |name, on| captured.borrow_mut().push((name, on)));
    let toggle = child(&row(app, "foo.jar"), "InstalledModRow::toggle");
    press(app, &toggle, true);
    // OLD colon-concatenation is identical, but the tuples are different.
    let mut entry = source.row_data(0).unwrap();
    entry.size_bytes = "1".into();
    entry.modified = "2:3:мир".into();
    source.set_row_data(0, entry);
    press(app, &toggle, false);
    // No tick before key delivery: admission compares the live tuple itself.
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: " ".into() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: " ".into() });
    tick(app);
    assert!(
        calls.borrow().is_empty(),
        "delimiter-colliding metadata is a different context"
    );
    focus_switch(app, "foo.jar");
    gallery::acknowledge_fixture_toggle(app, "foo.jar", false).unwrap();
    tick(app);
    assert_eq!(
        m.get_focused_toggle_name(),
        "foo.jar.disabled",
        "arbitrary colon/Unicode fields round-trip structurally"
    );
}
fn worlds(app: &AppWindow, lang: &str) {
    gallery::show(app, "worlds-reference-manage", lang, false).unwrap();
    let m = app.global::<WorldsModel>();
    m.set_worlds(ModelRc::default()); // Keep the synthetic pack row in the viewport.
    let source = ModelRc::new(VecModel::from(vec![DatapackItem {
        name: "pack.zip".into(),
        kind: "zip".into(),
        enabled: true,
    }]));
    m.set_datapacks(source.clone());
    let calls = Rc::new(RefCell::new(Vec::<(String, bool)>::new()));
    let captured = calls.clone();
    let model = source.clone();
    m.on_toggle_pack(move |name, on| {
        captured.borrow_mut().push((name.to_string(), on));
        let mut entry = model.row_data(0).unwrap();
        assert_eq!(entry.name, name);
        entry.enabled = on; // Exact basename is unchanged by .disabled/ relocation.
        model.set_row_data(0, entry);
    });
    // No settings form is needed. Last preceding real pack-row action is URL's
    // Download, disabled for an empty URL; Tab from URL reaches the switch.
    m.set_download_url("".into());
    e(app, "WorldsTab::download-url").mock_single_click(PointerEventButton::Left);
    key(app, Key::Tab);
    key(app, " ");
    assert_eq!(&*calls.borrow(), &[("pack.zip".to_owned(), false)]);
    key(app, " ");
    assert_eq!(calls.borrow().last(), Some(&("pack.zip".to_owned(), true)));
    let toggle = e(app, "WorldsTab::toggle-pack");
    let p = toggle.absolute_position();
    let s = toggle.size();
    let position = slint::LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    let mut entry = source.row_data(0).unwrap();
    entry.name = "replacement.zip".into();
    source.set_row_data(0, entry);
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    key(app, " ");
    assert_eq!(
        calls.borrow().len(),
        2,
        "replacement cannot inherit pressed or keyboard intent"
    );
    // A context change with the same basename must also retire old keyboard focus.
    e(app, "WorldsTab::download-url").mock_single_click(PointerEventButton::Left);
    key(app, Key::Tab);
    m.set_focus_scope("new-world-generation".into());
    key(app, " ");
    assert_eq!(calls.borrow().len(), 2);
    // kind/name were previously joined by ':'. Distinct tuples must not reuse
    // either a held gesture or keyboard focus, including without an event turn.
    let mut entry = source.row_data(0).unwrap();
    entry.kind = "zip:a".into();
    entry.name = "b:мир".into();
    source.set_row_data(0, entry);
    tick(app);
    e(app, "WorldsTab::download-url").mock_single_click(PointerEventButton::Left);
    key(app, Key::Tab);
    let toggle = e(app, "WorldsTab::toggle-pack");
    press(app, &toggle, true);
    let mut entry = source.row_data(0).unwrap();
    entry.kind = "zip".into();
    entry.name = "a:b:мир".into();
    source.set_row_data(0, entry);
    press(app, &toggle, false);
    key(app, " ");
    assert_eq!(calls.borrow().len(), 2, "kind/name tuple cannot alias");
    gallery::wire_worlds_demo(app);
    let variants = ModelRc::new(VecModel::from(vec![
        DatapackItem {
            name: "pack.zip".into(),
            enabled: true,
            kind: "zip".into(),
        },
        DatapackItem {
            name: "pack.zip".into(),
            enabled: false,
            kind: "zip".into(),
        },
    ]));
    m.set_datapacks(variants.clone());
    e(app, "WorldsTab::download-url").mock_single_click(PointerEventButton::Left);
    key(app, Key::Tab);
    key(app, " ");
    mock_elapsed_time(Duration::from_millis(6100));
    tick(app);
    assert_eq!(
        variants.iter().map(|r| r.enabled).collect::<Vec<_>>(),
        [true, false],
        "enabled and disabled datapack variants are distinct; collision is not acknowledgement"
    );
    let single = ModelRc::new(VecModel::from(vec![DatapackItem {
        name: "pack.zip".into(),
        enabled: true,
        kind: "zip".into(),
    }]));
    m.set_datapacks(single.clone());
    m.invoke_toggle_pack("pack.zip".into(), false);
    let world = m.get_selected_world();
    m.invoke_select_world("other-world".into());
    m.invoke_select_world(world);
    mock_elapsed_time(Duration::from_millis(6100));
    tick(app);
    assert!(
        single.row_data(0).unwrap().enabled,
        "late completion from an ABA world context is rejected"
    );
    m.set_busy(false);
    m.set_pack_toggle_name("".into());
}
#[test]
fn verified_toggle_continuation_and_scoped_recycle_are_distinct() {
    i_slint_backend_testing::init_integration_test_with_mock_time();
    let app = AppWindow::new().unwrap();
    mods_presentation::bind_installed_viewport(&app);
    gallery::wire_view_only(&app);
    app.show().unwrap();
    for lang in ["en", "ru"] {
        for (w, h) in [(940., 620.), (1280., 820.)] {
            app.window().set_size(slint::LogicalSize::new(w, h));
            mods(&app, lang);
            worlds(&app, lang);
        }
    }
    app.hide().unwrap();
}

//! Testing-backend geometry and controlled input. Native rendering is a separate checkpoint.
#[path = "../examples/support/gallery.rs"]
mod gallery;
use i_slint_backend_testing::ElementHandle;
use mc_server_manager_lib::{AppWindow, ModsModel, SettingsModel, ToastItem, ToastsModel};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, VecModel};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

fn get(app: &AppWindow, id: &str) -> ElementHandle {
    ElementHandle::find_by_element_id(app, id)
        .next()
        .unwrap_or_else(|| panic!("missing {id}"))
}
fn absent(app: &AppWindow, id: &str) -> bool {
    ElementHandle::find_by_element_id(app, id).next().is_none()
}
fn key(app: &AppWindow, k: impl Into<slint::SharedString>) {
    let text = k.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}
fn scroll(app: &AppWindow, x: f32, y: f32, delta_x: f32, delta_y: f32) {
    app.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(x, y),
        delta_x,
        delta_y,
    });
}
async fn turn() {
    let (tx, rx) = tokio::sync::oneshot::channel();
    slint::invoke_from_event_loop(move || {
        let _ = tx.send(());
    })
    .unwrap();
    rx.await.unwrap();
}

fn installed_state(app: &AppWindow) -> Vec<(String, bool, bool)> {
    app.global::<ModsModel>()
        .get_installed()
        .iter()
        .map(|r| (r.name.to_string(), r.enabled, r.selected))
        .collect()
}

// A 48px child alone proves nothing about the pitch ListView actually uses.
// Check both rows and their physical hitboxes before choosing either switch.
fn visible_switches(app: &AppWindow, lang: &str, w: f32, h: f32) -> Vec<ElementHandle> {
    let m = app.global::<ModsModel>();
    let list = get(app, "ModsTab::installed-list");
    let origin = list.absolute_position();
    let rows = ElementHandle::find_by_element_id(app, "ModsTab::installed-row").collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert_eq!(m.get_installed().row_count(), 2);
    assert_eq!(m.get_installed_rows().row_count(), 2);
    assert_eq!(m.get_installed_scroll_y(), 0.);
    let top = rows[0].absolute_position().y;
    let mut switches = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let source = m.get_installed().row_data(index).unwrap();
        let entry = m.get_installed_rows().row_data(index).unwrap();
        assert!(!entry.hidden && !source.hidden);
        assert_eq!(entry.name, source.name);
        assert_eq!(entry.enabled, source.enabled);
        assert_eq!(row.accessible_item_index(), Some(index));
        assert_eq!(row.accessible_label().unwrap(), entry.name);
        let p = row.absolute_position();
        let size = row.size();
        assert_eq!(size.height, 48.);
        assert_eq!(
            p.y,
            top + index as f32 * 48.,
            "overlapping or misplaced {}: first y={top}, row={p:?}",
            entry.name
        );
        assert!(p.x >= origin.x.max(0.) && p.y >= origin.y.max(0.));
        assert!(p.x + size.width <= (origin.x + list.size().width).min(w));
        assert!(p.y + size.height <= (origin.y + list.size().height).min(h));
        let child = |id: &str| row.query_descendants().match_id(id).find_first().unwrap();
        let toggle = child("InstalledModRow::toggle");
        let name = child("InstalledModRow::name");
        let update = child("InstalledModRow::update");
        let delete = child("InstalledModRow::delete");
        assert_eq!(name.accessible_label().unwrap(), entry.name);
        assert!(
            name.absolute_position().y >= p.y
                && name.absolute_position().y + name.size().height <= p.y + size.height
        );
        let verb = match (lang, entry.enabled) {
            ("ru", true) => "Отключить",
            ("ru", false) => "Включить",
            (_, true) => "Disable",
            (_, false) => "Enable",
        };
        assert_eq!(
            toggle.accessible_label().unwrap(),
            format!("{verb} {}", entry.name)
        );
        assert_eq!(toggle.accessible_enabled(), Some(true));
        assert_eq!(toggle.accessible_checked(), Some(entry.enabled));
        assert_eq!(toggle.size(), LogicalSize::new(44., 34.));
        let t = toggle.absolute_position();
        assert_eq!(t.y + 17., p.y + 24., "click center for {}", entry.name);
        assert!(t.x >= p.x && t.x + toggle.size().width <= p.x + size.width);
        assert!(t.x + toggle.size().width + 32. <= name.absolute_position().x);
        assert!(name.absolute_position().x + name.size().width <= update.absolute_position().x);
        assert!(update.absolute_position().x + update.size().width <= delete.absolute_position().x);
        switches.push(toggle);
    }
    switches
}

async fn click_installed_pair(app: &AppWindow, lang: &str, w: f32, h: f32) {
    let source = app.global::<ModsModel>().get_installed();
    for (index, target, old, acknowledged) in [
        (
            0usize,
            "community-exploration-1.21.1.jar",
            true,
            "community-exploration-1.21.1.jar.disabled",
        ),
        (
            1,
            "optional-community-tools.jar.disabled",
            false,
            "optional-community-tools.jar",
        ),
    ] {
        let mut expected = installed_state(app);
        assert_eq!(expected[index].0, target);
        assert_eq!(expected[index].1, old);
        let switches = visible_switches(app, lang, w, h);
        let toggle = &switches[index];
        let position = toggle.absolute_position();
        let intents = Rc::new(RefCell::new(Vec::new()));
        let recorded = intents.clone();
        let pressed = toggle.clone();
        let weak = app.as_weak();
        app.global::<ModsModel>().on_toggle(move |name, enabled| {
            let mut calls = recorded.borrow_mut();
            calls.push((name.to_string(), enabled));
            assert_eq!(
                calls.len(),
                1,
                "duplicate toggle callback for {name} -> {enabled}"
            );
            drop(calls);
            assert_eq!(
                (name.as_str(), enabled),
                (target, !old),
                "wrong physical target at {position:?}, row {index}"
            );
            let app = weak.upgrade().unwrap();
            assert_eq!(installed_state(&app)[index].1, old, "controlled until ack");
            assert_eq!(
                pressed.accessible_checked(),
                Some(old),
                "no optimistic switch flip"
            );
            gallery::acknowledge_fixture_toggle(&app, &name, enabled)
                .unwrap_or_else(|error| panic!("fixture toggle {name} -> {enabled}: {error}"));
        });
        toggle
            .single_click(slint::platform::PointerEventButton::Left)
            .await;
        assert_eq!(
            *intents.borrow(),
            vec![(target.to_string(), !old)],
            "one physical click must reach the exact displayed JAR once"
        );
        expected[index].0 = acknowledged.to_owned();
        expected[index].1 = !old;
        assert_eq!(app.global::<ModsModel>().get_installed(), source);
        assert_eq!(
            installed_state(app),
            expected,
            "ack must preserve every other JAR/status/selection"
        );
        let after = visible_switches(app, lang, w, h);
        assert_eq!(after[index].absolute_position(), position);
        assert_eq!(after[index].accessible_checked(), Some(!old));
        key(app, " ");
        assert_eq!(
            intents.borrow().len(),
            1,
            "pointer activation must not leave Space armed"
        );
        assert_eq!(
            visible_switches(app, lang, w, h)[index].accessible_checked(),
            Some(!old)
        );
    }
}

fn check_close_bounds(
    app: &AppWindow,
    w: f32,
    h: f32,
    content: &ElementHandle,
    lang: &str,
) -> ElementHandle {
    let close = get(app, "ModGallery::close-preview");
    let tray = get(app, "ModsTab::inline-preview");
    let header = get(app, "ModGallery::preview-status");
    let images = get(app, "ModGallery::gallery");
    let first_image = get(app, "ModGallery::preview-image");
    assert_eq!(close.size(), LogicalSize::new(28., 28.));
    assert_eq!(
        close.accessible_label().unwrap(),
        if lang == "ru" {
            "Закрыть предпросмотр"
        } else {
            "Close preview"
        }
    );
    let p = close.absolute_position();
    let t = tray.absolute_position();
    let c = content.absolute_position();
    assert!((p.x + 28. + 8. - t.x - tray.size().width).abs() < 0.1);
    assert!((p.y - t.y - 5.).abs() < 0.1);
    assert!(p.x >= c.x && p.y >= c.y && p.x + 28. <= w && p.y + 28. <= h);
    assert!(p.x + 28. <= c.x + content.size().width && p.y + 28. <= c.y + content.size().height);
    assert!(header.absolute_position().x + header.size().width + 7. <= p.x);
    assert!(p.y + 28. < images.absolute_position().y);
    assert!(p.y + 28. < first_image.absolute_position().y);
    assert!(first_image.absolute_position().y < c.y + content.size().height);
    close
}

#[test]
fn mods_centered_workspaces_inline_scroll_and_controlled_switches() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let done = Rc::new(Cell::new(false));
    let completed = done.clone();
    slint::spawn_local(async move {
        let app = AppWindow::new().unwrap();
        gallery::wire_view_only(&app);
        app.show().unwrap();
        for lang in ["en", "ru"] {
            for light in [false, true] {
                for (w, h) in [(1280., 820.), (940., 620.)] {
                    app.window().set_size(LogicalSize::new(w, h));
                    gallery::show(&app, "plugins-reference-long", lang, light).unwrap();
                    let _fixture = gallery::wire_plugins_demo(&app);
                    turn().await;
                    let navigation = get(&app, "ModsTab::navigation");
                    assert!(
                        (navigation.absolute_position().x + navigation.size().width / 2. - w / 2.)
                            .abs()
                            < 1.
                    );
                    assert_eq!(navigation.size().height, 42.);
                    let title = get(&app, "ModsTab::installed-title");
                    let installed_title_x = title.absolute_position().x;
                    let count = get(&app, "ModsTab::installed-count");
                    let position =
                        |e: &ElementHandle| e.absolute_position().y + e.size().height / 2.;
                    assert!((position(&title) - position(&count)).abs() < 1.);
                    assert!(
                        (count.absolute_position().x
                            - title.absolute_position().x
                            - title.size().width
                            - 8.)
                            .abs()
                            < 1.
                    );
                    assert_eq!(
                        count.accessible_label().unwrap(),
                        if lang == "ru" {
                            "Установлено файлов: 2"
                        } else {
                            "2 installed"
                        }
                    );
                    assert!(
                        absent(&app, "ModsTab::query") && absent(&app, "ModsTab::restart-note")
                    );
                    click_installed_pair(&app, lang, w, h).await;
                    get(&app, "ModsTab::search-tab").invoke_accessible_default_action();
                    turn().await;
                    assert!(absent(&app, "ModsTab::installed-panel"));
                    let content = get(&app, "ModsTab::content");
                    assert_eq!(
                        installed_title_x,
                        content.absolute_position().x,
                        "no inset around Installed"
                    );
                    let cards = ElementHandle::find_by_element_id(&app, "ModsTab::project-row")
                        .collect::<Vec<_>>();
                    assert!(cards.len() >= 2, "present cards {lang} {light} {w}×{h}");
                    let selected = &cards[0];
                    let below = if w > 1000. { &cards[2] } else { &cards[1] };
                    let rel_before = below.absolute_position().y - selected.absolute_position().y;
                    assert_eq!(rel_before, 144.);
                    get(&app, "ModProjectRow::expand").invoke_accessible_default_action();
                    turn().await;
                    let panel = get(&app, "ModsTab::inline-preview");
                    let grid = get(&app, "ModsTab::results-grid");
                    assert_eq!(panel.size().width, grid.size().width);
                    assert_eq!(panel.absolute_position().x, selected.absolute_position().x);
                    assert_eq!(
                        panel.absolute_position().y,
                        selected.absolute_position().y + selected.size().height + 8.
                    );
                    assert!(
                        (below.absolute_position().y
                            - selected.absolute_position().y
                            - rel_before
                            - 196.)
                            .abs()
                            < 0.1
                    );
                    if w > 1000. {
                        assert_eq!(
                            cards[1].absolute_position().y,
                            selected.absolute_position().y
                        );
                    }
                    let p = content.absolute_position();
                    scroll(
                        &app,
                        p.x + content.size().width - 17.,
                        p.y + content.size().height / 2.,
                        0.,
                        -130.,
                    );
                    let preview = get(&app, "ModGallery::gallery");
                    let image = get(&app, "ModGallery::preview-image");
                    assert_eq!(image.size(), LogicalSize::new(224., 128.));
                    assert!(image.absolute_position().x >= preview.absolute_position().x);
                    let q = preview.absolute_position();
                    let before = image.absolute_position().x;
                    let mid = (q.y + 30.)
                        .max(p.y + 4.)
                        .min(p.y + content.size().height - 4.);
                    scroll(&app, q.x + 20., mid, -160., 0.);
                    if w > 1000. {
                        assert!(
                            image.absolute_position().x < before,
                            "bounded preview scroll"
                        );
                    }
                    scroll(
                        &app,
                        p.x + content.size().width - 17.,
                        p.y + content.size().height / 2.,
                        0.,
                        10000.,
                    );
                    check_close_bounds(&app, w, h, &content, lang)
                        .invoke_accessible_default_action();
                    turn().await;
                    assert!(absent(&app, "ModsTab::inline-preview"));
                    assert_eq!(
                        below.absolute_position().y - selected.absolute_position().y,
                        rel_before
                    );
                    ElementHandle::find_by_element_id(&app, "ModProjectRow::expand")
                        .nth(1)
                        .unwrap()
                        .invoke_accessible_default_action();
                    turn().await;
                    let second_panel = get(&app, "ModsTab::inline-preview");
                    assert_eq!(
                        second_panel.absolute_position().x,
                        grid.absolute_position().x
                    );
                    if w < 1000. {
                        scroll(
                            &app,
                            p.x + content.size().width - 17.,
                            p.y + content.size().height / 2.,
                            0.,
                            -190.,
                        );
                    }
                    check_close_bounds(&app, w, h, &content, lang)
                        .single_click(slint::platform::PointerEventButton::Left)
                        .await;
                    turn().await;
                    assert!(absent(&app, "ModsTab::inline-preview"));
                    let m = app.global::<ModsModel>();
                    assert!(m.get_progress().is_empty());
                }
            }
        }

        fixture_toggle_receipt_regressions(&app).await;
        gallery::show(&app, "settings-interface", "en", false).unwrap();
        let settings = app.global::<SettingsModel>();
        settings.set_autostart_known(true);
        settings.set_autostart(false);
        let edits = Rc::new(Cell::new(0));
        let calls = edits.clone();
        settings.on_set_autostart(move |desired| {
            assert!(desired);
            calls.set(calls.get() + 1);
        });
        turn().await;
        let switch = get(&app, "SettingsScreen::autostart");
        switch.invoke_accessible_default_action();
        assert_eq!(edits.get(), 1);
        assert_eq!(
            switch.accessible_checked(),
            Some(false),
            "failed request must not change local value"
        );
        settings.set_autostart(true);
        assert_eq!(
            switch.accessible_checked(),
            Some(true),
            "external refresh retains binding"
        );
        settings.set_autostart_known(false);
        switch.invoke_accessible_default_action();
        assert_eq!(edits.get(), 1, "disabled switch consumes no intent");
        let tray = get(&app, "SettingsScreen::tray-enabled");
        tray.single_click(slint::platform::PointerEventButton::Left)
            .await;
        let toggled = settings.get_tray_enabled();
        key(&app, Key::Return);
        assert_eq!(settings.get_tray_enabled(), toggled);
        toast_stack_sizes_to_single_wrapped_and_scrolling_content(&app).await;
        app.hide().unwrap();
        completed.set(true);
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop().unwrap();
    assert!(done.get());
}

async fn receipt_scene(app: &AppWindow) -> ModelRc<mc_server_manager_lib::InstalledMod> {
    gallery::show(app, "plugins-reference-long", "en", false).unwrap();
    let _fixture = gallery::wire_plugins_demo(app);
    turn().await; // Retire the previous source/scope before admitting a ticket.
    app.global::<ModsModel>().get_installed()
}

fn receipt_state(
    source: &ModelRc<mc_server_manager_lib::InstalledMod>,
) -> Vec<(String, bool, String, String)> {
    source
        .iter()
        .map(|row| {
            (
                row.name.to_string(),
                row.enabled,
                row.size_bytes.to_string(),
                row.modified.to_string(),
            )
        })
        .collect()
}

async fn fixture_toggle_receipt_regressions(app: &AppWindow) {
    let m = app.global::<ModsModel>();
    let source = receipt_scene(app).await;
    let name = source.row_data(0).unwrap().name;
    let target = format!("{name}.disabled");
    assert_eq!(
        source.row_data(0).unwrap().icon.size().width,
        0,
        "empty-image reproduction"
    );
    assert!(
        !source.iter().any(|row| row.name == target),
        "not a collision fixture"
    );
    let initial = receipt_state(&source);
    let scope = m.get_focus_scope();
    let workspace = m.get_focus_workspace_revision();
    let first = gallery::fixture_toggle_request(app, &name, false).unwrap();
    let duplicate = gallery::fixture_toggle_request(app, &name, false).unwrap();
    assert_eq!(
        receipt_state(&source),
        initial,
        "admission alone cannot commit checked state"
    );
    assert_eq!(
        get(app, "InstalledModRow::toggle").accessible_checked(),
        Some(true)
    );
    first.acknowledge(app).unwrap();
    assert_eq!(m.get_installed(), source, "no detached source model");
    assert_eq!(m.get_focus_scope(), scope);
    assert_eq!(m.get_focus_workspace_revision(), workspace);
    assert_eq!(source.row_data(0).unwrap().name, target);
    assert!(!source.row_data(0).unwrap().enabled);
    assert_eq!(
        get(app, "InstalledModRow::toggle").accessible_checked(),
        Some(false)
    );
    let acknowledged = receipt_state(&source);
    assert_eq!(&acknowledged[1..], &initial[1..], "no neighbour changed");
    assert_eq!(
        duplicate.acknowledge(app),
        Err("Retired fixture scope/snapshot".to_owned()),
        "one publication retires the other admitted ticket before row lookup"
    );
    assert!(
        gallery::acknowledge_fixture_toggle(app, &name, false).is_err(),
        "duplicate callback with the old exact name is not another acknowledgement"
    );
    assert_eq!(receipt_state(&source), acknowledged);
    gallery::acknowledge_fixture_toggle(app, &target, true).unwrap();
    assert_eq!(
        receipt_state(&source),
        initial,
        "legitimate reverse acknowledgement"
    );

    // UI decoration/selection/filter notifications are not file-object changes.
    // Commit must retain the LATEST presentation row, not copy admission's row.
    for presentation in ["icon-labels", "selection", "filter"] {
        let source = receipt_scene(app).await;
        let mut row = source.row_data(0).unwrap();
        let name = row.name.clone();
        let first_position = get(app, "ModsTab::installed-row").absolute_position();
        let pending = gallery::fixture_toggle_request(app, &name, false).unwrap();
        match presentation {
            "selection" => {
                m.set_selecting(true);
                row.selected = true;
                m.set_selected_count(1);
            }
            "filter" => {
                row.hidden = true;
                m.set_visible_count(1);
            }
            _ => {
                row.icon = slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(
                    &[4u8, 5, 6, 255],
                    1,
                    1,
                ));
                row.display_name = "refreshed display label".into();
                row.initial = "R".into();
                row.size_text = "localized size label".into();
            }
        }
        source.set_row_data(0, row.clone());
        turn().await;
        if presentation == "filter" {
            // This gallery uses the unfiltered fallback: a hidden first slot
            // must occupy no space and expose no switch over its neighbour.
            let mut rows = ElementHandle::find_by_element_id(app, "ModsTab::installed-row");
            let remaining = rows.next().unwrap();
            assert!(rows.next().is_none());
            assert_eq!(remaining.absolute_position(), first_position);
            assert_eq!(
                remaining.accessible_label().unwrap(),
                source.row_data(1).unwrap().name
            );
            assert_eq!(
                ElementHandle::find_by_element_id(app, "InstalledModRow::toggle").count(),
                1
            );
        }
        pending.acknowledge(app).unwrap();
        let after = source.row_data(0).unwrap();
        assert_eq!(after.name, format!("{name}.disabled"));
        assert!(!after.enabled);
        assert_eq!(after.display_name, row.display_name);
        assert_eq!(after.initial, row.initial);
        assert_eq!(after.size_text, row.size_text);
        assert_eq!(after.selected, row.selected);
        assert_eq!(after.hidden, row.hidden);
        assert_eq!(after.icon.size(), row.icon.size());
        if presentation == "icon-labels" {
            let image = after.icon.to_rgba8().unwrap();
            assert_eq!(image.as_slice()[0].r, 4);
        }
    }
    // Every artifact field remains part of the receipt, independently of icons.
    for changed in ["name", "enabled", "size-bytes", "modified"] {
        let source = receipt_scene(app).await;
        let mut row = source.row_data(0).unwrap();
        let pending = gallery::fixture_toggle_request(app, &row.name, false).unwrap();
        match changed {
            "name" => row.name = "replacement.jar".into(),
            "enabled" => row.enabled = false,
            "size-bytes" => row.size_bytes = "999999".into(),
            _ => row.modified = "replacement-file-stamp".into(),
        }
        source.set_row_data(0, row);
        let replaced = receipt_state(&source);
        assert!(
            pending.acknowledge(app).is_err(),
            "{changed} must retire the old receipt"
        );
        assert_eq!(
            receipt_state(&source),
            replaced,
            "{changed}: failure cannot publish"
        );
    }
    // Existing destination and destination created AFTER admission both fail
    // closed, preserving the source and the separate disabled row.
    for after_admission in [false, true] {
        let source = receipt_scene(app).await;
        let name = source.row_data(0).unwrap().name;
        let pending =
            after_admission.then(|| gallery::fixture_toggle_request(app, &name, false).unwrap());
        let mut destination = source.row_data(1).unwrap();
        destination.name = format!("{name}.disabled").into();
        destination.enabled = false;
        source.set_row_data(1, destination.clone());
        let occupied = receipt_state(&source);
        let error = if let Some(pending) = pending {
            pending.acknowledge(app).unwrap_err()
        } else {
            match gallery::fixture_toggle_request(app, &name, false) {
                Ok(_) => panic!("occupied destination was admitted"),
                Err(error) => error,
            }
        };
        assert_eq!(error, "Fixture destination already exists (no-clobber)");
        assert!(gallery::fixture_toggle_request(app, &destination.name, true).is_err());
        assert_eq!(receipt_state(&source), occupied);
        assert_eq!(source.row_count(), 2);
        assert_ne!(
            source.row_data(0).unwrap().name,
            source.row_data(1).unwrap().name
        );
    }
}

async fn toast_stack_sizes_to_single_wrapped_and_scrolling_content(app: &AppWindow) {
    app.window().set_size(LogicalSize::new(940., 620.));
    let toasts = app.global::<ToastsModel>();
    let set = |messages: &[&str]| {
        toasts.set_items(ModelRc::new(VecModel::from(
            messages
                .iter()
                .map(|text| ToastItem {
                    message: (*text).into(),
                    kind: "error".into(),
                })
                .collect::<Vec<_>>(),
        )));
    };
    set(&["Deleted: 1"]);
    turn().await;
    let stack = get(app, "AppWindow::toast-stack");
    let card = get(app, "AppWindow::toast-card");
    let text = get(app, "ToastCard::message");
    assert_eq!(card.size().height, 36.);
    assert_eq!(stack.size().height, 36.);
    assert_eq!(card.absolute_position().y + card.size().height, 596.);
    let top = text.absolute_position().y - card.absolute_position().y;
    assert!((top * 2. + text.size().height - card.size().height).abs() <= 1.);
    let short = text.size().height;

    let wrapped = "Не удалось обновить выбранные файлы: сервер не вернул совместимую версию. Вернитесь к списку и взгляните на сведения о файле.";
    set(&["Deleted: 1", wrapped]);
    turn().await;
    let cards = ElementHandle::find_by_element_id(app, "AppWindow::toast-card").collect::<Vec<_>>();
    assert_eq!(cards.len(), 2);
    let views =
        ElementHandle::find_by_element_id(app, "ToastCard::message-view").collect::<Vec<_>>();
    assert_eq!(views[1].accessible_label().unwrap(), wrapped);
    assert!(views[1].size().height > short);
    assert_eq!(
        cards[1].absolute_position().y - cards[0].absolute_position().y,
        44.
    );
    assert_eq!(stack.size().height, 44. + cards[1].size().height);

    // Independently measure four complete lines with the same style. The
    // overflow viewport must have this height rather than an arbitrary cap.
    let four =
        "Не удалось прочитать файл.\nПроверьте параметры.\nСведения сохранены.\nПовторите попытку.";
    set(&[four, "Deleted: 1"]);
    turn().await;
    let view = get(app, "ToastCard::message-view");
    let text = get(app, "ToastCard::message");
    let four_lines = text.size().height;
    assert_eq!(view.size().height, four_lines);
    assert_eq!(text.absolute_position().y, view.absolute_position().y);

    let long = format!(
        "Первое сообщение об ошибке. {}\nПоследняя строка: сведения сохранены.",
        wrapped.repeat(12)
    );
    set(&[&long, "Deleted: 1"]);
    turn().await;
    let view = get(app, "ToastCard::message-view");
    let text = get(app, "ToastCard::message");
    let card = get(app, "AppWindow::toast-card");
    assert_eq!(view.accessible_label().unwrap(), long.as_str());
    assert_eq!(view.size().height, four_lines);
    assert_eq!(text.absolute_position().y, view.absolute_position().y);
    assert_eq!(card.size().height, four_lines + 16.);
    assert_eq!(stack.size().height, card.size().height + 44.);
    assert!(text.size().height > view.size().height);
    let pos = view.absolute_position();
    let before = text.absolute_position().y;
    scroll(app, pos.x + 20., pos.y + 15., 0., -32.);
    assert!(
        text.absolute_position().y < before,
        "long message can scroll within its card"
    );
    scroll(app, pos.x + 20., pos.y + 15., 0., -10_000.);
    turn().await;
    let end = text.absolute_position().y + text.size().height;
    assert!(
        (end - pos.y - four_lines).abs() <= 1.,
        "full text reaches the viewport end"
    );
    assert_eq!(view.accessible_label().unwrap(), long.as_str());
    let cards = ElementHandle::find_by_element_id(app, "AppWindow::toast-card").collect::<Vec<_>>();
    assert_eq!(cards[1].size().height, 36.);
    assert_eq!(
        cards[1].absolute_position().y,
        card.absolute_position().y + card.size().height + 8.
    );

    set(&[&long, &long, &long, &long, &long]);
    turn().await;
    let card = get(app, "AppWindow::toast-card");
    assert_eq!(stack.size().height, 240.);
    let pos = stack.absolute_position();
    let before = card.absolute_position().y;
    scroll(app, pos.x + 8., pos.y + 100., 0., -82.);
    assert!(
        card.absolute_position().y < before,
        "multi-toast stack scrolls independently"
    );
    set(&[]);
    turn().await;
    assert_eq!(stack.size().height, 0.);
}

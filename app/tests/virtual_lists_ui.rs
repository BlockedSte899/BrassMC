//! Structural/allocation budgets, not FPS. Synthetic 257-entry models only.
//! OOM restriction: written, NOT RUN. No renderer override or service wiring.
use i_slint_backend_testing::ElementHandle;
use mc_server_manager_lib::*;
use slint::{
    platform::{Key, PointerEventButton, WindowEvent},
    ComponentHandle, Model, ModelRc, VecModel,
};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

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
    ElementHandle::find_by_element_id(a, "ModsTab::installed-row")
        .find(|item| item.accessible_label().as_deref() == Some(name.as_str()))
        .unwrap_or_else(|| panic!("missing live installed row {index}"))
}
fn server_card(a: &AppWindow, index: usize) -> ElementHandle {
    let name = format!("Server-{index:03}-Ж");
    ElementHandle::find_by_element_id(a, "ServersScreen::card")
        .find(|item| {
            item.query_descendants()
                .match_id("ServerCard::name")
                .find_first()
                .is_some_and(|n| n.accessible_label().as_deref() == Some(name.as_str()))
        })
        .unwrap_or_else(|| panic!("missing live server card {index}"))
}
fn installed(a: &AppWindow) {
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
    // Large forward/back jumps may only construct a viewport-sized batch,
    // not 257 heavyweight delegates. Count init calls, not just visible search.
    for delta in [-100000., 100000.].into_iter().cycle().take(40) {
        let before = metrics(a, "ModsTab::list-metrics")[0];
        list.scroll(0., delta);
        let after = metrics(a, "ModsTab::list-metrics");
        assert!(after[0] - before <= cap, "{before} -> {after:?}, cap {cap}");
        assert_eq!(after[1], 257.);
    }
    list.scroll(0., 100000.);
    let mut seen = BTreeSet::new();
    for _ in 0..257 {
        let visible = names(a, "InstalledModRow::name");
        assert!(!visible.is_empty());
        assert!(visible.windows(2).all(|v| v[0] < v[1]), "source order");
        seen.extend(visible);
        list.scroll(0., -48.);
    }
    assert_eq!(
        seen, expected,
        "every row remains reachable; no window gaps"
    );
    let before = m.get_installed_scroll_y();
    let mut last = source.row_data(256).unwrap();
    last.enabled = false;
    last.selected = true;
    source.set_row_data(256, last.clone());
    e(a, "ModsTab::installed-row");
    assert!(
        (m.get_installed_scroll_y() - before).abs() < 0.1,
        "status update preserves scroll"
    );
    // Force destruction/materialization of the workspace while retaining the
    // controller-owned full snapshot and the view-only offset.
    m.set_active_page("search".into());
    e(a, "ModsTab::query");
    m.set_active_page("installed".into());
    e(a, "InstalledModRow::name");
    assert!((m.get_installed_scroll_y() - before).abs() < 0.1);
    for index in 0..256 {
        let mut row = source.row_data(index).unwrap();
        row.hidden = true;
        source.set_row_data(index, row);
    }
    m.set_installed_query("fixture-256".into());
    m.set_visible_count(1);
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
    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = calls.clone();
    m.on_toggle(move |name, value| recorded.borrow_mut().push((name.to_string(), value)));
    let update = ElementHandle::find_by_element_id(a, "InstalledModRow::update")
        .find(|item| {
            item.accessible_label()
                .is_some_and(|v| v.contains("fixture-000"))
        })
        .unwrap();
    click(a, &update);
    key(a, Key::Tab); // first Delete
    key(a, Key::Tab); // next row's Toggle
    for index in 1..31 {
        key(a, " ");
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
    // Reflow the existing conditional workspace, not an always-mounted
    // replacement. Reacquire live handles after each geometry change.
    let original = a.window().size();
    for (width, height) in [(1280., 820.), (940., 620.)] {
        a.window().set_size(slint::LogicalSize::new(width, height));
        key(a, Key::End);
        key(a, " ");
        assert_eq!(calls.borrow().last().unwrap().0, last.name.as_str());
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
    m.set_selecting(false);
}
fn servers(a: &AppWindow) {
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
    let cap = ((initial[3] / 150.).ceil() + 3.) * initial[1] * 2.;
    assert!(
        initial[0] > 0. && initial[0] <= cap && cap < 100.,
        "{initial:?}"
    );
    for delta in [-100000., 100000.].into_iter().cycle().take(40) {
        let before = metrics(a, "ServersScreen::grid-metrics")[0];
        grid.scroll(0., delta);
        let after = metrics(a, "ServersScreen::grid-metrics");
        assert!(after[0] - before <= cap, "{before} -> {after:?}");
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
    let opened = Rc::new(RefCell::new(Vec::new()));
    let recorded = opened.clone();
    a.global::<ServersModel>()
        .on_open_server(move |id| recorded.borrow_mut().push(id.to_string()));
    e(a, "ServersScreen::grid").scroll(0., 100000.);
    click(a, &e(a, "ServerCard::area"));
    key(a, Key::End);
    key(a, Key::Return);
    assert_eq!(opened.borrow().last().unwrap(), "server-256");
    inside(&server_card(a, 256), &e(a, "ServersScreen::grid"));
    key(a, Key::Home);
    key(a, Key::Return);
    assert_eq!(opened.borrow().last().unwrap(), "server-000");
    inside(&server_card(a, 0), &e(a, "ServersScreen::grid"));
    key(a, Key::RightArrow);
    key(a, Key::Return);
    assert_eq!(opened.borrow().last().unwrap(), "server-001");
    key(a, Key::LeftArrow);
    key(a, Key::Return);
    assert_eq!(opened.borrow().last().unwrap(), "server-000");
    let original = a.window().size();
    for (width, height, columns) in [(1536., 820., 4), (940., 620., 2), (1280., 820., 3)] {
        // Reflow can recycle grid-row delegates. Enter the fresh first card
        // with a real pointer, then prove keyboard reveal without scrolling
        // or assigning focus/offsets from this test.
        a.window().set_size(slint::LogicalSize::new(width, height));
        let geometry = metrics(a, "ServersScreen::grid-metrics");
        assert_eq!(geometry[1], columns as f64);
        click(a, &e(a, "ServerCard::area"));
        key(a, Key::End);
        key(a, Key::Return);
        assert_eq!(opened.borrow().last().unwrap(), "server-256");
        inside(&server_card(a, 256), &e(a, "ServersScreen::grid"));
        key(a, Key::UpArrow);
        key(a, Key::Return);
        assert_eq!(
            opened.borrow().last().unwrap(),
            &format!("server-{:03}", 256 - columns)
        );
        inside(&server_card(a, 256 - columns), &e(a, "ServersScreen::grid"));
        key(a, Key::Home);
        key(a, Key::PageDown);
        let step = columns
            * ((geometry[3] / 166.).floor() as usize)
                .saturating_sub(1)
                .max(1);
        key(a, Key::Return);
        assert_eq!(
            opened.borrow().last().unwrap(),
            &format!("server-{step:03}")
        );
        inside(&server_card(a, step), &e(a, "ServersScreen::grid"));
        key(a, Key::Home);
    }
    a.window().set_size(original);
    click(a, &e(a, "ServerCard::area"));
    key(a, Key::End);
    // Nonempty→empty destroys the conditional ListView. Its local request
    // state must retire with it, without retaining stale delegate handles.
    let snapshot = model.iter().collect::<Vec<_>>();
    a.global::<ServersModel>()
        .set_items(ModelRc::new(VecModel::from(vec![snapshot[0].clone()])));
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
    click(a, &e(a, "ServerCard::area"));
    key(a, Key::End);
    key(a, Key::Return);
    assert_eq!(opened.borrow().last().unwrap(), "server-256");
    inside(&server_card(a, 256), &e(a, "ServersScreen::grid"));
}
#[test]
fn large_lists_bound_delegate_work_and_preserve_order_filter_focus_and_scroll() {
    i_slint_backend_testing::init_integration_test_with_mock_time();
    for language in ["en", "ru"] {
        slint::select_bundled_translation(language).unwrap();
        for (width, height) in [(940., 620.), (1280., 820.)] {
            let app = AppWindow::new().unwrap();
            app.window()
                .set_size(slint::LogicalSize::new(width, height));
            app.show().unwrap();
            installed(&app);
            servers(&app);
            app.hide().unwrap();
        }
    }
}

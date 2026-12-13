//! Actual popup instances and animated opacity, not a boolean "open" assertion.
//! Synthetic-only; NOT RUN locally under the OOM restriction.
#[path = "../examples/support/gallery.rs"]
mod gallery;
use i_slint_backend_testing::{mock_elapsed_time, ElementHandle};
use mc_server_manager_lib::*;
use slint::{
    platform::{Key, WindowEvent},
    ComponentHandle, ModelRc, VecModel,
};
use std::time::Duration;

fn e(a: &AppWindow, id: &str) -> ElementHandle {
    ElementHandle::find_by_element_id(a, id)
        .next()
        .unwrap_or_else(|| panic!("missing {id}"))
}
fn sample(frame: &ElementHandle, id: &str) -> Vec<f32> {
    frame
        .query_descendants()
        .match_id(id)
        .find_first()
        .unwrap()
        .accessible_label()
        .unwrap()
        .split(';')
        .filter_map(|v| v.replace(',', ".").parse().ok())
        .collect()
}
fn key(a: &AppWindow, text: Key) {
    a.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    a.window()
        .dispatch_event(WindowEvent::KeyReleased { text: text.into() });
}
fn options() -> ModelRc<slint::SharedString> {
    ModelRc::new(VecModel::from(
        (0..18)
            .map(|i| format!("fixture-{i:02}").into())
            .collect::<Vec<_>>(),
    ))
}
#[test]
fn popup_mount_reopen_reduced_motion_gutters_and_symmetric_bounds() {
    i_slint_backend_testing::init_integration_test_with_mock_time();
    let app = AppWindow::new().unwrap();
    gallery::wire_view_only(&app);
    app.show().unwrap();
    for (width, height) in [(1280., 820.), (940., 620.)] {
        app.window()
            .set_size(slint::LogicalSize::new(width, height));
        for language in ["en", "ru"] {
            for light in [false, true] {
                for (scene, combo_id, frame_id, scroll_id, row_id, last) in [
                    (
                        "launch",
                        "LaunchTab::min-ram",
                        "ThemedComboBox::popup-surface",
                        "ThemedComboBox::options",
                        "ThemedComboBox::option-row",
                        "16384",
                    ),
                    (
                        "plugins-reference-popular",
                        "ModsTab::mc",
                        "ModsSelect::popup-surface",
                        "ModsSelect::options",
                        "ModsSelect::option-row",
                        "fixture-17",
                    ),
                    (
                        "wizard",
                        "WizardScreen::version-choice",
                        "WizardCombo::popup-frame",
                        "WizardCombo::option-scroll",
                        "WizardCombo::option-row",
                        "fixture-17",
                    ),
                    (
                        "launch-version",
                        "LaunchTab::version-options",
                        "VersionCombo::popup-surface",
                        "VersionCombo::options",
                        "VersionCombo::option-row",
                        "fixture-17",
                    ),
                ] {
                    gallery::show(&app, scene, language, light).unwrap();
                    app.global::<Motion>().set_reduced(false);
                    let weak = app.as_weak();
                    app.global::<ModsModel>().on_version_selected(move |value| {
                        weak.unwrap().global::<ModsModel>().set_mc_version(value)
                    });
                    app.global::<ModsModel>().set_mc_versions(options());
                    let weak = app.as_weak();
                    app.global::<WizardModel>().on_version_edited(move |value| {
                        weak.unwrap().global::<WizardModel>().set_mc_version(value)
                    });
                    app.global::<WizardModel>().set_versions(options());
                    let weak = app.as_weak();
                    app.global::<LaunchModel>().on_select_version(move |value| {
                        weak.unwrap()
                            .global::<LaunchModel>()
                            .set_picked_version(value)
                    });
                    app.global::<LaunchModel>().set_versions(options());
                    mock_elapsed_time(Duration::ZERO); // host resize change callbacks
                    let anchor = e(&app, combo_id);
                    let combo = if combo_id == "LaunchTab::min-ram" {
                        anchor
                            .query_descendants()
                            .match_id("ThemedRamEdit::presets")
                            .find_first()
                            .unwrap()
                    } else {
                        anchor
                    };
                    for _ in 0..2 {
                        combo.invoke_accessible_expand_action();
                        let frame = e(&app, frame_id);
                        let before = sample(&frame, "DropdownSurface::opening-probe");
                        assert_eq!(before.len(), 1);
                        assert!(
                            before[0] <= 0.001,
                            "must begin from real zero on EACH mount"
                        );
                        mock_elapsed_time(Duration::from_millis(2));
                        let _ = sample(&frame, "DropdownSurface::opening-probe");
                        mock_elapsed_time(Duration::from_millis(55));
                        let middle = sample(&frame, "DropdownSurface::opening-probe");
                        assert!(
                            middle[0] > 0. && middle[0] < 1.,
                            "actual interpolated opacity {middle:?}"
                        );
                        mock_elapsed_time(Duration::from_millis(120));
                        assert_eq!(sample(&frame, "DropdownSurface::opening-probe")[0], 1.);
                        let scroll = e(&app, scroll_id);
                        let fp = frame.absolute_position();
                        let sp = scroll.absolute_position();
                        assert!((sp.y - fp.y - 6.).abs() < 0.1);
                        assert!(
                            (fp.y + frame.size().height - sp.y - scroll.size().height - 6.).abs()
                                < 0.1
                        );
                        let geometry = sample(&frame, "DropdownSurface::geometry-probe");
                        assert_eq!(geometry.len(), 4);
                        assert!(geometry[0] >= 3.9 && geometry[1] >= 3.9, "{geometry:?}");
                        assert!(
                            geometry[0] + geometry[2] <= width - 3.9
                                && geometry[1] + geometry[3] <= height - 3.9,
                            "{geometry:?}"
                        );
                        // Requested popup origin meets its field, above OR below.
                        let anchor = combo.absolute_position();
                        assert!(
                            (geometry[1] - anchor.y - combo.size().height - 1.).abs() < 0.1
                                || (geometry[1] + geometry[3] - anchor.y + 1.).abs() < 0.1
                        );
                        key(&app, Key::End);
                        assert_eq!(combo.accessible_value().as_deref(), Some(last));
                        let row = ElementHandle::find_by_element_id(&app, row_id)
                            .find(|r| r.accessible_label().as_deref() == Some(last))
                            .unwrap();
                        let view = scroll
                            .query_descendants()
                            .match_type_name("Flickable")
                            .find_first()
                            .unwrap();
                        assert!(
                            row.absolute_position().x + row.size().width
                                <= view.absolute_position().x + view.size().width - 17.9,
                            "dedicated gutter, not text underneath scrollbar"
                        );
                        assert!(row.absolute_position().y >= view.absolute_position().y - 0.1);
                        assert!(
                            row.absolute_position().y + row.size().height
                                <= view.absolute_position().y + view.size().height + 0.1
                        );
                        key(&app, Key::Escape);
                        assert_eq!(combo.accessible_expanded(), Some(false));
                    }
                    app.global::<Motion>().set_reduced(true);
                    combo.invoke_accessible_expand_action();
                    assert_eq!(
                        sample(&e(&app, frame_id), "DropdownSurface::opening-probe")[0],
                        1.
                    );
                    key(&app, Key::Escape);
                }
            }
        }
    }
    app.hide().unwrap();
}

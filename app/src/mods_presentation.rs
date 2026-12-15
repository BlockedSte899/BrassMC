//! UI-only projection. The authoritative installed snapshot keeps every row,
//! its ordering, identity, search flags and selection; the list sees only
//! non-hidden fixed-height rows, so hidden runs cannot defeat virtualization.
use crate::InstalledMod;
use crate::{AppWindow, ModsModel, Nav, ServerView};
use slint::{ComponentHandle, FilterModel, Model, ModelRc, VecModel};
use std::rc::Rc;

/// UI-only scope stamp, not authority to mutate a file. A rename handoff must
/// additionally be backed by a successful no-clobber operation/readback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusStamp {
    scope: String,
    workspace: i32,
    screen: i32,
    view: i32,
    server: String,
    model_server: String,
    page: String,
    route: String,
    tab: String,
}
impl FocusStamp {
    pub fn capture(app: &AppWindow) -> Self {
        let m = app.global::<ModsModel>();
        Self {
            scope: m.get_focus_scope().to_string(),
            workspace: m.get_focus_workspace_revision(),
            screen: app.global::<Nav>().get_screen_revision(),
            view: app.global::<ServerView>().get_view_revision(),
            server: app.global::<ServerView>().get_server_id().to_string(),
            model_server: m.get_server_id().to_string(),
            page: m.get_active_page().to_string(),
            route: app.global::<Nav>().get_current_screen().to_string(),
            tab: app.global::<ServerView>().get_active_tab().to_string(),
        }
    }
    pub fn matches(&self, app: &AppWindow) -> bool {
        self == &Self::capture(app)
            && self.page == "installed"
            && self.route == "server"
            && self.tab == "mods"
            && self.server == self.model_server
    }
}
/// A keyboard ownership lease is stricter than an accepted file-operation scope:
/// moving away and back, deactivating, or hiding never revives an old request.
pub struct FocusLease {
    owner: i32,
    pointer: i32,
    observer: i32,
    name: String,
}
impl FocusLease {
    pub fn capture(app: &AppWindow, name: &str) -> Option<Self> {
        let m = app.global::<ModsModel>();
        (m.get_focused_toggle_name() == name
            && m.get_focused_toggle_pointer() == m.get_focus_pointer_serial())
        .then(|| Self {
            owner: m.get_focus_owner_revision(),
            pointer: m.get_focus_pointer_serial(),
            observer: m.get_focus_observer_serial(),
            name: name.into(),
        })
    }
    pub fn prepare(
        &self,
        app: &AppWindow,
        from: &str,
        to: &str,
        enabled: bool,
    ) -> Option<FocusHandoff> {
        let m = app.global::<ModsModel>();
        if self.name != from
            || self.owner != m.get_focus_owner_revision()
            || self.pointer != m.get_focus_pointer_serial()
            || self.observer != m.get_focus_observer_serial()
        {
            return None;
        }
        prepare_toggle_focus(app, from, to, enabled)
    }
}
pub fn invalidate_focus(app: &AppWindow) {
    let m = app.global::<ModsModel>();
    m.set_focus_workspace_revision(m.get_focus_workspace_revision().wrapping_add(1));
    m.set_focus_owner_revision(m.get_focus_owner_revision().wrapping_add(1));
    m.set_focused_toggle_name("".into());
    m.set_toggle_focus_name("".into());
}
pub struct FocusHandoff {
    stamp: FocusStamp,
    source: ModelRc<InstalledMod>,
    from: String,
    to: String,
    enabled: bool,
}
/// Call only immediately before publishing a VERIFIED exact rename; never infer
/// continuity by stripping `.disabled`, display label or a virtual row index.
pub fn prepare_toggle_focus(
    app: &AppWindow,
    from: &str,
    to: &str,
    enabled: bool,
) -> Option<FocusHandoff> {
    let m = app.global::<ModsModel>();
    let stamp = FocusStamp::capture(app);
    let source = m.get_installed();
    if !stamp.matches(app)
        || stamp.scope.is_empty()
        || m.get_selecting()
        || m.get_focused_toggle_name() != from
        || m.get_focused_toggle_pointer() != m.get_focus_pointer_serial()
        || source.iter().filter(|r| r.name == from).count() != 1
        || source
            .iter()
            .filter(|r| r.name == from && r.enabled != enabled)
            .count()
            != 1
        || source.iter().any(|r| r.name == to)
    {
        return None;
    }
    Some(FocusHandoff {
        stamp,
        source,
        from: from.into(),
        to: to.into(),
        enabled,
    })
}
pub fn commit_toggle_focus(app: &AppWindow, handoff: Option<FocusHandoff>) {
    let Some(h) = handoff else { return };
    let m = app.global::<ModsModel>();
    if !h.stamp.matches(app)
        || m.get_installed() != h.source
        || !m.get_ready()
        || m.get_busy()
        || m.get_loading()
        || m.get_selecting()
        || m.get_installed().iter().any(|r| r.name == h.from)
        || m.get_installed().iter().filter(|r| r.name == h.to).count() != 1
    {
        return;
    }
    let Some(index) = m
        .get_installed_rows()
        .iter()
        .position(|r| r.name == h.to && r.enabled == h.enabled && !r.hidden)
    else {
        return;
    };
    let Ok(index) = i32::try_from(index) else {
        return;
    };
    let Some(row) = m.get_installed_rows().row_data(index as usize) else {
        return;
    };
    m.set_toggle_focus_scope(h.stamp.scope.into());
    m.set_toggle_focus_context(crate::SwitchContext {
        screen: h.stamp.screen,
        view: h.stamp.view,
        workspace: h.stamp.workspace,
        size_bytes: row.size_bytes,
        modified: row.modified,
        ..Default::default()
    });
    m.set_toggle_focus_server(h.stamp.server.into());
    m.set_toggle_focus_owner(m.get_focus_owner_revision());
    m.set_toggle_focus_pointer(m.get_focus_pointer_serial());
    m.set_toggle_focus_observer(m.get_focus_observer_serial());
    m.set_toggle_focus_name(h.to.into());
    m.set_toggle_focus_index(index);
    m.set_toggle_focus_ticket(m.get_toggle_focus_ticket().wrapping_add(1));
}

type Predicate = fn(&InstalledMod) -> bool;
pub(crate) type VisibleInstalled = FilterModel<ModelRc<InstalledMod>, Predicate>;

pub fn visible_installed(source: ModelRc<InstalledMod>) -> ModelRc<InstalledMod> {
    ModelRc::new(VisibleInstalled::new(source, visible as Predicate))
}

fn visible(row: &InstalledMod) -> bool {
    !row.hidden
}

/// The viewport owns only indices into `installed_rows`, never copies of JARs.
/// Keep overlapping delegates (notably the focused one on resize). Remove
/// departed indices rather than retargeting their pressed controls.
pub fn bind_installed_viewport(app: &AppWindow) {
    let indices = Rc::new(VecModel::<i32>::default());
    app.global::<ModsModel>()
        .on_installed_range(move |first, end| {
            update_range(&indices, first, end);
            indices.clone().into()
        });
}

fn update_range(indices: &VecModel<i32>, first: i32, end: i32) {
    if first < 0 || end <= first {
        if indices.row_count() != 0 {
            indices.set_vec(Vec::new());
        }
        return;
    }
    let Some(start) = indices.row_data(0) else {
        indices.extend(first..end);
        return;
    };
    let stop = start + indices.row_count() as i32;
    if first >= stop || end <= start {
        indices.set_vec((first..end).collect::<Vec<_>>());
        return;
    }
    for _ in end..stop {
        indices.remove(indices.row_count() - 1);
    }
    for _ in start..first {
        indices.remove(0);
    }
    for i in (first..start).rev() {
        indices.insert(0, i);
    }
    if end > stop {
        indices.extend(stop..end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_indices_cover_only_the_requested_half_open_range() {
        let indices = VecModel::default();
        for (first, end) in [
            (0, 7),
            (0, 11),
            (1, 12),
            (3, 9),
            (1, 11),
            (1, 11),
            (250, 257),
            (246, 257),
            (0, 1),
            (0, 0),
            (113, 121),
            (0, 7),
        ] {
            update_range(&indices, first, end);
            assert!(indices.iter().eq(first..end));
        }
    }

    #[test]
    fn projection_preserves_order_and_observes_filter_status_selection_and_removal() {
        let source = ModelRc::new(VecModel::from(
            (0..257)
                .map(|i| InstalledMod {
                    name: format!("fixture-{i:03}.jar").into(),
                    hidden: i % 3 != 0,
                    enabled: i % 2 == 0,
                    selected: i == 255,
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        ));
        let view = visible_installed(source.clone());
        let expected = || {
            source
                .iter()
                .filter(|row| !row.hidden)
                .map(|row| (row.name, row.enabled, row.selected))
                .collect::<Vec<_>>()
        };
        let actual = || {
            view.iter()
                .map(|row| (row.name, row.enabled, row.selected))
                .collect::<Vec<_>>()
        };
        assert_eq!(actual(), expected());
        let mut row = source.row_data(256).unwrap();
        row.hidden = false;
        row.selected = true;
        row.enabled = false;
        source.set_row_data(256, row);
        assert_eq!(actual(), expected());
        // A 256-row hidden prefix must become ONE view row, not 256 zero-height
        // delegates that ListView has to construct just to find that row.
        for index in 0..256 {
            let mut row = source.row_data(index).unwrap();
            row.hidden = true;
            source.set_row_data(index, row);
        }
        assert_eq!(view.row_count(), 1);
        assert_eq!(view.row_data(0).unwrap().name, "fixture-256.jar");
        source
            .as_any()
            .downcast_ref::<VecModel<InstalledMod>>()
            .unwrap()
            .remove(256);
        assert_eq!(view.row_count(), 0);
        assert_eq!(source.row_count(), 256);
    }
}

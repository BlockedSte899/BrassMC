//! UI-only projection. The authoritative installed snapshot keeps every row,
//! its ordering, identity, search flags and selection; the list sees only
//! non-hidden fixed-height rows, so hidden runs cannot defeat virtualization.
use crate::InstalledMod;
use slint::{FilterModel, ModelRc};

type Predicate = fn(&InstalledMod) -> bool;
pub(crate) type VisibleInstalled = FilterModel<ModelRc<InstalledMod>, Predicate>;

pub fn visible_installed(source: ModelRc<InstalledMod>) -> ModelRc<InstalledMod> {
    ModelRc::new(VisibleInstalled::new(source, visible as Predicate))
}

fn visible(row: &InstalledMod) -> bool {
    !row.hidden
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::{Model, VecModel};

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

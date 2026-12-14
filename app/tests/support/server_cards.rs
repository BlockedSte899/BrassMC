//! Live virtual-card lookup. Reachability uses real wheel input; keyboard
//! proofs use `find_card` ONLY and therefore cannot scroll a failure away.
use i_slint_backend_testing::ElementHandle;
use mc_server_manager_lib::{AppWindow, ServersModel};
use slint::{ComponentHandle, Model};

pub fn find_card(app: &AppWindow, index: usize) -> ElementHandle {
    let servers = app.global::<ServersModel>();
    let items = servers.get_items();
    let row = items.row_data(index).unwrap();
    let grid = ElementHandle::find_by_element_id(app, "ServersScreen::grid")
        .next()
        .unwrap();
    let v = grid.absolute_position();
    let vs = grid.size();
    let mut cards = ElementHandle::find_by_element_type_name(app, "ServerCard")
        .filter(|card| card.accessible_item_index() == Some(index));
    let card = cards.next().unwrap_or_else(|| {
        let live = ElementHandle::find_by_element_type_name(app, "ServerCard")
            .map(|c| (c.accessible_item_index(), c.absolute_position()))
            .collect::<Vec<_>>();
        panic!(
            "missing {index}/{} ({}), grid {v:?}+{vs:?}, y={}, live {live:?}",
            row.id,
            row.name,
            servers.get_scroll_y()
        )
    });
    assert!(cards.next().is_none(), "duplicate card {index}");
    let p = card.absolute_position();
    let s = card.size();
    assert!(
        s.width > 0.
            && s.height == 150.
            && p.x >= v.x - 0.1
            && p.y >= v.y - 0.1
            && p.x + s.width <= v.x + vs.width + 0.1
            && p.y + s.height <= v.y + vs.height + 0.1,
        "clipped {index}/{} ({}): {p:?}+{s:?}, grid {v:?}+{vs:?}, y={}",
        row.id,
        row.name,
        servers.get_scroll_y()
    );
    let name = card
        .query_descendants()
        .match_id("ServerCard::name")
        .find_first()
        .unwrap_or_else(|| panic!("missing name of {index}/{}", row.id));
    assert_eq!(name.accessible_label().as_deref(), Some(row.name.as_str()));
    card
}

pub fn reveal_card(app: &AppWindow, index: usize, columns: usize) -> ElementHandle {
    let grid = ElementHandle::find_by_element_id(app, "ServersScreen::grid")
        .next()
        .unwrap();
    let servers = app.global::<ServersModel>();
    let count = servers.get_items().row_count();
    let top = (index / columns) as f32 * 166.;
    let extent = count.div_ceil(columns) as f32 * 166. - 16.;
    let v = grid.absolute_position();
    let size = grid.size();
    let window = app.window().size();
    assert_eq!(v, slint::LogicalPosition::new(20., 92.));
    assert_eq!(size.height, window.height as f32 - 116.);
    assert_eq!(size.width, window.width as f32 - 30.);
    let expected = -top.min((extent - size.height).max(0.));
    grid.scroll(0., 100000.);
    assert_eq!(servers.get_scroll_y(), 0.);
    grid.scroll(0., -top);
    let card = find_card(app, index);
    assert_eq!(
        servers.get_scroll_y(),
        expected,
        "wheel offset at {index}/{count}, {window:?}"
    );
    let p = card.absolute_position();
    let width = (window.width as f32 - 40. - 16. * (columns - 1) as f32) / columns as f32;
    assert!((card.size().width - width).abs() < 0.1);
    assert!((p.x - v.x - (index % columns) as f32 * (width + 16.)).abs() < 0.1);
    assert_eq!(p.y, v.y + top + expected, "row pitch at {index}/{count}");
    card
}

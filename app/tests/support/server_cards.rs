//! Live virtual-card lookup. Reachability uses real wheel input; keyboard
//! proofs use `find_card` ONLY and therefore cannot scroll a failure away.
use i_slint_backend_testing::ElementHandle;
use mc_server_manager_lib::{AppWindow, ServersModel};
use slint::{ComponentHandle, Model};

pub fn find_card(app: &AppWindow, index: usize) -> ElementHandle {
    let name = app
        .global::<ServersModel>()
        .get_items()
        .row_data(index)
        .unwrap()
        .name;
    let grid = ElementHandle::find_by_element_id(app, "ServersScreen::grid")
        .next()
        .unwrap();
    let v = grid.absolute_position();
    let vs = grid.size();
    ElementHandle::find_by_element_type_name(app, "ServerCard")
        .find(|card| {
            let p = card.absolute_position();
            let s = card.size();
            p.x >= v.x - 0.1
                && p.y >= v.y - 0.1
                && p.x + s.width <= v.x + vs.width + 0.1
                && p.y + s.height <= v.y + vs.height + 0.1
                && card
                    .query_descendants()
                    .match_id("ServerCard::name")
                    .find_first()
                    .is_some_and(|n| n.accessible_label().as_deref() == Some(name.as_str()))
        })
        .unwrap_or_else(|| panic!("required live, fully revealed server card {index}/{name}"))
}
pub fn reveal_card(app: &AppWindow, index: usize, columns: usize) -> ElementHandle {
    let grid = ElementHandle::find_by_element_id(app, "ServersScreen::grid")
        .next()
        .unwrap();
    grid.scroll(0., 100000.);
    grid.scroll(0., -((index / columns) as f32) * 166.);
    find_card(app, index)
}

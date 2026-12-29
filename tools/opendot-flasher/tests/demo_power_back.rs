mod demo_way;

use demo_way::Way;

#[test]
fn the_way_back_after_a_power_cut_in_a_write() {
    let mut way = Way::open("power-cut");
    way.until_stopped();
    way.back();
    way.close();
}

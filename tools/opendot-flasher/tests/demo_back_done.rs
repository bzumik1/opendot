mod demo_way;

use demo_way::Way;

#[test]
fn the_way_back_after_a_finished_installation() {
    let mut way = Way::open("none");
    way.finish();
    way.back();
    way.close();
}

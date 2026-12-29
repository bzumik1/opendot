mod demo_way;

use demo_way::Way;

#[test]
fn a_power_cut_in_a_write_is_recovered_from() {
    let mut way = Way::open("power-cut");
    way.finish();
    assert!(!way.stops.is_empty());
    assert_eq!(way.screen(), "done");
    assert_eq!(way.simple()["result"]["reserve"], "checked");
    way.close();
}

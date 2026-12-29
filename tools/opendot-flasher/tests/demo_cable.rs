mod demo_way;

use demo_way::Way;

#[test]
fn a_lost_cable_while_reading_and_while_writing_is_tried_again() {
    let mut way = Way::open("cable");
    way.finish();
    assert_eq!(way.stops.len(), 2, "{:?}", way.stops);
    assert!(way.stops.iter().all(|(kind, _)| kind == "retry"));
    assert_eq!(way.simple()["result"]["reserve"], "checked");
    way.close();
}

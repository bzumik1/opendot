mod demo_way;

use demo_way::Way;

#[test]
fn a_missed_window_is_tried_again_and_the_way_goes_on() {
    let mut way = Way::open("missed-window");
    way.finish();
    assert_eq!(way.stops, [("plug".to_owned(), "E_BL2".to_owned())]);
    assert_eq!(way.simple()["result"]["reserve"], "checked");
    way.close();
}

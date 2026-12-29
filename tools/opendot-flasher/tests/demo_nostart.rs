mod demo_way;

use demo_way::Way;

#[test]
fn no_start_report_ends_unverified_and_the_way_back_works() {
    let mut way = Way::open("no-start");
    way.finish();
    assert_eq!(way.screen(), "done");
    assert_eq!(way.simple()["result"]["started"], false);
    way.back();
    way.close();
}

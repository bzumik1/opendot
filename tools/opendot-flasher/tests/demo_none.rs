mod demo_way;

use demo_way::Way;

#[test]
fn the_whole_way_ends_with_a_checked_reserve_and_a_key() {
    let mut way = Way::open("none");
    way.finish();
    assert_eq!(way.screen(), "done");
    assert_eq!(way.simple()["result"]["started"], true);
    assert_eq!(way.simple()["result"]["reserve"], "checked");
    assert_eq!(way.simple()["copied"], "done");
    assert!(
        way.stops.is_empty() && way.errors.is_empty(),
        "{:?}",
        way.errors
    );
    assert!(
        way.demo.echo().volume("uboot_a")
            != way.demo.echo().samples().volumes.get("uboot_a").cloned()
    );
    way.close();
}

mod demo_way;

use demo_way::Way;
use serde_json::json;

#[test]
fn a_restart_while_the_echo_is_waited_for_starts_over() {
    let mut way = Way::open("none");
    way.step();
    way.until("the request to unplug", |way| way.screen() == "plug");
    let before = way.snapshot["nonce"].as_str().unwrap().to_owned();
    assert!(!before.is_empty());
    way.send(json!({"type": "demo", "play":
        {"do": "restart", "scenario": "ready", "fault": "cable", "speed": 60}}));
    way.wait_only("the new demo", |way| {
        way.screen() == "check" && way.snapshot["demo"]["fault"] == "cable"
    });
    let after = way.snapshot["nonce"].as_str().unwrap();
    assert!(
        !after.is_empty() && after != before,
        "the page sees another demo"
    );
    assert_eq!(way.snapshot["simple"]["recovery"], false);
    assert_eq!(std::fs::read_dir(way.demo.dir()).unwrap().count(), 1);
    way.close();
}

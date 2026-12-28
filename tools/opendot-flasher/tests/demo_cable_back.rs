mod demo_way;

use demo_way::Way;

#[test]
fn the_way_back_after_the_system_was_written() {
    let mut way = Way::open("cable");
    way.until_stopped();
    way.step();
    way.until_stopped();
    let echo = way.demo.echo();
    assert!(echo.volume("system_b") != echo.samples().volumes.get("system_b").cloned());
    way.back();
    way.close();
}

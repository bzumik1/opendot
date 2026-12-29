mod demo_way;

use demo_way::Way;

#[test]
fn the_way_back_after_the_loader_pair_was_written() {
    let mut way = Way::open("none");
    way.demo.echo().break_at("flash verify-pair", 0);
    way.until_stopped();
    let echo = way.demo.echo();
    assert!(echo.volume("uboot_a") != echo.samples().volumes.get("uboot_a").cloned());
    way.back();
    way.close();
}

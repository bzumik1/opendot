mod demo_way;

use demo_way::Way;

#[test]
fn other_firmware_stops_at_identify_and_nothing_is_written() {
    let mut way = Way::open("other-firmware");
    way.until_stopped();
    assert_eq!(way.simple()["problem"]["kind"], "help");
    assert_eq!(way.simple()["problem"]["code"], "E_DEVICE");
    assert_eq!(way.simple()["problem"]["checks"][0], "tee-version");
    assert_eq!(way.simple()["canRestore"], false);
    way.is_factory();
    way.close();
}

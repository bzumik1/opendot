use opendot_peripherals::{Error, files::Tree, light};
use std::fs;

fn main() {
    let actual = || fs::read_to_string("/sys/devices/light-lab/settings").unwrap();
    assert_eq!(actual(), "3 20 255\n");
    let tree = Tree::new("/sys");
    let base = std::path::Path::new("/sys").join(light::read(&tree).unwrap().device);
    let base = base.canonicalize().unwrap();
    assert!(base.starts_with("/sys/devices/light-lab"));
    let scale = base.join("in_intensity_calibscale");
    let time = base.join("in_intensity_integration_time");
    for (ms, atime) in [(3, 0), (5, 0), (6, 1), (10, 2), (720, 254), (721, 255)] {
        fs::write(&time, format!("0.{ms:03}000")).unwrap();
        for (gain, cfg1, cfg2) in [
            (1, 0, 0),
            (2, 0, 4),
            (8, 1, 4),
            (32, 2, 4),
            (128, 3, 4),
            (256, 3, 20),
        ] {
            fs::write(&scale, gain.to_string()).unwrap();
            assert_eq!(actual(), format!("{cfg1} {cfg2} {atime}\n"));
            assert_eq!(fs::read_to_string(&scale).unwrap(), format!("{gain}\n"));
            assert_eq!(
                fs::read_to_string(&time).unwrap(),
                format!("0.{ms:03}000\n")
            );
        }
    }
    assert_eq!(actual(), "3 20 255\n");
    println!("LIGHT-REGISTERS gains=6 times=6 pairs=36");
    const EIO: i32 = 5;
    const EINVAL: i32 = 22;
    const EREMOTEIO: i32 = 121;
    let inject = |index: u8| fs::write("/sys/devices/light-lab/fail", index.to_string()).unwrap();
    let sample = |gain, us| {
        let reading = light::read(&tree).unwrap();
        assert_eq!(reading.settings.calibscale, gain);
        assert_eq!(reading.settings.integration_us, us);
        assert_eq!((reading.visible_raw, reading.infrared_raw), (1234, 5678));
    };
    let failed = |errno| {
        let Error::Io(_, error) = light::read(&tree).unwrap_err() else {
            panic!("expected an IIO read error");
        };
        assert_eq!(error.raw_os_error(), Some(errno));
    };
    let ch0 = base.join("in_intensity0_raw");
    let ch1 = base.join("in_intensity1_raw");
    fs::write(&time, "0.003000").unwrap();
    sample(256, 3000);
    for (attribute, new, retry, good) in [
        (&scale, "32", &time, "0.003000"),
        (&time, "0.010000", &scale, "256"),
    ] {
        for step in 1..=8 {
            inject(step);
            assert_eq!(
                fs::write(attribute, new).unwrap_err().raw_os_error(),
                Some(EREMOTEIO)
            );
            for path in [&scale, &time, &ch0, &ch1] {
                assert_eq!(
                    fs::read(path).unwrap_err().raw_os_error(),
                    Some(EIO),
                    "{path:?} step {step}"
                );
            }
            failed(EIO);
            fs::write(retry, good).unwrap();
            assert_eq!(actual(), "3 20 0\n");
            sample(256, 3000);
        }
    }
    fs::write(&scale, "32").unwrap();
    fs::write(&time, "0.010000").unwrap();
    sample(32, 10000);
    assert_eq!(
        fs::write(&time, "0.010001").unwrap_err().raw_os_error(),
        Some(EINVAL)
    );
    assert_eq!(actual(), "2 4 2\n");
    sample(32, 10000);
    for index in [9, 10] {
        inject(index);
        failed(EREMOTEIO);
        sample(32, 10000);
    }
    println!("LIGHT-PASS settings=16 channels=2 recovered=18");
}

use opendot_peripherals::{Error, files::Tree, thermal};
use std::fs;

fn main() {
    let tree = Tree::new("/sys");
    let mut reader = thermal::Reader::default();
    let first = reader.read(&tree).unwrap();
    let base = std::path::Path::new("/sys").join(first.device);
    let diagnostics = base.join("opendot_temperatures");
    let traditional = base.join("temp");
    let set = |bits: u32| fs::write("/sys/devices/thermal-lab/faults", bits.to_string()).unwrap();
    let zone = || {
        fs::read_to_string(&traditional)
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap()
    };
    let good = [33625, 32399, 31173, 29947, 28720, 27494];
    assert_eq!(first.millidegrees, good[0]);
    for mut pattern in 1..3_u32.pow(6) {
        let mut values = good;
        let mut mask = 0;
        for (i, temp) in values.iter_mut().enumerate() {
            let code = pattern % 3;
            pattern /= 3;
            if code != 0 {
                mask |= 1 << (i + if code == 1 { 0 } else { 6 });
                *temp = -274000;
            }
        }
        set(mask);
        let text = values.map(|t| t.to_string()).join(" ");
        assert_eq!(
            fs::read_to_string(&diagnostics).unwrap(),
            format!("{text}\n")
        );
        if values == [-274000; 6] {
            assert_eq!(fs::read(&traditional).unwrap_err().raw_os_error(), Some(61));
        } else {
            assert_eq!(zone(), values.into_iter().max().unwrap());
        }
        assert!(matches!(reader.read(&tree), Err(Error::Invalid(..))));
        set(0);
        assert_eq!(reader.read(&tree).unwrap().millidegrees, good[0]);
    }
    set(4096);
    assert_eq!(zone(), 109925);
    assert_eq!(reader.read(&tree).unwrap().millidegrees, 109925);
    set(4098);
    assert_eq!(zone(), 109925);
    assert!(matches!(reader.read(&tree), Err(Error::Invalid(..))));
    set(0);
    assert_eq!(zone(), good[0]);
    println!("THERMAL-PASS invalid=728 recovered=728 hot=2");
}

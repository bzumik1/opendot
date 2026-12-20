use std::{
    fs,
    io::{BufRead, BufReader, Lines},
    process::{ChildStdout, Command, Stdio},
};

fn expect(lines: &mut Lines<BufReader<ChildStdout>>, expected: &str) {
    assert_eq!(lines.next().unwrap().unwrap(), expected);
}

fn inspect(attempts: usize) {
    for index in 0..12 {
        let path = format!("/sys/class/leds/lp5036:ledmod_{index}");
        assert!(
            fs::canonicalize(&path)
                .unwrap()
                .starts_with("/sys/devices/platform/lp50xx")
        );
        let applied = fs::read_to_string(format!("{path}/applied")).unwrap();
        let calls = if index == 5 { attempts } else { 0 };
        assert_eq!(applied, format!("0 0 0 0 {calls} 0\n"));
    }
}

#[derive(PartialEq)]
enum Trial {
    Action,
    Unchanged,
    Red,
}

fn trial(trial: Trial) {
    let change = trial == Trial::Red;
    let initial = usize::from(change);
    super::send(if change { "mute" } else { "open" });
    let mut child = Command::new("/bench-ring")
        .current_dir("/")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    expect(
        &mut lines,
        &format!("sample=0 switch={initial} chip=lp5036 sysfs_nonzero=0 sysfs_red_only=0"),
    );
    if trial == Trial::Action {
        super::send("down");
        super::send("up");
        assert!(lines.next().is_none());
        assert_eq!(child.wait().unwrap().code(), Some(1));
        return;
    }
    for step in 0..2 {
        let level = (initial + step + 1) % 2;
        super::send("mute-down");
        super::send(if level == 1 { "mute" } else { "open" });
        let red = usize::from(change && step == 0);
        if change {
            let path = "/sys/class/leds/lp5036:ledmod_5";
            fs::write(format!("{path}/multi_intensity"), format!("0 {red} 0")).unwrap();
            fs::write(format!("{path}/brightness"), red.to_string()).unwrap();
        }
        super::send("mute-up");
        expect(
            &mut lines,
            &format!(
                "sample={} switch={} chip=lp5036 sysfs_nonzero={red} sysfs_red_only={red}",
                step + 1,
                level
            ),
        );
    }
    expect(
        &mut lines,
        &format!(
            "complete sysfs_changed={} sysfs_unrestored=0 polarity=unknown",
            usize::from(change)
        ),
    );
    assert!(lines.next().is_none());
    assert!(child.wait().unwrap().success());
}

pub fn run() {
    inspect(0);
    trial(Trial::Action);
    inspect(0);
    trial(Trial::Unchanged);
    inspect(0);
    trial(Trial::Red);
    super::send("open");
    inspect(4);
    println!("INPUT-RING taps=4 unchanged=1 changed=1 restored=1 probe_writes=0 refused=1");
}

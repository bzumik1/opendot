use super::*;
use bootctl::RunningSystem;

const WRITES: usize = 6;
const CASES: usize = WRITES * TORN.len();
const HOUR: Duration = Duration::from_secs(3600);

fn case(index: usize) -> (Slot, usize, &'static str) {
    assert!(index < CASES);
    let mode = index % TORN.len();
    let page = index / TORN.len();
    (Slot::ALL[(mode + page) % 2], page + 1, TORN[mode])
}

fn count() -> usize {
    nand::log()
        .iter()
        .filter(|op| op.class == "data" && op.volume == i64::from(ID))
        .inspect(|op| assert_eq!(op.len, PAGE as usize))
        .count()
}

fn scan(
    dir: &Path,
    rig: &Rig,
    current: &RunningSystem,
    elapsed: Duration,
    uptime: Duration,
    opened: impl FnOnce(),
) -> bool {
    let fits = Plan {
        packages: if current.boot().slot == Slot::A {
            [rig.active, rig.old]
        } else {
            [rig.old, rig.active]
        },
        approver: &keys().1,
        list: &rig.dir.join("approved"),
    };
    let mut time = sample(current);
    time.epoch_seconds += elapsed.as_secs() as u32;
    poll(dir, Some(time), uptime, current, fits, || {
        opened();
        Ok(())
    })
    .unwrap()
}

fn initial(dir: &Path, rig: &Rig, current: &RunningSystem) {
    assert!(checkpoint(dir).is_none());
    assert!(scan(
        dir,
        rig,
        current,
        Duration::ZERO,
        Duration::ZERO,
        || {}
    ));
}

fn cut(index: usize, old: Package, new: Package) -> ! {
    let (slot, nth, mode) = case(index);
    prepare();
    let rig = Rig::on_formatted(old, new, slot.other());
    let current = rig.power_on().running().unwrap();
    assert_eq!(current.boot().slot, slot);
    let dir = Path::new("/dev/shm/schedule");
    fs::create_dir(dir).unwrap();
    mount(dir, 0);
    initial(dir, &rig, &current);
    let previous = checkpoint(dir).unwrap().1;
    let reference = Path::new("/dev/shm/reference");
    fs::create_dir(reference).unwrap();
    initial(reference, &rig, &current);
    assert_eq!(checkpoint(reference).unwrap().1, previous);
    let mut attempt = vec![];
    assert!(scan(
        reference,
        &rig,
        &current,
        Duration::ZERO,
        WEEK,
        || {
            attempt = checkpoint(reference).unwrap().1;
        }
    ));
    let success = checkpoint(reference).unwrap().1;
    assert_eq!(seconds(&attempt, 32), seconds(&success, 16));
    assert_eq!(
        seconds(&success, 16),
        seconds(&previous, 16) + WEEK.as_secs()
    );
    let kernel = fs::read_to_string(KERNEL_BOOT).unwrap();
    nand::settle();
    let state = format!(
        "{} {} {} {} {} {}",
        index + 1,
        kernel.trim(),
        protected(),
        hex(&previous),
        hex(&attempt),
        hex(&success)
    );
    fs::write(STATE, &state).unwrap();
    assert_eq!(fs::read_to_string(STATE).unwrap(), state);
    nand::ctl("logreset");
    println!(
        "LAB weeklywrite cut={} slot={slot} write={nth} mode={mode}",
        index + 1
    );
    nand::ctl(&format!("arm reset data {nth} {mode} 1 {ID}"));
    scan(dir, &rig, &current, Duration::ZERO, WEEK, || {
        assert!(nth > 3);
        assert_eq!(count(), 3);
        assert_eq!(checkpoint(dir).unwrap().1, attempt);
    });
    panic!("write {nth} did not trigger a reset");
}

fn recover(step: usize, mut fields: std::str::SplitWhitespace<'_>, old: Package, new: Package) {
    let (slot, nth, mode) = case(step - 1);
    assert_ne!(
        fields.next().unwrap(),
        fs::read_to_string(KERNEL_BOOT).unwrap().trim()
    );
    let digest = fields.next().unwrap();
    let [previous, attempt, success] =
        std::array::from_fn(|_| bootctl::identity::unhex::<72>(fields.next().unwrap()).unwrap());
    assert!(fields.next().is_none());
    nand::attach();
    nand::settle();
    assert_eq!(protected(), digest);
    let rig = Rig::resumed([old, new, old], slot.other(), "/device-recovered");
    fs::write(rig.dir.join("boots"), (200 + step).to_string()).unwrap();
    let current = rig.power_on().running().unwrap();
    assert_eq!(current.boot().slot, slot);
    assert_eq!(*current.build(), old.identity);
    assert_ne!(current.boot_id(), &previous[40..56]);
    let dir = Path::new("/dev/shm/recovered");
    fs::create_dir(dir).unwrap();
    mount(dir, 0);
    let saved = checkpoint(dir).expect("lost weekly checkpoint").1;
    let (name, delay) = if saved == previous {
        assert!(nth <= 3);
        ("previous", Duration::ZERO)
    } else if saved == attempt {
        ("attempt", HOUR)
    } else {
        assert_eq!(saved, success);
        assert!(nth > 3);
        ("success", WEEK)
    };
    if mode == "full" && nth.is_multiple_of(3) {
        assert_eq!(name, if nth == 3 { "attempt" } else { "success" });
    }
    if !delay.is_zero() {
        assert!(!scan(dir, &rig, &current, WEEK, Duration::ZERO, || panic!(
            "early scan"
        )));
        let anchor = checkpoint(dir).unwrap();
        assert!(!scan(
            dir,
            &rig,
            &current,
            WEEK * 100,
            delay - Duration::from_nanos(1),
            || panic!("early retry")
        ));
        assert_eq!(checkpoint(dir).unwrap(), anchor);
    }
    assert!(scan(dir, &rig, &current, WEEK, delay, || {}));
    let done = checkpoint(dir).unwrap().1;
    assert_eq!(seconds(&done, 16), seconds(&success, 16) + delay.as_secs());
    assert_eq!(seconds(&done, 32), 0);
    assert_eq!(&done[40..56], current.boot_id());
    assert!(!dir.join("weekly.new").try_exists().unwrap());
    unmount(dir);
    outage();
    mount(dir, 0);
    assert_eq!(checkpoint(dir).unwrap().1, done);
    unmount(dir);
    nand::settle();
    assert_eq!(protected(), digest);
    println!(
        "LAB weeklywrite recovered={step} state={name} delay={}",
        delay.as_secs()
    );
}

pub fn weekly_write() {
    let old = real("old");
    let new = real("new");
    let progress = fs::read_to_string(STATE).unwrap();
    let mut fields = progress.split_whitespace();
    let step = fields
        .next()
        .map(|n| n.parse::<usize>().unwrap())
        .unwrap_or(0);
    if step != 0 {
        recover(step, fields, old, new);
    }
    if step < CASES {
        cut(step, old, new);
    }
    println!(
        "LAB weeklywrite ok resets={CASES} writes={WRITES} modes={}",
        TORN.len()
    );
}

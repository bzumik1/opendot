use security_fuzz::{
    TARGETS,
    corpus::{hex, read},
    mutate::{Random, input},
};
use std::{
    panic::catch_unwind,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

const WORKERS: usize = 4;

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |text| text.parse().expect(name))
}

#[test]
fn mutated_seeds_pass() {
    let rounds = setting("SECURITY_FUZZ_ROUNDS", 400);
    let start = setting("SECURITY_FUZZ_SEED", 1);
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    let work = || {
        while let Some(target) = TARGETS.get(next.fetch_add(1, Ordering::Relaxed)) {
            let seeds: Vec<_> = read(target.name)
                .unwrap()
                .into_iter()
                .map(|seed| seed.data)
                .collect();
            let name = target.name.bytes().fold(start, |sum, byte| {
                sum.wrapping_mul(0x100_0000_01b3) ^ u64::from(byte)
            });
            let mut random = Random::new(name);
            for _ in 0..rounds {
                let data = input(&mut random, &seeds, target.longest);
                if catch_unwind(|| target.check(&data)).is_err() {
                    let line = format!("{} {}", target.name, hex(&data));
                    failed.lock().unwrap().push(line);
                    break;
                }
            }
        }
    };
    thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(work);
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn the_same_seed_gives_the_same_inputs() {
    let seeds = [b"one".to_vec(), b"another".to_vec()];
    let run = || {
        let mut random = Random::new(7);
        let make = |_| input(&mut random, &seeds, 64);
        (0..500).map(make).collect::<Vec<_>>()
    };
    let inputs = run();
    assert_eq!(inputs, run());
    assert!(inputs.iter().all(|data| data.len() <= 64));
}

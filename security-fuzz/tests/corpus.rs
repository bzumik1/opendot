use security_fuzz::{
    TARGETS,
    corpus::{folder, hex, read},
};
use std::{collections::BTreeSet, fs, panic::catch_unwind};

#[test]
fn every_seed_file_belongs_to_a_target() {
    let names: BTreeSet<_> = TARGETS
        .iter()
        .map(|target| target.name.to_owned())
        .collect();
    assert_eq!(names.len(), TARGETS.len(), "two targets share a name");
    let files: BTreeSet<_> = fs::read_dir(folder())
        .unwrap()
        .map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            name.strip_suffix(".txt").expect("a seed file").to_owned()
        })
        .collect();
    assert_eq!(files, names);
}

#[test]
fn every_seed_passes() {
    let mut failed = Vec::new();
    for target in TARGETS {
        for seed in read(target.name).unwrap() {
            let (name, data) = (&seed.name, &seed.data);
            assert!(
                data.len() <= target.longest,
                "{}: {name} is cut",
                target.name
            );
            if catch_unwind(|| target.check(data)).is_err() {
                failed.push(format!("{} {name} {}", target.name, hex(data)));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

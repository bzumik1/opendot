use opendot_flasher::api::{
    Action, Back, Backend, KeyMode, LinkKind, Mode, Play, Scenario, StepInput, Stop, Trouble,
};
use opendot_flasher::core::plan::{Plan, StepKind};
use opendot_flasher::demo::Demo;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

fn demo(scenario: Scenario) -> Demo {
    Demo::open(&std::env::temp_dir(), Duration::ZERO, scenario).unwrap()
}

fn play(demo: &Demo, play: Play) -> Option<String> {
    demo.act(Action::Demo { play }).unwrap()
}

fn link(demo: &Demo, flasher: bool) -> Result<(), Stop> {
    let link = LinkKind::Fastboot;
    demo.act(Action::Link { link })?;
    if flasher {
        demo.act(Action::Boot)?;
        let link = LinkKind::Serial;
        demo.act(Action::Link { link })?;
    }
    Ok(())
}

fn step(demo: &Demo, input: StepInput) -> Result<(), Stop> {
    let at = demo.snapshot().at;
    demo.act(Action::Step { at, input }).map(|_| ())
}

fn next(demo: &Demo) -> Result<(), Stop> {
    let plan = Plan::shipped();
    let now = demo.snapshot();
    let own = plan.step_at(now.position, now.pair).clone();
    let mut input = StepInput::default();
    match own.kind {
        StepKind::Confirm => input.confirm = own.confirm.unwrap(),
        StepKind::Report => {
            input.report = play(demo, Play::Answer);
            input.cut = own.cold;
        }
        StepKind::Extract | StepKind::Copy => {}
        StepKind::Package => {
            play(demo, Play::Files);
            let state = demo.snapshot();
            input.version_a = Some(state.versions[0].clone());
            input.version_b = Some(state.versions[1].clone());
            let published = state.demo.unwrap().published;
            input.uboot_sha_a = Some(published.a);
            input.uboot_sha_b = Some(published.b);
        }
        StepKind::Keys => {
            if now.keys.is_none() {
                demo.act(Action::Keys {
                    at: now.at,
                    mode: KeyMode::Import,
                    phrase: None,
                })?;
            }
            input.mac = now.demo.map(|state| state.mac);
            input.name = Some("kitchen".to_owned());
        }
        StepKind::Dryrun => link(demo, false)?,
        _ if now.link != LinkKind::Serial => {
            if !now.flasher {
                play(demo, Play::Files);
            }
            link(demo, true)?;
        }
        _ => {}
    }
    step(demo, input)
}

fn drive(demo: &Demo, until: &str) {
    while demo.snapshot().at != format!("forward/{until}") {
        let at = demo.snapshot().at;
        assert_ne!(at, "forward/adopt", "{until} was passed");
        if let Err(stop) = next(demo) {
            panic!("{at}: {stop}");
        }
    }
}

fn go_back(demo: &Demo) {
    let phrase = Some("GO BACK".to_owned());
    let act = |input| {
        let at = demo.snapshot().at;
        demo.act(Action::Rollback { at, input })
    };
    act(StepInput {
        phrase,
        ..StepInput::default()
    })
    .unwrap();
    if demo.snapshot().link != LinkKind::Serial {
        link(demo, true).unwrap();
    }
    act(StepInput::default()).unwrap();
    assert_eq!(demo.snapshot().rollback, Some(Back::Check));
    act(StepInput {
        report: play(demo, Play::Answer),
        cut: true,
        ..StepInput::default()
    })
    .unwrap();
}

#[test]
fn the_whole_installation_runs_in_the_demo() {
    let demo = demo(Scenario::Ready);
    drive(&demo, "adopt");
    let now = demo.snapshot();
    assert!(now.pair && now.error.is_none());
    assert!(demo.act(Action::Reveal).unwrap().is_some());
    assert!(!now.folder.contains('/') && !now.second.unwrap().contains('/'));
}

#[test]
fn the_way_back_brings_every_volume_back() {
    for until in ["cold-a", "fit-1", "adopt"] {
        let demo = demo(Scenario::Ready);
        let echo = demo.echo();
        let settings = echo.settings();
        drive(&demo, until);
        echo.power();
        go_back(&demo);
        let now = demo.snapshot();
        assert_eq!((now.mode, now.rollback), (Mode::Rollback, Some(Back::Done)));
        for (name, data) in &echo.samples().volumes {
            assert_eq!(echo.volume(name).as_ref(), Some(data), "{name}");
        }
        assert_eq!(echo.settings(), settings);
    }
}

#[test]
fn a_power_cut_a_flipped_bit_and_a_start_of_copy_b_can_be_shown() {
    let demo = demo(Scenario::Ready);
    let trouble = |trouble| play(&demo, Play::Trouble { trouble });
    drive(&demo, "attach-4");
    link(&demo, true).unwrap();
    step(&demo, StepInput::default()).unwrap();
    trouble(Some(Trouble::Cut));
    let stop = step(&demo, StepInput::default()).unwrap_err();
    assert_eq!(stop.code, "E_LINK");
    assert!(demo.echo().volume("uboot_a").is_none());
    trouble(Some(Trouble::Flip));
    link(&demo, true).unwrap();
    let stop = step(&demo, StepInput::default()).unwrap_err();
    assert_eq!(stop.code, "E_FLASH");
    drive(&demo, "fit-1");
    trouble(Some(Trouble::CopyB));
    let report = play(&demo, Play::Answer);
    let stop = step(
        &demo,
        StepInput {
            report,
            cut: true,
            ..StepInput::default()
        },
    )
    .unwrap_err();
    assert!(stop.text.contains("copy B"), "{stop}");
}

#[test]
fn a_restart_gives_a_new_session_and_the_end_leaves_nothing() {
    let demo = demo(Scenario::Ready);
    drive(&demo, "backup");
    let (nonce, seen) = (demo.snapshot().nonce, demo.wait(0, Duration::ZERO));
    let scenario = Scenario::Ready;
    play(&demo, Play::Restart { scenario });
    assert!(demo.wait(0, Duration::ZERO) > seen);
    assert_eq!(demo.snapshot().at, "forward/preflight");
    assert_ne!(demo.snapshot().nonce, nonce);
    let dir = demo.dir().to_path_buf();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    drop(demo);
    assert!(!dir.exists());
}

#[test]
fn keys_made_here_go_with_a_list_signed_by_them() {
    let demo = demo(Scenario::Ready);
    drive(&demo, "keys");
    let phrase = Some("NO CONTROLLER".to_owned());
    demo.act(Action::Keys {
        at: demo.snapshot().at,
        mode: KeyMode::Generate,
        phrase,
    })
    .unwrap();
    play(&demo, Play::Files);
    next(&demo).unwrap();
    assert_eq!(demo.snapshot().at, "forward/attach-1");
}

struct Program(Child);

impl Program {
    fn start(scratch: &Path, out: Stdio) -> Program {
        fs::create_dir(scratch).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_opendot-flasher"))
            .args(["--demo", "--no-open"])
            .env("TMPDIR", scratch)
            .stdin(Stdio::null())
            .stdout(out)
            .spawn()
            .unwrap();
        Program(child)
    }

    fn end(&mut self, signal: libc::c_int) -> ExitStatus {
        assert_eq!(unsafe { libc::kill(self.0.id() as i32, signal) }, 0);
        within("the end of the program", || self.0.try_wait().unwrap())
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn within<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < end, "{what} did not come");
        std::thread::sleep(Duration::from_micros(200));
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("opendot-demo-{name}-{}", std::process::id()))
}

fn entries(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
}

#[test]
fn every_way_to_end_the_program_removes_the_folder_of_the_demo() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        let scratch = scratch(&format!("ready-{signal}"));
        let mut program = Program::start(&scratch, Stdio::piped());
        let mut lines = BufReader::new(program.0.stdout.take().unwrap()).lines();
        assert!(lines.any(|line| line.unwrap().starts_with("Keep this window open")));
        assert_eq!(entries(&scratch), 1);
        drop(lines);
        program.end(signal);
        assert_eq!(entries(&scratch), 0, "{signal}");
        fs::remove_dir(&scratch).unwrap();
    }
}

#[test]
fn a_signal_while_the_demo_starts_leaves_nothing_behind() {
    let signals = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];
    for (round, signal) in signals.into_iter().cycle().take(9).enumerate() {
        let scratch = scratch(&format!("early-{round}"));
        let mut program = Program::start(&scratch, Stdio::null());
        within("the folder of the demo", || {
            (entries(&scratch) > 0).then_some(())
        });
        assert!(program.end(signal).success(), "{signal}");
        assert_eq!(entries(&scratch), 0, "{signal}");
        fs::remove_dir(&scratch).unwrap();
    }
}

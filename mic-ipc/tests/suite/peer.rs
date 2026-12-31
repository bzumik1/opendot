use std::error::Error;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use mic_ipc::frame::{FrameError, Kind};
use mic_ipc::{Cause, Client, Config, Fault, Identity, Output};

use crate::support::{Audio, Outcome, config, gone, ready_pid, signal, wait_ready, wait_until};

const BLOCK: Duration = Duration::from_millis(20);
const MAX_SKIPPED: usize = 3;

fn send_past_skipped(audio: &mut Audio, client: &mut Client) -> Output {
    let mut output = audio.send(client);
    for _ in 0..MAX_SKIPPED {
        if output != Output::Silence {
            break;
        }
        assert!(audio.is_zero());
        sleep(BLOCK);
        output = audio.send(client);
    }
    output
}

fn peer(args: &[&str]) -> Result<Config, Box<dyn Error>> {
    let test = std::env::current_exe()?;
    let program = test
        .ancestors()
        .map(|parent| parent.join("examples/faulty_peer"))
        .find(|program| program.is_file())
        .ok_or("the example faulty_peer is not built")?;
    Ok(config(&program, args))
}

fn frame_faults(expected: Kind, long: u32) -> Vec<(&'static str, Cause)> {
    let other = if expected == Kind::Pong {
        Kind::MuteReset
    } else {
        Kind::Pong
    };
    let frame = Cause::Frame;
    vec![
        ("magic", frame(FrameError::Magic)),
        ("version", frame(FrameError::Version(0x41))),
        ("kind", frame(FrameError::Kind(expected.code() ^ 0x40))),
        ("reserved", frame(FrameError::Reserved)),
        ("checksum", frame(FrameError::Checksum)),
        ("corrupt", frame(FrameError::Checksum)),
        ("oversized", frame(FrameError::Length(u32::MAX))),
        ("long", frame(FrameError::Length(long))),
        ("sequence", frame(FrameError::Sequence(2))),
        ("swapped", frame(FrameError::Unexpected(other))),
        ("truncated", Cause::Closed),
        ("exit", Cause::Closed),
    ]
}

#[test]
fn well_behaved_peer_streams_and_resets() -> Outcome {
    let mut client = Client::start(peer(&[])?)?;
    let mut audio = Audio::silent();
    let pid = ready_pid(&client)?;
    assert_eq!(audio.send(&mut client), Output::Silence);
    assert!(audio.is_zero());
    for round in 1..=5 {
        client.gate_opened();
        wait_ready(&client)?;
        for _ in 0..10 {
            assert_eq!(audio.send(&mut client), Output::Clean);
            assert!(audio.clean.iter().all(|sample| *sample == 0x4321));
        }
        client.gate_closed();
        client.gate_closed();
        assert_eq!(audio.send(&mut client), Output::Silence);
        assert!(audio.is_zero());
        wait_until("the reset is acknowledged", || {
            client.status().resets == round
        })?;
    }
    let status = client.status();
    assert_eq!((status.starts, status.faults), (1, 0));
    assert_eq!(status.pid, Some(pid));
    drop(client);
    wait_until("the helper is reaped", || gone(pid))
}

#[test]
fn bad_audio_replies_give_silent_bypass_and_a_new_helper() -> Outcome {
    for (fault, cause) in frame_faults(Kind::AudioPcm, 642) {
        let cause = match cause {
            Cause::Frame(FrameError::Sequence(_)) => Cause::Frame(FrameError::Sequence(4)),
            cause => cause,
        };
        let mut client = Client::start(peer(&["audio", fault])?)?;
        let mut audio = Audio::silent();
        let pid = ready_pid(&client)?;
        client.gate_opened();
        assert_eq!(audio.send(&mut client), Output::Bypass, "{fault}");
        assert!(audio.is_zero(), "{fault}");
        assert_eq!(
            client.status().last_fault,
            Some(Fault::Process(cause)),
            "{fault}"
        );
        wait_until("the old helper is reaped", || gone(pid))?;
        wait_until("a new helper is ready", || {
            let status = client.status();
            status.ready && status.starts == 2
        })?;
    }
    Ok(())
}

#[test]
fn bad_handshakes_never_become_ready() -> Outcome {
    for (fault, cause) in frame_faults(Kind::Pong, 2) {
        let mut client = Client::start(peer(&["start", fault])?)?;
        let mut audio = Audio::silent();
        client.gate_opened();
        wait_until("two attempts failed", || client.status().faults >= 2)?;
        assert_eq!(
            send_past_skipped(&mut audio, &mut client),
            Output::Bypass,
            "{fault}"
        );
        assert!(audio.is_zero(), "{fault}");
        let status = client.status();
        assert!(!status.ready, "{fault}");
        assert_eq!(status.last_fault, Some(Fault::Start(cause)), "{fault}");
    }
    Ok(())
}

#[test]
fn bad_reset_acknowledgements_replace_the_helper() -> Outcome {
    for (fault, cause) in frame_faults(Kind::MuteReset, 2) {
        let cause = match cause {
            Cause::Frame(FrameError::Sequence(_)) => Cause::Frame(FrameError::Sequence(5)),
            cause => cause,
        };
        let mut client = Client::start(peer(&["reset", fault])?)?;
        let mut audio = Audio::silent();
        let pid = ready_pid(&client)?;
        client.gate_opened();
        assert_eq!(audio.send(&mut client), Output::Clean, "{fault}");
        client.gate_closed();
        wait_until("a new helper is ready", || {
            let status = client.status();
            status.ready && status.starts == 2
        })?;
        assert!(gone(pid), "{fault}");
        let status = client.status();
        assert_eq!(status.last_fault, Some(Fault::Reset(cause)), "{fault}");
        assert_eq!(status.resets, 0, "{fault}");
        client.gate_opened();
        assert_eq!(audio.send(&mut client), Output::Clean, "{fault}");
    }
    Ok(())
}

#[test]
fn unrequested_bytes_are_never_taken_for_audio() -> Outcome {
    let mut client = Client::start(peer(&["audio", "extra"])?)?;
    let mut audio = Audio::silent();
    wait_ready(&client)?;
    client.gate_opened();
    assert_eq!(audio.send(&mut client), Output::Clean);
    assert_eq!(audio.send(&mut client), Output::Bypass);
    assert!(audio.is_zero());
    assert_eq!(
        client.status().last_fault,
        Some(Fault::Process(Cause::Frame(FrameError::Magic)))
    );
    Ok(())
}

#[test]
fn one_deadline_covers_the_whole_exchange() -> Outcome {
    for fault in ["silent", "dribble"] {
        let mut config = peer(&["audio", fault])?;
        config.block_deadline = Duration::from_millis(60);
        let mut client = Client::start(config)?;
        let mut audio = Audio::silent();
        let pid = ready_pid(&client)?;
        client.gate_opened();
        let begin = Instant::now();
        assert_eq!(audio.send(&mut client), Output::Bypass, "{fault}");
        let took = begin.elapsed();
        assert!(audio.is_zero(), "{fault}");
        assert!(took >= Duration::from_millis(59), "{fault}: {took:?}");
        assert!(took < Duration::from_secs(1), "{fault}: {took:?}");
        assert_eq!(
            client.status().last_fault,
            Some(Fault::Process(Cause::Timeout)),
            "{fault}"
        );
        wait_until("the slow helper is reaped", || gone(pid))?;
    }
    Ok(())
}

#[test]
fn peer_that_is_silent_at_start_is_killed_and_replaced() -> Outcome {
    for fault in ["silent", "dribble"] {
        let mut config = peer(&["start", fault])?;
        config.start_deadline = Duration::from_millis(80);
        let begin = Instant::now();
        let mut client = Client::start(config)?;
        let mut audio = Audio::silent();
        client.gate_opened();
        wait_until("two attempts failed", || client.status().faults >= 2)?;
        assert!(begin.elapsed() >= Duration::from_millis(160), "{fault}");
        assert!(begin.elapsed() < Duration::from_secs(5), "{fault}");
        assert_eq!(
            send_past_skipped(&mut audio, &mut client),
            Output::Bypass,
            "{fault}"
        );
        assert!(audio.is_zero(), "{fault}");
        let status = client.status();
        assert_eq!(status.last_fault, Some(Fault::Start(Cause::Timeout)));
        assert!(!status.ready, "{fault}");
        assert!(status.starts >= 2, "{fault}");
        wait_until("a silent helper is reaped by signal", || {
            client
                .status()
                .last_exit
                .is_some_and(|exit| exit.signal() == Some(9))
        })?;
    }
    Ok(())
}

#[test]
fn helper_killed_during_a_reset_is_replaced_before_audio_returns() -> Outcome {
    let mut client = Client::start(peer(&["reset", "silent"])?)?;
    let mut audio = Audio::silent();
    let pid = ready_pid(&client)?;
    client.gate_opened();
    assert_eq!(audio.send(&mut client), Output::Clean);
    client.gate_closed();
    client.gate_opened();
    assert_eq!(audio.send(&mut client), Output::Silence);
    signal("KILL", pid)?;
    wait_until("a new helper is ready", || {
        let status = client.status();
        status.ready && status.starts == 2
    })?;
    assert!(gone(pid));
    let status = client.status();
    assert_eq!(status.last_fault, Some(Fault::Reset(Cause::Closed)));
    assert_eq!(status.resets, 0);
    assert_eq!(audio.send(&mut client), Output::Clean);
    Ok(())
}

#[test]
fn helper_without_an_acknowledgement_is_killed_with_no_further_call() -> Outcome {
    let mut config = peer(&["reset", "silent"])?;
    config.reset_deadline = Duration::from_millis(100);
    let mut client = Client::start(config)?;
    let mut audio = Audio::silent();
    let pid = ready_pid(&client)?;
    client.gate_opened();
    assert_eq!(audio.send(&mut client), Output::Clean);
    let begin = Instant::now();
    client.gate_closed();
    assert!(begin.elapsed() < Duration::from_millis(80));
    wait_until("the helper is reaped", || gone(pid))?;
    assert!(begin.elapsed() >= Duration::from_millis(99));
    assert!(begin.elapsed() < Duration::from_secs(2));
    Ok(())
}

#[test]
fn reopened_gate_stays_silent_until_the_reset_is_acknowledged() -> Outcome {
    let mut client = Client::start(peer(&[])?)?;
    let mut audio = Audio::silent();
    let pid = ready_pid(&client)?;
    client.gate_opened();
    assert_eq!(audio.send(&mut client), Output::Clean);
    signal("STOP", pid)?;
    client.gate_closed();
    client.gate_opened();
    for _ in 0..20 {
        assert_eq!(audio.send(&mut client), Output::Silence);
        assert!(audio.is_zero());
    }
    client.gate_closed();
    client.gate_opened();
    signal("CONT", pid)?;
    wait_ready(&client)?;
    assert_eq!(audio.send(&mut client), Output::Clean);
    assert_eq!(client.status().resets, 1);
    assert_eq!(client.status().pid, Some(pid));
    Ok(())
}

#[test]
fn helper_that_dies_between_reference_and_audio_is_a_fault() -> Outcome {
    let mut client = Client::start(peer(&["reference", "exit"])?)?;
    let mut audio = Audio::silent();
    wait_ready(&client)?;
    client.gate_opened();
    assert_eq!(audio.send(&mut client), Output::Bypass);
    assert!(audio.is_zero());
    wait_until("the exit status is known", || {
        client
            .status()
            .last_exit
            .is_some_and(|exit| exit.code() == Some(3))
    })
}

#[test]
fn exit_status_of_a_refusal_is_reported() -> Outcome {
    let client = Client::start(peer(&["start", "exit"])?)?;
    wait_until("the exit status is known", || {
        client
            .status()
            .last_exit
            .is_some_and(|exit| exit.code() == Some(77))
    })
}

#[test]
fn missing_program_backs_off() -> Outcome {
    let mut config = Config::new(PathBuf::from("/nonexistent/echo-micd"));
    config.retry_min = Duration::from_millis(50);
    config.retry_max = Duration::from_millis(400);
    let mut client = Client::start(config)?;
    let mut audio = Audio::silent();
    client.gate_opened();
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(audio.send(&mut client), Output::Bypass);
    assert!(audio.is_zero());
    let status = client.status();
    assert!((2..=5).contains(&status.faults), "{status:?}");
    assert_eq!(status.starts, 0);
    assert_eq!(
        status.last_fault,
        Some(Fault::Start(Cause::Spawn(std::io::ErrorKind::NotFound)))
    );
    Ok(())
}

#[test]
fn dropped_client_leaves_no_helper_in_any_state() -> Outcome {
    let mut waiting = Client::start(peer(&["reset", "silent"])?)?;
    let pid = ready_pid(&waiting)?;
    waiting.gate_opened();
    waiting.gate_closed();
    drop(waiting);
    wait_until("the helper in reset is reaped", || gone(pid))?;

    let idle = Client::start(peer(&[])?)?;
    let pid = ready_pid(&idle)?;
    drop(idle);
    wait_until("the idle helper is reaped", || gone(pid))
}

#[test]
fn root_identity_and_unusable_limits_are_refused() {
    assert_eq!(Identity::new(0, 1000), None);
    assert_eq!(Identity::new(1000, 0), None);
    assert_eq!(Identity::new(u32::MAX, 1000), None);
    assert!(Identity::new(1000, 1000).is_some());
    assert!(Client::start(Config::new("echo-micd")).is_err());
    let mut zero = Config::new("/usr/bin/echo-micd");
    zero.block_deadline = Duration::ZERO;
    assert!(Client::start(zero).is_err());
    let mut endless = Config::new("/usr/bin/echo-micd");
    endless.reset_deadline = Duration::MAX;
    assert!(Client::start(endless).is_err());
}

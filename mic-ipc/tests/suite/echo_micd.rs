use std::error::Error;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use mic_ipc::frame::{CLEAN_BYTES, HEADER_BYTES, Kind, MICS_BYTES, REFERENCE_BYTES, header};
use mic_ipc::{CLEAN_SAMPLES, Cause, Client, Config, Fault, MICROPHONES, Output, REFERENCES};

use crate::support::{
    Audio, Outcome, PATIENCE, command, config, gone, ready_pid, signal, wait_ready, wait_until,
};

const LOUD_BLOCKS: usize = 150;
const SILENT_BLOCKS: usize = 40;
const QUIET_BLOCKS: usize = 40;
const ECHO_DELAY: usize = 960;

type Block = [i16; CLEAN_SAMPLES];

fn program() -> Result<PathBuf, Box<dyn Error>> {
    Ok(std::env::var_os("ECHO_MICD")
        .ok_or("ECHO_MICD does not name the helper")?
        .into())
}

fn helper() -> Result<Config, Box<dyn Error>> {
    Ok(config(&program()?, &[]))
}

struct Room {
    noise: u64,
    played: Vec<i32>,
}

impl Room {
    fn new(seed: u64) -> Self {
        Self {
            noise: seed,
            played: vec![0; ECHO_DELAY],
        }
    }

    fn sample(&mut self, shift: u32) -> i32 {
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 7;
        self.noise ^= self.noise << 17;
        let [a, b, c, d, ..] = self.noise.to_le_bytes();
        i32::from_le_bytes([a, b, c, d]) >> shift
    }

    fn fill(&mut self, audio: &mut Audio, shift: u32) {
        let mut played = Vec::with_capacity(self.played.len());
        for frame in audio.reference.as_chunks_mut::<REFERENCES>().0 {
            let sample = self.sample(shift);
            frame.fill(sample);
            played.push(sample);
        }
        self.played.extend(played);
        for (index, frame) in audio
            .mics
            .as_chunks_mut::<MICROPHONES>()
            .0
            .iter_mut()
            .enumerate()
        {
            let echo = self.played.get(index).copied().unwrap_or_default() >> 2;
            frame.fill(echo);
        }
        let used = self.played.len().saturating_sub(ECHO_DELAY);
        self.played.drain(..used);
    }
}

fn energy(blocks: &[Block]) -> i64 {
    blocks
        .iter()
        .flatten()
        .map(|sample| i64::from(*sample) * i64::from(*sample))
        .sum()
}

fn clean(client: &mut Client, audio: &mut Audio) -> Result<Block, Box<dyn Error>> {
    match audio.send(client) {
        Output::Clean => Ok(audio.clean),
        other => Err(format!("{other:?}: {:?}", client.status()).into()),
    }
}

fn play_loud(client: &mut Client) -> Result<Vec<Block>, Box<dyn Error>> {
    let mut room = Room::new(0x9E37_79B9_7F4A_7C15);
    let mut audio = Audio::silent();
    (0..LOUD_BLOCKS)
        .map(|_| {
            room.fill(&mut audio, 4);
            clean(client, &mut audio)
        })
        .collect()
}

fn play_tail(client: &mut Client) -> Result<(Vec<Block>, Vec<Block>), Box<dyn Error>> {
    let mut audio = Audio::silent();
    let silent = (0..SILENT_BLOCKS)
        .map(|_| clean(client, &mut audio))
        .collect::<Result<_, _>>()?;
    let mut room = Room::new(0x0123_4567_89AB_CDEF);
    let quiet = (0..QUIET_BLOCKS)
        .map(|_| {
            room.fill(&mut audio, 8);
            clean(client, &mut audio)
        })
        .collect::<Result<_, _>>()?;
    Ok((silent, quiet))
}

fn started() -> Result<Client, Box<dyn Error>> {
    let mut client = Client::start(helper()?)?;
    wait_ready(&client)?;
    client.gate_opened();
    Ok(client)
}

#[test]
#[ignore = "needs ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn removes_the_echo_and_keeps_the_room() -> Outcome {
    let mut with = started()?;
    let mut without = started()?;
    let mut room = Room::new(0x9E37_79B9_7F4A_7C15);
    let mut audio = Audio::silent();
    let (mut cancelled, mut plain) = (Vec::new(), Vec::new());
    for _ in 0..2 * LOUD_BLOCKS {
        room.fill(&mut audio, 4);
        cancelled.push(clean(&mut with, &mut audio)?);
        let mut block = [0; CLEAN_SAMPLES];
        assert_eq!(
            without.process(&audio.mics, None, &mut block),
            Output::Clean
        );
        plain.push(block);
    }
    let last = |blocks: &[Block]| energy(blocks.get(LOUD_BLOCKS..).unwrap_or_default());
    let (cancelled, plain) = (last(&cancelled), last(&plain));
    println!("energy {plain} without and {cancelled} with the reference");
    assert!(plain > 0);
    assert!(cancelled < plain / 10);

    let mut voice = Room::new(0x0123_4567_89AB_CDEF);
    let mut both = Vec::new();
    for _ in 0..LOUD_BLOCKS {
        room.fill(&mut audio, 4);
        for frame in audio.mics.as_chunks_mut::<MICROPHONES>().0 {
            let sample = voice.sample(6);
            for microphone in frame {
                *microphone += sample;
            }
        }
        both.push(clean(&mut with, &mut audio)?);
    }
    println!("energy {} with another sound in the room", energy(&both));
    assert!(energy(&both) > plain / 10);
    assert_eq!(with.status().faults, 0);
    assert_eq!(without.status().faults, 0);
    Ok(())
}

#[test]
#[ignore = "needs ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn nothing_heard_before_the_gate_closed_reaches_an_output() -> Outcome {
    let mut fresh = started()?;
    let expected = play_tail(&mut fresh)?;
    assert_eq!(energy(&expected.0), 0);
    assert!(energy(&expected.1) > 0);

    let mut kept = started()?;
    assert!(energy(&play_loud(&mut kept)?) > 0);
    let leaked = play_tail(&mut kept)?;
    println!("energy {} in silence without a reset", energy(&leaked.0));
    assert!(energy(&leaked.0) > 0);
    assert_ne!(leaked.1, expected.1);

    let mut reset = started()?;
    let pid = reset.status().pid;
    for round in 1..=3 {
        assert!(energy(&play_loud(&mut reset)?) > 0);
        reset.gate_closed();
        let mut audio = Audio::silent();
        assert_eq!(audio.send(&mut reset), Output::Silence);
        assert!(audio.is_zero());
        reset.gate_opened();
        wait_ready(&reset)?;
        assert_eq!(reset.status().resets, 2 * round - 1);
        let tail = play_tail(&mut reset)?;
        assert!(tail == expected, "round {round} differs from a new helper");
        reset.gate_closed();
        reset.gate_opened();
        wait_ready(&reset)?;
    }
    let status = reset.status();
    assert_eq!((status.starts, status.faults, status.pid), (1, 0, pid));
    Ok(())
}

#[test]
#[ignore = "needs ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn killed_helper_is_replaced_by_a_clean_one() -> Outcome {
    let mut fresh = started()?;
    let expected = play_tail(&mut fresh)?;
    let mut client = started()?;
    play_loud(&mut client)?;
    let pid = ready_pid(&client)?;
    signal("KILL", pid)?;
    let mut audio = Audio::silent();
    wait_until("the client notices", || {
        audio.send(&mut client) == Output::Bypass && audio.is_zero()
    })?;
    assert_eq!(
        client.status().last_fault,
        Some(Fault::Process(Cause::Closed))
    );
    wait_until("a new helper is ready", || {
        client.status().ready && client.status().starts == 2
    })?;
    assert!(gone(pid));
    assert!(play_tail(&mut client)? == expected);
    Ok(())
}

#[test]
#[ignore = "needs ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn stopped_helper_costs_one_deadline() -> Outcome {
    let mut config = helper()?;
    config.block_deadline = Duration::from_millis(300);
    let mut client = Client::start(config)?;
    let pid = ready_pid(&client)?;
    client.gate_opened();
    let mut audio = Audio::silent();
    assert_eq!(audio.send(&mut client), Output::Clean);
    signal("STOP", pid)?;
    let begin = Instant::now();
    assert_eq!(audio.send(&mut client), Output::Bypass);
    assert!(audio.is_zero());
    assert!(begin.elapsed() < Duration::from_secs(1));
    assert_eq!(
        client.status().last_fault,
        Some(Fault::Process(Cause::Timeout))
    );
    wait_until("the stopped helper is reaped", || gone(pid))?;
    wait_ready(&client)?;
    assert_eq!(audio.send(&mut client), Output::Clean);
    Ok(())
}

#[test]
#[ignore = "needs ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn stopped_helper_does_not_survive_the_reset_deadline() -> Outcome {
    let mut config = helper()?;
    config.reset_deadline = Duration::from_millis(200);
    let mut client = Client::start(config)?;
    let pid = ready_pid(&client)?;
    client.gate_opened();
    let mut audio = Audio::silent();
    assert_eq!(audio.send(&mut client), Output::Clean);
    signal("STOP", pid)?;
    let begin = Instant::now();
    client.gate_closed();
    wait_until("the stopped helper is reaped", || gone(pid))?;
    assert!(begin.elapsed() < Duration::from_secs(2));
    assert_eq!(
        client.status().last_fault,
        Some(Fault::Reset(Cause::Timeout))
    );
    Ok(())
}

#[test]
#[ignore = "needs ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn confines_itself() -> Outcome {
    let client = Client::start(helper()?)?;
    let pid = ready_pid(&client)?;
    let limits = std::fs::read_to_string(format!("/proc/{pid}/limits"))?;
    let limit = |name: &str| {
        limits
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(|line| line.split_whitespace().take(2).collect::<Vec<_>>())
    };
    assert_eq!(limit("Max open files"), Some(vec!["1", "1"]));
    assert_eq!(limit("Max core file size"), Some(vec!["0", "0"]));
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    assert!(status.lines().any(|line| line == "NoNewPrivs:\t1"));
    assert!(std::fs::read_dir(format!("/proc/{pid}/fd")).is_err());
    Ok(())
}

#[test]
#[ignore = "needs ECHO_MICD and user namespaces, run tools/test-echo-mic-ipc.sh"]
fn refuses_root_and_capabilities() -> Outcome {
    for options in [
        &["--user", "--map-root-user"][..],
        &[
            "--user",
            "--map-user=1000",
            "--map-group=1000",
            "--keep-caps",
        ][..],
    ] {
        let (first, rest) = command(&program()?, &[]);
        let mut config = helper()?;
        config.program = "/usr/bin/unshare".into();
        config.args = options.iter().map(Into::into).collect();
        config.args.push("--".into());
        config.args.push(first.into());
        config.args.extend(rest);
        let client = Client::start(config)?;
        wait_until("the helper refused", || client.status().last_exit.is_some())?;
        let status = client.status();
        assert_eq!(
            status.last_exit.and_then(|exit| exit.code()),
            Some(77),
            "{options:?}"
        );
        assert!(!status.ready);
        assert_eq!(status.last_fault, Some(Fault::Start(Cause::Closed)));
    }
    Ok(())
}

fn spawn(stdin: Stdio, args: &[&str]) -> Result<Child, Box<dyn Error>> {
    let (first, rest) = command(&program()?, args);
    Ok(Command::new(first)
        .args(rest)
        .env_clear()
        .stdin(stdin)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?)
}

fn converse(request: &[u8]) -> Result<(Vec<u8>, Option<i32>), Box<dyn Error>> {
    let (mut ours, theirs) = UnixStream::pair()?;
    let mut child = spawn(Stdio::from(OwnedFd::from(theirs)), &[])?;
    ours.set_read_timeout(Some(PATIENCE))?;
    ours.set_write_timeout(Some(PATIENCE))?;
    let written = ours.write_all(request);
    let _ = ours.shutdown(std::net::Shutdown::Write);
    let mut reply = Vec::new();
    let mut part = [0; 4096];
    loop {
        match ours.read(&mut part) {
            Ok(0) => break,
            Ok(length) => reply.extend_from_slice(part.get(..length).unwrap_or_default()),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(error) => {
                child.kill()?;
                child.wait()?;
                return Err(format!("{error}, written: {written:?}").into());
            }
        }
    }
    Ok((reply, child.wait()?.code()))
}

fn frame(kind: Kind, sequence: u64, length: usize) -> Vec<u8> {
    let payload = vec![0; length];
    let mut bytes = header(kind, sequence, &payload)
        .unwrap_or_default()
        .to_vec();
    bytes.extend(payload);
    bytes
}

fn sealed(change: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut bytes = frame(Kind::Ping, 1, 0);
    change(&mut bytes);
    let crc = bytes
        .get(..20)
        .map(|checked| mic_ipc::frame::crc32([checked, &[]]))
        .unwrap_or_default();
    bytes.truncate(20);
    bytes.extend(crc.to_le_bytes());
    bytes
}

fn set(bytes: &mut [u8], index: usize, value: u8) {
    if let Some(byte) = bytes.get_mut(index) {
        *byte = value;
    }
}

#[test]
#[ignore = "needs ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn answers_with_the_documented_bytes() -> Outcome {
    let request = [
        frame(Kind::Ping, 1, 0),
        frame(Kind::MuteReset, 2, 0),
        frame(Kind::RefPcm, 3, REFERENCE_BYTES),
        frame(Kind::AudioPcm, 4, MICS_BYTES),
    ]
    .concat();
    let expected = [
        frame(Kind::Pong, 1, 0),
        frame(Kind::MuteReset, 2, 0),
        frame(Kind::AudioPcm, 4, CLEAN_BYTES),
    ]
    .concat();
    let (reply, code) = converse(&request)?;
    assert_eq!(code, Some(0));
    assert!(reply == expected);
    Ok(())
}

#[test]
#[ignore = "needs ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn exits_on_the_first_bad_request() -> Outcome {
    let ping = || frame(Kind::Ping, 1, 0);
    let cases = [
        ("magic", sealed(|bytes| set(bytes, 0, b'X'))),
        ("version 0", sealed(|bytes| set(bytes, 4, 0))),
        ("version 2", sealed(|bytes| set(bytes, 4, 2))),
        ("type 0", sealed(|bytes| set(bytes, 5, 0))),
        ("type 9", sealed(|bytes| set(bytes, 5, 9))),
        ("pong", sealed(|bytes| set(bytes, 5, 5))),
        ("reserved", sealed(|bytes| set(bytes, 7, 1))),
        ("first sequence", sealed(|bytes| set(bytes, 12, 2))),
        (
            "oversized audio",
            sealed(|bytes| {
                set(bytes, 5, 1);
                bytes.splice(8..12, u32::MAX.to_le_bytes());
            }),
        ),
        (
            "audio as large as clean",
            frame(Kind::AudioPcm, 1, CLEAN_BYTES),
        ),
        ("long audio", frame(Kind::AudioPcm, 1, MICS_BYTES + 4)),
        (
            "short reference",
            frame(Kind::RefPcm, 1, REFERENCE_BYTES - 4),
        ),
        ("ping with payload", frame(Kind::Ping, 1, 4)),
        ("reset with payload", frame(Kind::MuteReset, 1, 4)),
        ("checksum", {
            let mut bytes = ping();
            set(&mut bytes, 20, 0);
            bytes
        }),
        ("corrupt payload", {
            let mut bytes = frame(Kind::AudioPcm, 1, MICS_BYTES);
            set(&mut bytes, HEADER_BYTES + 1000, 1);
            bytes
        }),
        ("half a header", vec![b'O', b'D', b'M']),
        ("half a payload", {
            let mut bytes = frame(Kind::AudioPcm, 1, MICS_BYTES);
            bytes.truncate(MICS_BYTES / 2);
            bytes
        }),
        (
            "two references",
            [
                frame(Kind::RefPcm, 1, REFERENCE_BYTES),
                frame(Kind::RefPcm, 2, REFERENCE_BYTES),
            ]
            .concat(),
        ),
        (
            "reset after a reference",
            [
                frame(Kind::RefPcm, 1, REFERENCE_BYTES),
                frame(Kind::MuteReset, 2, 0),
            ]
            .concat(),
        ),
    ];
    for (name, request) in cases {
        let (reply, code) = converse(&request)?;
        assert_eq!(code, Some(65), "{name}");
        assert!(reply.is_empty(), "{name}");
    }
    let repeated = [ping(), ping()].concat();
    let (reply, code) = converse(&repeated)?;
    assert_eq!(code, Some(65));
    assert_eq!(reply, frame(Kind::Pong, 1, 0));
    Ok(())
}

#[test]
#[ignore = "needs ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn unfinished_request_ends_the_helper_after_ten_seconds() -> Outcome {
    let mut waiting = Vec::new();
    for length in [0, 3, HEADER_BYTES, HEADER_BYTES + 100] {
        let (mut ours, theirs) = UnixStream::pair()?;
        let child = spawn(Stdio::from(OwnedFd::from(theirs)), &[])?;
        ours.write_all(&frame(Kind::Ping, 1, 0))?;
        ours.read_exact(&mut [0; HEADER_BYTES])?;
        let request = frame(Kind::AudioPcm, 2, MICS_BYTES);
        ours.write_all(request.get(..length).unwrap_or_default())?;
        waiting.push((length, child, ours));
    }
    let begin = Instant::now();
    for (length, child, _ours) in waiting.iter_mut().skip(1) {
        let end = child.wait()?;
        assert_eq!(end.signal(), Some(14), "{length}");
        assert!(begin.elapsed() > Duration::from_secs(8), "{length}");
        assert!(begin.elapsed() < Duration::from_secs(20), "{length}");
    }
    for (_, mut child, ours) in waiting.drain(..1) {
        assert!(child.try_wait()?.is_none());
        drop(ours);
        assert_eq!(child.wait()?.code(), Some(0));
    }
    Ok(())
}

#[test]
#[ignore = "needs ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn runs_only_on_a_socket_and_without_arguments() -> Outcome {
    assert_eq!(spawn(Stdio::null(), &[])?.wait()?.code(), Some(64));
    assert_eq!(spawn(Stdio::piped(), &[])?.wait()?.code(), Some(64));
    let (_ours, theirs) = UnixStream::pair()?;
    let theirs = Stdio::from(OwnedFd::from(theirs));
    let mut child = spawn(theirs, &["--start-muted"])?;
    assert_eq!(child.wait()?.code(), Some(64));
    Ok(())
}

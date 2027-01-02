mod server;

use opendot_flasher::api::{Hardware, Outcome, Port, Stop, UsbPipe};
use opendot_flasher::core::bl2usb::{self, RamImage, Started};
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::plan::Plan;
use opendot_flasher::core::stop::is_link;
use opendot_flasher::hardware::{ACCESS_HINT, SystemHardware, bl2, serial};
use server::Temp;
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

const HANDSHAKE: [(u8, u8); 4] = [(0xa0, 0x5f), (0x0a, 0xf5), (0x50, 0xaf), (0x05, 0xfa)];

fn fit(versions: &[u32]) -> Vec<u8> {
    let put =
        |out: &mut Vec<u8>, value: usize| out.extend_from_slice(&(value as u32).to_be_bytes());
    let name = b"anti-rollback-version\0";
    let mut structure = Vec::new();
    put(&mut structure, 1);
    put(&mut structure, 0);
    for version in versions {
        for value in [3, 4, 0, *version as usize] {
            put(&mut structure, value);
        }
    }
    put(&mut structure, 2);
    put(&mut structure, 9);
    let strings = 40 + structure.len();
    let mut out = Vec::new();
    for value in [
        0xd00d_feed,
        strings + name.len(),
        40,
        strings,
        0,
        17,
        16,
        0,
        name.len(),
        structure.len(),
    ] {
        put(&mut out, value);
    }
    out.extend_from_slice(&structure);
    out.extend_from_slice(name);
    out
}

fn odd_image() -> Vec<u8> {
    let mut data = fit(&[2, 2]);
    let mut n = 0u32;
    while data.len() < 3 * 8192 + 1 {
        n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        data.push((n >> 16) as u8);
    }
    data.truncate(3 * 8192 + 1);
    data
}

fn image(data: &[u8]) -> Outcome<RamImage> {
    RamImage::new(data.to_vec(), &sha(data))
}

fn xor(data: &[u8]) -> [u8; 2] {
    let mut padded = data.to_vec();
    padded.resize(data.len().next_multiple_of(2), 0);
    let mut low = 0;
    let mut high = 0;
    for pair in padded.chunks(2) {
        low ^= pair[0];
        high ^= pair[1];
    }
    [high, low]
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fault {
    None,
    Silent(usize),
    Unplugged(usize),
    BrokenWrite(usize),
    Wrong(usize),
}

struct Step {
    take: Vec<u8>,
    answer: Vec<u8>,
}

struct Bl2 {
    steps: Vec<Step>,
    at: usize,
    got: Vec<u8>,
    out: VecDeque<u8>,
    fault: Fault,
    dead: bool,
    refused: bool,
    deaf: usize,
}

fn script(data: &[u8]) -> Vec<Step> {
    let step = |take: &[u8], answer: &[u8]| Step {
        take: take.to_vec(),
        answer: answer.to_vec(),
    };
    let mut steps: Vec<Step> = HANDSHAKE
        .iter()
        .map(|(take, answer)| step(&[*take], &[*answer]))
        .collect();
    steps.push(step(&[0xd7], &[0xd7]));
    for value in [0x0020_0000, data.len() as u32, 0] {
        steps.push(step(&value.to_be_bytes(), &value.to_be_bytes()));
    }
    steps.last_mut().unwrap().answer.extend_from_slice(&[0, 0]);
    let mut chunks: Vec<Step> = data.chunks(8192).map(|chunk| step(chunk, &[])).collect();
    let mut verdict = xor(data).to_vec();
    verdict.extend_from_slice(&[0, 0]);
    chunks.last_mut().unwrap().answer = verdict;
    steps.extend(chunks);
    steps.push(step(&[0xd5], &[0xd5]));
    steps.push(step(&[0xff; 4], &[0xff, 0xff, 0xff, 0xff, 0, 0]));
    steps
}

impl Bl2 {
    fn new(data: &[u8], fault: Fault) -> Bl2 {
        Bl2 {
            steps: script(data),
            at: 0,
            got: Vec::new(),
            out: VecDeque::new(),
            fault,
            dead: false,
            refused: false,
            deaf: 0,
        }
    }

    fn done(&self) -> bool {
        self.at == self.steps.len()
    }
}

impl Port for Bl2 {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        assert!(!self.dead, "written after the link was lost");
        if self.refused {
            assert_eq!(data, [0xa0], "written after a refusal");
            return Ok(());
        }
        if self.fault == Fault::BrokenWrite(self.at) {
            self.dead = true;
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if self.deaf > 0 {
            assert_eq!(data, [0xa0]);
            self.deaf -= 1;
            return Ok(());
        }
        let step = self.steps.get(self.at).expect("written after the end");
        assert_eq!(data, step.take, "step {}", self.at);
        self.got.extend_from_slice(data);
        match self.fault {
            Fault::Silent(at) if at == self.at => self.refused = true,
            Fault::Wrong(at) if at == self.at => {
                let mut answer = step.answer.clone();
                if let Some(last) = answer.last_mut() {
                    *last ^= 0x11;
                }
                self.out.extend(answer);
                self.refused = true;
            }
            _ => self.out.extend(step.answer.iter()),
        }
        self.at += 1;
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8], limit: Duration) -> io::Result<usize> {
        if matches!(self.fault, Fault::Unplugged(at) if self.at == at + 1) {
            self.dead = true;
            return Err(io::ErrorKind::NotConnected.into());
        }
        match self.out.pop_front() {
            Some(byte) => {
                buffer[0] = byte;
                Ok(1)
            }
            None => {
                std::thread::sleep(limit);
                Ok(0)
            }
        }
    }
}

fn run(port: &mut Bl2, data: &[u8]) -> Outcome<Vec<(u64, u64)>> {
    let mut told = Vec::new();
    bl2usb::send(port, &image(data).unwrap(), &mut |done, total| {
        told.push((done, total))
    })?;
    Ok(told)
}

fn refusal(port: &mut Bl2, data: &[u8]) -> Stop {
    let started = Instant::now();
    let stop = run(port, data).unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(8), "{stop}");
    stop
}

#[test]
fn an_odd_image_is_sent_byte_for_byte() {
    let data = odd_image();
    let mut port = Bl2::new(&data, Fault::None);
    let told = run(&mut port, &data).unwrap();
    assert!(port.done());
    assert!(port.out.is_empty());
    let size = data.len() as u64;
    assert_eq!(
        told,
        vec![(8192, size), (16384, size), (24576, size), (size, size)]
    );
}

#[test]
fn garbage_before_the_answer_is_skipped() {
    let data = odd_image();
    let mut port = Bl2::new(&data, Fault::None);
    port.out.extend(b"READY\0\0");
    run(&mut port, &data).unwrap();
    assert!(port.done());
}

#[test]
fn a_late_window_is_greeted_again() {
    let data = odd_image();
    let mut port = Bl2::new(&data, Fault::None);
    port.deaf = 2;
    run(&mut port, &data).unwrap();
    assert!(port.done());
}

#[test]
fn an_endless_stream_of_garbage_is_cut_off() {
    struct Noise;
    impl Port for Noise {
        fn send(&mut self, data: &[u8]) -> io::Result<()> {
            assert_eq!(data, [0xa0]);
            Ok(())
        }
        fn receive(&mut self, buffer: &mut [u8], _limit: Duration) -> io::Result<usize> {
            buffer[0] = 0x55;
            Ok(1)
        }
    }
    let data = odd_image();
    let stop = bl2usb::send(&mut Noise, &image(&data).unwrap(), &mut |_, _| {}).unwrap_err();
    assert_eq!(stop.code, "E_BL2");
}

#[test]
fn no_answer_to_the_greeting() {
    let data = odd_image();
    let mut port = Bl2::new(&data, Fault::Silent(0));
    let stop = refusal(&mut port, &data);
    assert_eq!(stop.code, "E_BL2");
    assert!(stop.text.contains("before it answered"));
}

fn stages(data: &[u8]) -> (Vec<usize>, [usize; 3]) {
    let chunks = data.chunks(8192).count();
    let last_chunk = 8 + chunks - 1;
    let mut all: Vec<usize> = (1..8).collect();
    all.extend([last_chunk, last_chunk + 1, last_chunk + 2]);
    (all, [7, last_chunk, last_chunk + 2])
}

fn started(port: &mut Bl2, data: &[u8]) -> Started {
    bl2usb::send(port, &image(data).unwrap(), &mut |_, _| {}).unwrap()
}

#[test]
fn a_lost_answer_after_the_order_to_start_is_an_unknown_start() {
    let data = odd_image();
    let last = stages(&data).1[2];
    let mut port = Bl2::new(&data, Fault::None);
    assert_eq!(started(&mut port, &data), Started::Confirmed);
    for fault in [Fault::Silent(last), Fault::Unplugged(last)] {
        let mut port = Bl2::new(&data, fault);
        assert_eq!(started(&mut port, &data), Started::Unknown, "{fault:?}");
    }
    let mut port = Bl2::new(&data, Fault::None);
    port.steps[last].answer.truncate(4);
    assert_eq!(started(&mut port, &data), Started::Unknown);
}

#[test]
fn a_byte_that_does_not_belong_in_a_later_reply_stops() {
    let data = odd_image();
    for at in stages(&data).0 {
        let mut port = Bl2::new(&data, Fault::None);
        port.steps[at].answer.insert(0, 0x77);
        assert_eq!(refusal(&mut port, &data).code, "E_BL2", "{at}");
        assert_eq!(port.at, at + 1);
    }
}

#[test]
fn silence_at_every_stage_before_the_start_ends() {
    let data = odd_image();
    let (all, statuses) = stages(&data);
    for at in all.into_iter().filter(|at| *at != statuses[2]) {
        let mut port = Bl2::new(&data, Fault::Silent(at));
        assert_eq!(refusal(&mut port, &data).code, "E_BL2", "{at}");
        assert_eq!(port.at, at + 1);
    }
}

#[test]
fn a_wrong_echo_stops() {
    let data = odd_image();
    let (all, statuses) = stages(&data);
    for at in all.into_iter().filter(|at| !statuses.contains(at)) {
        let mut port = Bl2::new(&data, Fault::Wrong(at));
        assert_eq!(refusal(&mut port, &data).code, "E_BL2", "{at}");
        assert_eq!(port.at, at + 1);
    }
}

#[test]
fn a_status_that_is_not_zero_stops() {
    let data = odd_image();
    let (_, statuses) = stages(&data);
    for (at, words) in
        statuses
            .into_iter()
            .zip(["before it was sent", "after it was sent", "order to start"])
    {
        let mut port = Bl2::new(&data, Fault::Wrong(at));
        let stop = refusal(&mut port, &data);
        assert_eq!(stop.code, "E_BL2");
        assert!(stop.text.contains(words), "{stop}");
        assert_eq!(port.at, at + 1);
    }
}

#[test]
fn a_wrong_checksum_stops() {
    let data = odd_image();
    let at = stages(&data).1[1];
    let mut port = Bl2::new(&data, Fault::None);
    port.steps[at].answer[1] ^= 1;
    port.steps[at].answer.truncate(2);
    let stop = refusal(&mut port, &data);
    assert_eq!(stop.code, "E_BL2");
    assert!(stop.text.contains("undamaged"));
    assert_eq!(port.at, at + 1);
}

#[test]
fn a_lost_link_is_told_as_such() {
    let data = odd_image();
    let mut all = vec![0];
    all.extend(stages(&data).0);
    let last = stages(&data).1[2];
    for at in all {
        for fault in [Fault::Unplugged(at), Fault::BrokenWrite(at)] {
            if fault == Fault::Unplugged(last) {
                continue;
            }
            let mut port = Bl2::new(&data, fault);
            let stop = refusal(&mut port, &data);
            assert!(is_link(&stop), "{fault:?} {stop}");
            assert!(port.dead);
        }
    }
    for at in 8..11 {
        let mut port = Bl2::new(&data, Fault::BrokenWrite(at));
        assert!(is_link(&refusal(&mut port, &data)));
    }
}

#[test]
fn images_that_are_refused() {
    let refused = |result: Outcome<RamImage>, words: &str| {
        let stop = result.err().unwrap();
        assert_eq!(stop.code, "E_BL2");
        assert!(stop.text.contains(words), "{stop}");
    };
    let good = fit(&[2]);
    assert!(image(&good).is_ok());
    refused(RamImage::new(good.clone(), &sha(b"other")), "SHA-256");
    let mut magic = good.clone();
    magic[0] = 0;
    refused(image(&magic), "not a FIT");
    for versions in [&[1][..], &[3], &[], &[2, 3], &[1, 2]] {
        refused(image(&fit(versions)), "anti-rollback version 2");
    }
    refused(image(&good[..good.len() - 1]), "damaged");
    refused(image(&[]), "2 MiB");
    let mut large = good.clone();
    large.resize(2 * 1024 * 1024, 0);
    assert!(image(&large).is_ok());
    large.push(0);
    refused(image(&large), "2 MiB");
}

fn device(temp: &Temp, bus: &str, tty: &str, vendor: &str, product: &str) {
    let base = temp.path(&format!("sys/devices/pci0/{bus}"));
    std::fs::create_dir_all(base.join(format!("{bus}:1.0/tty/{tty}"))).unwrap();
    std::fs::write(base.join("idVendor"), format!("{vendor}\n")).unwrap();
    std::fs::write(base.join("idProduct"), format!("{product}\n")).unwrap();
    std::fs::create_dir_all(temp.path("sys/class/tty")).unwrap();
    std::os::unix::fs::symlink(
        base.join(format!("{bus}:1.0/tty/{tty}")),
        temp.path(&format!("sys/class/tty/{tty}")),
    )
    .unwrap();
}

#[test]
fn download_port_is_found_through_sysfs() {
    let temp = Temp::new();
    let find = || bl2::find_in_sysfs(&temp.path("sys"), &PathBuf::from("/dev")).unwrap();
    std::fs::create_dir_all(temp.path("sys/class/tty")).unwrap();
    assert!(find().is_empty());
    device(&temp, "1-2", "ttyACM0", "0525", "a4a7");
    device(&temp, "1-3", "ttyACM1", "0e8d", "2000");
    device(&temp, "1-4", "ttyACM2", "0e8d", "2001");
    assert_eq!(find(), vec![PathBuf::from("/dev/ttyACM1")]);
    assert_eq!(
        serial::find_in_sysfs(&temp.path("sys"), &PathBuf::from("/dev"), &Plan::shipped()).unwrap(),
        vec![PathBuf::from("/dev/ttyACM0")]
    );
}

struct Idle;

impl Port for Idle {
    fn send(&mut self, _data: &[u8]) -> io::Result<()> {
        Ok(())
    }
    fn receive(&mut self, _buffer: &mut [u8], _limit: Duration) -> io::Result<usize> {
        Ok(0)
    }
}

fn failed(kind: io::ErrorKind) -> serialport::Error {
    serialport::Error::new(serialport::ErrorKind::Io(kind), "no")
}

fn waited(
    ports: usize,
    other: bool,
    mut answer: impl FnMut(usize) -> Option<io::ErrorKind>,
) -> (Option<Stop>, usize) {
    let mut opened = 0;
    let result = bl2::wait_with(
        Duration::from_millis(600),
        &AtomicBool::new(false),
        &mut || Ok(vec![PathBuf::from("/dev/x"); ports]),
        &mut || Some(other),
        &mut |_| {
            opened += 1;
            match answer(opened) {
                Some(kind) => Err(failed(kind)),
                None => Ok(Box::new(Idle)),
            }
        },
    );
    (result.err(), opened)
}

#[test]
fn waiting_retries_an_open_and_refuses_company() {
    let (stop, opened) = waited(1, false, |n| (n < 4).then_some(io::ErrorKind::NotFound));
    assert!(stop.is_none());
    assert_eq!(opened, 4);
    let (stop, opened) = waited(2, false, |_| None);
    assert_eq!((stop.unwrap().code.as_str(), opened), ("E_LINK", 0));
    let (stop, opened) = waited(1, true, |_| None);
    assert_eq!((stop.unwrap().code.as_str(), opened), ("E_LINK", 0));
    let (stop, _) = waited(1, false, |_| Some(io::ErrorKind::PermissionDenied));
    assert!(stop.unwrap().text.contains(ACCESS_HINT));
    let (stop, _) = waited(1, false, |_| Some(io::ErrorKind::NotFound));
    assert!(stop.unwrap().text.contains("could not be opened"));
    let (stop, opened) = waited(0, false, |_| None);
    assert_eq!((stop.unwrap().code.as_str(), opened), ("E_BL2", 0));
}

#[test]
fn a_device_list_that_fails_is_not_an_empty_one() {
    let stop = bl2::wait_with(
        Duration::from_millis(600),
        &AtomicBool::new(false),
        &mut || Ok(vec![PathBuf::from("/dev/x")]),
        &mut || None,
        &mut |_| panic!("opened"),
    )
    .err()
    .unwrap();
    assert_eq!(stop.code, "E_LINK");
    assert!(stop.text.contains("could not be listed"));
}

#[test]
fn waiting_can_be_stopped() {
    let stop = bl2::wait_with(
        Duration::from_secs(60),
        &AtomicBool::new(true),
        &mut || panic!("stopped"),
        &mut || Some(false),
        &mut |_| panic!("stopped"),
    )
    .err()
    .unwrap();
    assert_eq!(stop.code, "E_BL2");
}

struct Plain;

impl Hardware for Plain {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        panic!("not used")
    }
    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        panic!("not used")
    }
}

#[test]
fn hardware_without_the_loader_refuses() {
    let stop = Plain
        .bl2(Duration::from_secs(1), &AtomicBool::new(false))
        .err()
        .unwrap();
    assert_eq!(stop.code, "E_LINK");
    assert_eq!(stop.text, "This build cannot start the Echo over USB.");
}

const SECOND: Duration = Duration::from_secs(1);

fn after(start: bl2::Moment, steady: u64, wall: u64) -> bl2::Moment {
    let millis = Duration::from_millis;
    (start.0 + millis(steady), start.1 + millis(wall))
}

fn tally(looks: &[(u64, u64, Option<bool>)], asked: (u64, u64)) -> Option<usize> {
    let start = (Instant::now(), SystemTime::now());
    let mut tally = bl2::Tally::new(start);
    for (steady, wall, found) in looks {
        let at = after(start, *steady, *wall);
        tally.look(found.ok_or_else(|| io::ErrorKind::Other.into()), at, at);
    }
    tally.windows(after(start, asked.0, asked.1))
}

#[test]
fn every_window_is_counted_once() {
    let looks = |states: &[u8]| -> Vec<(u64, u64, Option<bool>)> {
        let states = states.iter().zip(1..);
        states
            .map(|(open, at)| (at * 50, at * 50, Some(*open == 1)))
            .collect()
    };
    for (states, windows) in [
        (&[0, 0, 0, 0][..], 0),
        (&[0, 1, 1, 0], 1),
        (&[1, 1, 1, 1], 1),
        (&[0, 1, 0, 1], 2),
        (&[1, 0, 1, 0, 1], 3),
    ] {
        let end = states.len() as u64 * 50 + 50;
        assert_eq!(tally(&looks(states), (end, end)), Some(windows));
    }
}

#[test]
fn a_time_without_a_look_is_not_taken_as_quiet() {
    let quiet = Some(false);
    let calm = [(200, 200, quiet), (400, 400, None), (480, 480, quiet)];
    assert_eq!(tally(&calm, (600, 600)), Some(0));
    for (looks, asked) in [
        (vec![(400, 400, quiet)], (400, 400)),
        (vec![(100, 100, quiet)], (500, 500)),
        (vec![(100, 100, quiet), (150, 9000, quiet)], (150, 9000)),
        (
            vec![
                (100, 100, quiet),
                (200, 200, None),
                (300, 300, None),
                (450, 450, quiet),
            ],
            (450, 450),
        ),
        (Vec::new(), (400, 400)),
    ] {
        assert_eq!(tally(&looks, asked), None, "{looks:?}");
    }
}

#[test]
fn a_slow_look_is_a_time_without_a_look() {
    let start = (Instant::now(), SystemTime::now());
    let mut tally = bl2::Tally::new(start);
    tally.look(Ok(false), after(start, 50, 50), after(start, 400, 400));
    assert_eq!(tally.windows(after(start, 400, 400)), None);
}

#[test]
fn a_watch_that_cannot_look_does_not_know() {
    let watch = bl2::watch(|| Err(io::ErrorKind::Other.into()));
    std::thread::sleep(SECOND);
    assert_eq!(watch.windows(), None);
}

#[test]
fn a_watch_looks_by_itself_until_it_is_dropped() {
    let looks = Arc::new(AtomicUsize::new(0));
    let counted = looks.clone();
    let watch = bl2::watch(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    });
    let end = Instant::now() + 20 * SECOND;
    while looks.load(Ordering::SeqCst) < 3 {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(watch);
    std::thread::sleep(SECOND);
    let last = looks.load(Ordering::SeqCst);
    std::thread::sleep(SECOND);
    assert_eq!(looks.load(Ordering::SeqCst), last);
}

#[test]
fn the_real_hardware_watches_usb() {
    assert_eq!(SystemHardware.watch().windows(), Some(0));
}

#[test]
fn hardware_that_cannot_watch_does_not_know() {
    assert_eq!(Plain.watch().windows(), None);
}

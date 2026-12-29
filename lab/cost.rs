use super::*;
use crate::{http_source::tests::origin, wav::tests::header};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::mpsc,
};

struct Device(usize, Option<mpsc::Sender<Instant>>);

impl Sink for Device {
    fn begin(&mut self, _: Format) {
        self.0 = 0;
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        self.0 += pcm.len();
        if self.0 >= 30_720
            && let Some(sender) = self.1.take()
        {
            let _ = sender.send(Instant::now());
        }
        !cancel.load(Ordering::SeqCst)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        !cancel.load(Ordering::SeqCst)
    }

    fn started(&mut self) -> bool {
        self.0 >= 30_720
    }
}

fn first_sound(rate: u32) -> Duration {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 1024]);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = stream.write_all(&header(rate, 1, None));
        let _ = stream.write_all(&1000i16.to_le_bytes().repeat(rate as usize / 2));
    });
    let output = Arc::new(Output::default());
    output.set_percent(100, "test");
    let (sender, started) = mpsc::channel();
    let player = Player::new(
        vec![origin(addr)],
        Limits::speech(),
        Box::new(crate::dl2::Dl2::new(Device(0, Some(sender)), Arc::clone(&output))),
        output,
        Box::new(|| false),
    );
    let done = crate::announce::tests::ticket();
    let asked = Instant::now();
    Speaker::speak(
        &player,
        &[&format!("http://{addr}/announce/x.wav?token=t")],
        Order::now(),
        done.completion(),
    )
    .unwrap();
    let at = started.recv_timeout(Duration::from_secs(5)).unwrap();
    while done.played().is_none() {
        thread::sleep(Duration::from_millis(1));
    }
    player.close();
    at - asked
}

fn feed(rate: u32, piece: usize) -> Duration {
    let output = Arc::new(Output::default());
    output.set_percent(100, "test");
    let mut sink = crate::dl2::Dl2::new(Device(0, None), output);
    let cancel = AtomicBool::new(false);
    let audio = 1000i16.to_le_bytes().repeat(rate as usize * 10);
    let started = Instant::now();
    sink.begin(Format { rate, channels: 1 });
    for block in audio.chunks(piece) {
        assert!(sink.write(block, &cancel));
        std::hint::black_box(sink.started());
    }
    assert!(sink.drain(&cancel));
    started.elapsed()
}

#[test]
fn lab_cost() {
    for rate in [16_000, 22_050, 48_000] {
        let mut times: Vec<Duration> = (0..400).map(|_| first_sound(rate)).collect();
        times.sort();
        eprintln!(
            "COST first sound {rate} Hz: p50 {:?} p90 {:?} max {:?}",
            times[200], times[360], times[399]
        );
        let small = rate as usize / 200 * 2;
        for (what, piece) in [("5 ms pieces", small), ("4096 byte blocks", 4096)] {
            let mut spent: Vec<Duration> = (0..9).map(|_| feed(rate, piece)).collect();
            spent.sort();
            eprintln!("COST 10 s at {rate} Hz in {what}: {:?}", spent[4]);
        }
    }
}

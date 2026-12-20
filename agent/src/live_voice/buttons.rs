use crate::voice::{Mute, Voice};
use micprobe::{hardware::HardwareSwitch, mute_sensor::Polarity as Verified};
use opendot_peripherals::{
    files::Tree,
    improv::{
        buttons::{Buttons, Decision},
        radio::controllers,
    },
    input::{self, Polarity},
    scene::Mute as Switch,
};
use std::{io, path::Path, sync::Arc, thread, time::Duration};

pub(super) fn open(path: &Path) -> Result<Buttons, String> {
    let polarity = match HardwareSwitch::verified_polarity() {
        Verified::SetMeansMuted => Polarity::SetIsMuted,
        Verified::SetMeansUnmuted => Polarity::SetIsUnmuted,
        Verified::Unverified => return Err("unverified button polarity".into()),
    };
    let info = input::discover(&Tree::new("/sys")).map_err(|e| e.to_string())?;
    if path != Path::new("/dev/input").join(&info.event) {
        return Err("button input changed".into());
    }
    Buttons::open(path, &info, polarity).map_err(|e| e.to_string())
}

trait Panel {
    fn next(&mut self) -> io::Result<(Decision, bool, Switch)>;
    fn window(&mut self, voice: &Voice) -> io::Result<()>;
}

impl Panel for Buttons {
    fn next(&mut self) -> io::Result<(Decision, bool, Switch)> {
        let decision = self.poll(Duration::from_millis(20))?;
        Ok((decision, self.action_pending(), self.mute()))
    }

    fn window(&mut self, voice: &Voice) -> io::Result<()> {
        let available = controllers();
        if let Ok([index]) = available.as_deref() {
            self.serve_window(*index, || voice.closing().is_some())
        } else {
            self.cancel_window();
            eprintln!("Improv requires one Bluetooth controller");
            Ok(())
        }
    }
}

fn run(mut panel: impl Panel, voice: &Voice) -> io::Result<()> {
    let mut held = None;
    let mut previous = None;
    while voice.closing().is_none() {
        let press = held.take().unwrap_or_else(|| voice.action_press());
        let (decision, pending, switch) = panel.next()?;
        if voice.closing().is_some() {
            break;
        }
        if decision == Decision::Window {
            voice.set_switch(Mute::Unknown);
            previous = None;
            if let Err(error) = panel.window(voice) {
                eprintln!("Improv window ended, {}", error.kind());
            }
            continue;
        }
        if previous != Some(switch) {
            voice.set_switch(match switch {
                Switch::On => Mute::On,
                Switch::Off => Mute::Off,
                Switch::Unknown => Mute::Unknown,
            });
            previous = Some(switch);
        }
        if pending {
            held = Some(press);
        } else if decision == Decision::Assist
            && let Err(reason) = voice.action_release(&press)
        {
            eprintln!("Action refused, {reason}");
        }
    }
    Ok(())
}

struct Shutdown(Arc<Voice>);

impl Drop for Shutdown {
    fn drop(&mut self) {
        self.0.set_switch(Mute::Unknown);
        self.0.close();
    }
}

pub(super) fn spawn(
    keys: Buttons,
    voice: Arc<Voice>,
) -> Result<thread::JoinHandle<Result<(), String>>, String> {
    thread::Builder::new()
        .name("buttons".into())
        .spawn(move || {
            let guard = Shutdown(voice);
            run(keys, &guard.0).map_err(|e| format!("button service failed: {e}"))
        })
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{MAX_FRAMES, Refused, SUBSCRIBE_REQUEST};
    use std::sync::mpsc::sync_channel;

    type Tick = (Decision, bool, Switch);
    const IDLE: Tick = (Decision::Idle, false, Switch::Off);
    const PRESS: Tick = (Decision::Idle, true, Switch::Off);
    const TAP: Tick = (Decision::Assist, false, Switch::Off);
    const OPEN: Tick = (Decision::Window, false, Switch::Off);

    struct Script<F, W>(F, W);
    impl<F: FnMut() -> io::Result<Tick>, W: FnMut(&Voice) -> io::Result<()>> Panel for Script<F, W> {
        fn next(&mut self) -> io::Result<Tick> {
            (self.0)()
        }
        fn window(&mut self, voice: &Voice) -> io::Result<()> {
            (self.1)(voice)
        }
    }

    fn subscribed(f: impl FnOnce(&Voice)) {
        let voice = Voice::synthetic();
        let link = voice.attach().unwrap();
        link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
        voice.set_mute(Mute::Off);
        voice.set_switch(Mute::Unknown);
        f(&voice);
    }

    #[test]
    fn tap_toggles_and_a_changed_gate_invalidates_the_press() {
        subscribed(|voice| {
            let mut step = 0;
            let panel = Script(
                || {
                    step += 1;
                    Ok(match step {
                        1 => IDLE,
                        2 => PRESS,
                        3 => {
                            voice.set_mute(Mute::On);
                            voice.set_mute(Mute::Off);
                            TAP
                        }
                        4 => {
                            assert_eq!(voice.status().run, 0);
                            TAP
                        }
                        5 => {
                            assert_eq!(voice.status().phase, "starting");
                            TAP
                        }
                        6 => {
                            assert_eq!(voice.status().phase, "idle");
                            assert_eq!(voice.status().run, 1);
                            voice.close();
                            IDLE
                        }
                        _ => panic!(),
                    })
                },
                |_: &Voice| panic!(),
            );
            run(panel, voice).unwrap();
            assert_eq!(step, 6);
        });
    }

    #[test]
    fn provisioning_interrupts_assist_and_never_overrides_physical_mute() {
        subscribed(|voice| {
            let mut ticks = [IDLE, TAP, PRESS, OPEN, IDLE, TAP].into_iter();
            let mut opened = false;
            let panel = Script(
                || {
                    if let Some(tick) = ticks.next() {
                        if tick == OPEN {
                            assert_eq!(voice.status().phase, "starting");
                        }
                        return Ok(tick);
                    }
                    assert_eq!(voice.status().mute, Mute::On);
                    assert_eq!(voice.status().run, 1);
                    voice.close();
                    Ok(IDLE)
                },
                |v: &Voice| {
                    opened = true;
                    assert_eq!(v.status().phase, "idle");
                    assert!(v.listening().is_none());
                    assert_eq!(v.start(MAX_FRAMES), Err(Refused::MuteUnknown));
                    v.set_mute(Mute::On);
                    Ok(())
                },
            );
            run(panel, voice).unwrap();
            assert!(opened);
        });
    }

    #[test]
    fn disconnect_keeps_voice_blocked_until_the_next_panel_read() {
        subscribed(|voice| {
            let mut step = 0;
            let panel = Script(
                || {
                    step += 1;
                    Ok(match step {
                        1 => IDLE,
                        2 => OPEN,
                        3 => {
                            assert_eq!(voice.status().mute, Mute::Unknown);
                            assert!(voice.closing().is_none());
                            IDLE
                        }
                        4 => TAP,
                        5 => {
                            assert_eq!(voice.status().phase, "starting");
                            voice.close();
                            IDLE
                        }
                        _ => panic!(),
                    })
                },
                |_: &Voice| Err(io::ErrorKind::ConnectionAborted.into()),
            );
            run(panel, voice).unwrap();
            assert_eq!(step, 5);
        });
    }

    #[test]
    fn shutdown_reaches_the_window_without_holding_the_voice_lock() {
        subscribed(|voice| {
            let (send, recv) = sync_channel(1);
            thread::scope(|scope| {
                let worker = scope.spawn(move || {
                    run(
                        Script(
                            || Ok(OPEN),
                            |v: &Voice| {
                                send.send(()).unwrap();
                                let limit = std::time::Instant::now() + Duration::from_secs(2);
                                while v.closing().is_none() {
                                    assert!(std::time::Instant::now() < limit);
                                    thread::sleep(Duration::from_millis(1));
                                }
                                Ok(())
                            },
                        ),
                        voice,
                    )
                });
                recv.recv_timeout(Duration::from_secs(2)).unwrap();
                voice.set_mute(Mute::On);
                voice.close();
                worker.join().unwrap().unwrap();
            });
        });
    }

    #[test]
    fn input_failure_revokes_the_voice_service() {
        let voice = Arc::new(Voice::synthetic());
        voice.set_mute(Mute::Off);
        {
            let guard = Shutdown(Arc::clone(&voice));
            let broken = Script(
                || Err(io::ErrorKind::BrokenPipe.into()),
                |_: &Voice| panic!(),
            );
            assert!(run(broken, &guard.0).is_err());
        }
        assert!(voice.closing().is_some());
        assert_eq!(voice.status().mute, Mute::Unknown);
    }

    fn queued_action_after_window(queued: &[Tick]) {
        subscribed(|voice| {
            let mut ticks = [IDLE, OPEN].into_iter().chain(queued.iter().copied());
            let mut windowed = false;
            let mut settled = 0;
            let panel = Script(
                || {
                    if windowed {
                        assert_eq!(voice.status().mute, Mute::Unknown);
                        windowed = false;
                    }
                    if let Some(tick) = ticks.next() {
                        windowed = tick == OPEN;
                        return Ok(tick);
                    }
                    settled += 1;
                    Ok(match settled {
                        1 => {
                            assert_eq!(voice.status().mute, Mute::Off);
                            assert_eq!(voice.status().phase, "idle");
                            assert_eq!(voice.status().run, 0);
                            IDLE
                        }
                        2 => TAP,
                        3 => {
                            assert_eq!(voice.status().phase, "starting");
                            assert_eq!(voice.status().run, 1);
                            voice.close();
                            IDLE
                        }
                        _ => panic!(),
                    })
                },
                |_: &Voice| Ok(()),
            );
            run(panel, voice).unwrap();
            assert_eq!(settled, 3);
        });
    }

    #[test]
    fn a_tap_queued_across_the_window_cannot_start_assist() {
        queued_action_after_window(&[TAP]);
    }

    #[test]
    fn a_press_and_release_queued_across_the_window_cannot_start_assist() {
        queued_action_after_window(&[PRESS, TAP]);
    }

    #[test]
    fn the_first_read_with_mute_on_or_unknown_never_starts_assist() {
        for (switch, expected) in [(Switch::On, Mute::On), (Switch::Unknown, Mute::Unknown)] {
            for window in [false, true] {
                subscribed(|voice| {
                    let tap = (Decision::Assist, false, switch);
                    let mut ticks = window.then_some(OPEN).into_iter().chain([tap, tap]);
                    let panel = Script(
                        || {
                            if let Some(tick) = ticks.next() {
                                return Ok(tick);
                            }
                            assert_eq!(voice.status().mute, expected);
                            assert_eq!(voice.status().phase, "idle");
                            assert_eq!(voice.status().run, 0);
                            voice.close();
                            Ok(IDLE)
                        },
                        |_: &Voice| Ok(()),
                    );
                    run(panel, voice).unwrap();
                });
            }
        }
    }
}

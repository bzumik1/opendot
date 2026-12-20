use super::Worker;
use crate::{
    ring_monitor::{Monitor, Request, timed},
    voice::Voice,
};
use opendot_peripherals::{
    files::Tree,
    indicator::Outcome,
    ring::{self, Chip},
    scene::{self, State},
    sysfs_ring::PanelRing,
};
use std::{
    num::NonZeroU8,
    sync::{Arc, mpsc::sync_channel},
    thread,
    time::{Duration, Instant},
};

fn approved(chip: Chip) -> Option<NonZeroU8> {
    match chip {
        Chip::Lp5036 | Chip::Is31fl3246 => None,
    }
}

pub(super) fn open() -> Result<PanelRing, String> {
    let chip = ring::discover(&Tree::new("/sys"))
        .map_err(|e| e.to_string())?
        .chip;
    let ceiling = approved(chip).ok_or("unverified LED current limit")?;
    PanelRing::open(chip, ceiling).map_err(|e| e.to_string())
}

fn transfer(ring: &mut PanelRing, request: Request) -> bool {
    match request {
        Request::Probe => ring.probe().is_ok(),
        Request::Show(voice) => matches!(
            ring.show(&State {
                mute: scene::Mute::Off,
                voice,
                ..State::default()
            }),
            Ok(Outcome::Shown)
        ),
        Request::Refresh => ring.refresh().is_ok(),
        Request::Release => ring.release().is_ok(),
    }
}

struct Shutdown(Arc<Voice>);

impl Drop for Shutdown {
    fn drop(&mut self) {
        self.0.set_ring(false);
        self.0.close();
    }
}

fn work(voice: &Voice, mut send: impl FnMut(Request) -> bool) -> Result<(), String> {
    let mut monitor = Monitor::default();
    while voice.closing().is_none() {
        monitor.step(voice, Instant::now(), &mut send);
        thread::sleep(Duration::from_millis(20));
    }
    voice.set_ring(false);
    if timed(&mut send, Request::Release) {
        Ok(())
    } else {
        Err("ring shutdown failed".into())
    }
}

fn launch<R: Send + 'static>(
    mut ring: R,
    voice: Arc<Voice>,
    mut send: impl FnMut(&mut R, Request) -> bool + Send + 'static,
) -> Result<Worker, String> {
    let (finished, done) = sync_channel(1);
    thread::Builder::new()
        .name("ring".into())
        .spawn(move || {
            let result = {
                let guard = Shutdown(voice);
                work(&guard.0, |request| send(&mut ring, request))
            };
            let _ = finished.send(result);
        })
        .map_err(|e| e.to_string())?;
    Ok(Worker::new("ring worker", done))
}

pub(super) fn spawn(ring: PanelRing, voice: Arc<Voice>) -> Result<Worker, String> {
    launch(ring, voice, transfer)
}

#[cfg(test)]
mod capture;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ring_monitor::{CHECK, MAX_TRANSFER, RETRY},
        voice::{MAX_FRAMES, Mute, Refused, SUBSCRIBE_REQUEST},
    };
    use opendot_peripherals::health::STABLE;

    fn subscribed(f: impl FnOnce(&Voice, &mut Monitor)) {
        let voice = Voice::synthetic();
        let link = voice.attach().unwrap();
        link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
        voice.set_mute(Mute::Off);
        voice.set_switch(Mute::Off);
        voice.set_ring(false);
        let mut monitor = Monitor::default();
        assert_eq!(voice.start(MAX_FRAMES), Err(Refused::Signalling));
        assert!(voice.listening().is_none());
        f(&voice, &mut monitor);
    }

    fn verify(voice: &Voice, monitor: &mut Monitor) {
        let now = Instant::now();
        let start = now - STABLE;
        let mut at = start;
        while at <= now {
            assert!(!voice.status().ready);
            monitor.step(voice, at, |request| {
                assert_eq!(request, Request::Probe);
                true
            });
            at += CHECK;
        }
        assert!(voice.status().ready);
        assert!(voice.listening().is_some());
    }

    #[test]
    fn both_boards_still_require_physical_evidence() {
        for chip in Chip::ALL {
            assert!(approved(chip).is_none());
        }
    }

    #[test]
    fn unknown_switch_never_probes_or_arms() {
        subscribed(|voice, monitor| {
            voice.set_switch(Mute::Unknown);
            monitor.step(voice, Instant::now(), |_| panic!());
            assert!(!voice.status().ready);
            voice.set_switch(Mute::Off);
            monitor.step(voice, Instant::now(), |request| {
                assert_eq!(request, Request::Probe);
                voice.set_switch(Mute::On);
                voice.set_switch(Mute::Off);
                true
            });
            assert!(!voice.status().ready);
        });
    }

    #[test]
    fn only_a_successful_blue_transfer_confirms_and_mute_releases() {
        for mute in [Mute::On, Mute::Unknown] {
            subscribed(|voice, monitor| {
                verify(voice, monitor);
                voice.start(MAX_FRAMES).unwrap();
                let now = Instant::now();
                monitor.step(voice, now, |request| {
                    assert!(!voice.is_confirmed());
                    assert_eq!(request, Request::Show(scene::Voice::Ready));
                    true
                });
                assert!(voice.is_confirmed());
                monitor.step(voice, now + CHECK / 2, |_| panic!());
                let mut requests = Vec::new();
                monitor.step(voice, now + CHECK, |request| {
                    requests.push(request);
                    true
                });
                voice.set_switch(mute);
                monitor.step(voice, now + CHECK, |request| {
                    requests.push(request);
                    true
                });
                assert_eq!(requests, [Request::Refresh, Request::Release]);
                assert!(voice.listening().is_none());
                assert_eq!(voice.status().phase, "idle");
                monitor.step(voice, now + STABLE, |_| panic!());
            });
        }
    }

    #[test]
    fn a_switch_edge_during_transfer_releases_without_confirming() {
        subscribed(|voice, monitor| {
            verify(voice, monitor);
            voice.start(MAX_FRAMES).unwrap();
            let mut requests = Vec::new();
            monitor.step(voice, Instant::now(), |request| {
                requests.push(request);
                voice.set_switch(Mute::Unknown);
                voice.set_switch(Mute::Off);
                true
            });
            assert_eq!(
                requests,
                [Request::Show(scene::Voice::Ready), Request::Release]
            );
            assert!(!voice.is_confirmed());
            assert_eq!(voice.status().phase, "idle");
        });
    }

    #[test]
    fn failed_light_or_refresh_revokes_voice_and_retries_clear_even_muted() {
        for refresh in [false, true] {
            subscribed(|voice, monitor| {
                verify(voice, monitor);
                voice.start(MAX_FRAMES).unwrap();
                let now = Instant::now();
                if refresh {
                    monitor.step(voice, now, |_| true);
                    assert!(voice.is_confirmed());
                }
                let fault = now + CHECK;
                monitor.step(voice, fault, |request| {
                    assert_eq!(
                        request,
                        if refresh {
                            Request::Refresh
                        } else {
                            Request::Show(scene::Voice::Ready)
                        }
                    );
                    false
                });
                assert!(!voice.status().ready);
                assert_eq!(voice.status().phase, "idle");
                assert_eq!(voice.start(MAX_FRAMES), Err(Refused::Signalling));
                voice.set_mute(Mute::On);
                let mut attempts = 0;
                for i in 1..=4 {
                    monitor.step(voice, fault + RETRY * i, |request| {
                        assert_eq!(request, Request::Release);
                        attempts += 1;
                        attempts == 2
                    });
                }
                assert_eq!(attempts, 2);
                assert!(!voice.status().ready);
            });
        }
    }

    #[test]
    fn cancelled_during_transfer_releases_before_returning() {
        subscribed(|voice, monitor| {
            verify(voice, monitor);
            voice.start(MAX_FRAMES).unwrap();
            let mut requests = Vec::new();
            monitor.step(voice, Instant::now(), |request| {
                requests.push(request);
                voice.stop();
                true
            });
            assert_eq!(
                requests,
                [Request::Show(scene::Voice::Ready), Request::Release]
            );
            assert!(!voice.is_confirmed());
            assert_eq!(voice.status().phase, "idle");
        });
    }

    #[test]
    fn a_slow_cancellation_release_revokes_the_ring_and_retries() {
        for slow in [false, true] {
            subscribed(|voice, monitor| {
                verify(voice, monitor);
                voice.start(MAX_FRAMES).unwrap();
                let now = Instant::now();
                let mut requests = Vec::new();
                monitor.step(voice, now, |request| {
                    requests.push(request);
                    match request {
                        Request::Show(_) => voice.stop(),
                        _ if slow => thread::sleep(MAX_TRANSFER),
                        _ => {}
                    }
                    true
                });
                assert_eq!(
                    requests,
                    [Request::Show(scene::Voice::Ready), Request::Release]
                );
                assert_eq!(voice.status().ready, !slow);
                if slow {
                    assert_eq!(voice.start(MAX_FRAMES), Err(Refused::Signalling));
                    let mut retried = Vec::new();
                    monitor.step(voice, now + RETRY, |request| {
                        retried.push(request);
                        true
                    });
                    assert_eq!(retried, [Request::Release]);
                    assert!(!voice.status().ready);
                }
            });
        }
    }

    fn probes(
        voice: &Voice,
        monitor: &mut Monitor,
        from: Instant,
        until: Instant,
        mut hook: impl FnMut(Instant),
    ) {
        let mut at = from;
        while at <= until {
            monitor.step(voice, at, |request| {
                assert_eq!(request, Request::Probe);
                hook(at);
                true
            });
            at += CHECK;
        }
    }

    #[test]
    fn an_interruption_restarts_the_stable_interval_and_keeps_the_faults() {
        subscribed(|voice, monitor| {
            let fault = Instant::now();
            monitor.step(voice, fault, |_| false);
            monitor.step(voice, fault + RETRY, |request| {
                assert_eq!(request, Request::Release);
                true
            });
            let first = fault + RETRY + CHECK;
            probes(voice, monitor, first, first + STABLE - CHECK, |_| {});
            assert!(!voice.status().ready);
            voice.set_switch(Mute::On);
            voice.set_switch(Mute::Off);
            let resumed = first + STABLE;
            monitor.step(voice, resumed, |_| panic!());
            let restart = resumed + CHECK;
            probes(voice, monitor, restart, restart + STABLE - CHECK, |_| {});
            assert!(!voice.status().ready);
            probes(voice, monitor, restart + STABLE, restart + STABLE, |_| {});
            assert!(voice.status().ready);
            assert_eq!(monitor.health.history(restart + STABLE).faults.len(), 1);
        });
    }

    #[test]
    fn an_interruption_during_the_last_probe_never_arms_the_ring() {
        subscribed(|voice, monitor| {
            let first = Instant::now();
            let last = first + STABLE;
            probes(voice, monitor, first, last, |at| {
                if at == last {
                    voice.set_switch(Mute::Unknown);
                    voice.set_switch(Mute::Off);
                }
            });
            assert!(!voice.status().ready);
            assert!(voice.listening().is_none());
            assert!(!monitor.health.verified());
            monitor.step(voice, last + CHECK, |_| panic!());
            let restart = last + CHECK * 2;
            probes(voice, monitor, restart, restart + STABLE - CHECK, |_| {});
            assert!(!voice.status().ready);
            probes(voice, monitor, restart + STABLE, restart + STABLE, |_| {});
            assert!(voice.status().ready);
        });
    }

    #[test]
    fn closing_during_the_last_probe_never_arms_the_ring() {
        subscribed(|voice, monitor| {
            let first = Instant::now();
            let last = first + STABLE;
            probes(voice, monitor, first, last, |at| {
                if at == last {
                    voice.close();
                }
            });
            assert!(!voice.status().ready);
        });
    }

    fn shutdown_voice() -> Arc<Voice> {
        let voice = Arc::new(Voice::synthetic());
        voice.set_mute(Mute::Off);
        voice.set_switch(Mute::Off);
        voice.set_ring(true);
        voice
    }

    fn within(voice: &Voice, ready: bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while voice.status().ready != ready {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_blocked_final_release_does_not_delay_revocation_or_the_deadline() {
        let voice = shutdown_voice();
        let (unblock, gate) = sync_channel::<()>(1);
        let worker = launch((), Arc::clone(&voice), move |_, request| {
            if request == Request::Release {
                let _ = gate.recv();
            }
            true
        })
        .unwrap();
        voice.close();
        within(&voice, false);
        let start = Instant::now();
        assert_eq!(
            worker.wait(start + Duration::from_millis(150)),
            Err("ring worker did not stop in time".into())
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        unblock.send(()).unwrap();
        assert_eq!(worker.wait(Instant::now() + Duration::from_secs(5)), Ok(()));
    }

    #[test]
    fn a_blocked_drop_of_the_panel_does_not_delay_the_result() {
        struct Stuck(std::sync::mpsc::Receiver<()>);
        impl Drop for Stuck {
            fn drop(&mut self) {
                let _ = self.0.recv();
            }
        }
        let voice = shutdown_voice();
        let (unblock, gate) = sync_channel::<()>(1);
        let worker = launch(Stuck(gate), Arc::clone(&voice), |_, _| true).unwrap();
        voice.close();
        assert_eq!(worker.wait(Instant::now() + Duration::from_secs(5)), Ok(()));
        assert!(!voice.status().ready);
        drop(unblock);
    }

    #[test]
    fn an_internal_error_revokes_and_closes_before_anything_can_block() {
        let voice = shutdown_voice();
        let worker = launch((), Arc::clone(&voice), |_, _| panic!("scripted")).unwrap();
        assert_eq!(
            worker.wait(Instant::now() + Duration::from_secs(5)),
            Err("ring worker failed".into())
        );
        assert!(voice.closing().is_some());
        assert!(!voice.status().ready);
    }

    #[test]
    fn a_final_release_that_takes_the_transfer_limit_is_an_error() {
        let voice = shutdown_voice();
        let worker = launch((), Arc::clone(&voice), |_, request| {
            if request == Request::Release {
                thread::sleep(MAX_TRANSFER);
            }
            true
        })
        .unwrap();
        voice.close();
        assert_eq!(
            worker.wait(Instant::now() + Duration::from_secs(5)),
            Err("ring shutdown failed".into())
        );
    }

    #[test]
    fn a_failed_final_release_is_an_error() {
        let voice = shutdown_voice();
        let worker = launch((), Arc::clone(&voice), |_, request| {
            request != Request::Release
        })
        .unwrap();
        voice.close();
        assert_eq!(
            worker.wait(Instant::now() + Duration::from_secs(5)),
            Err("ring shutdown failed".into())
        );
    }

    #[test]
    fn a_new_run_cannot_reuse_the_previous_blue_confirmation() {
        subscribed(|voice, monitor| {
            verify(voice, monitor);
            voice.start(MAX_FRAMES).unwrap();
            monitor.step(voice, Instant::now(), |_| true);
            assert!(voice.is_confirmed());
            voice.stop();
            voice.start(MAX_FRAMES).unwrap();
            assert!(!voice.is_confirmed());
            monitor.step(voice, Instant::now(), |request| {
                assert_eq!(request, Request::Refresh);
                true
            });
            assert!(voice.is_confirmed());
        });
    }

    #[test]
    fn a_failed_probe_requires_another_stable_interval() {
        subscribed(|voice, monitor| {
            let at = Instant::now();
            monitor.step(voice, at, |_| false);
            monitor.step(voice, at + RETRY, |request| {
                assert_eq!(request, Request::Release);
                true
            });
            let start = at + RETRY + CHECK;
            let mut now = start;
            while now <= start + STABLE {
                assert_eq!(voice.start(MAX_FRAMES), Err(Refused::Signalling));
                monitor.step(voice, now, |request| {
                    assert_eq!(request, Request::Probe);
                    true
                });
                now += CHECK;
            }
            assert!(voice.status().ready);
        });
    }
}

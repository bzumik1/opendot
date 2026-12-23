use crate::{
    backend::{BleBackend, BleWindow, Clock},
    gate::{ButtonDevice, Gate},
    notice::Notice,
};
use opendot_peripherals::{
    improv::{Session, Settings, State, linux::Trial},
    input::{Action, Button, Event},
};
use std::{io, time::Duration};

const IDLE: Duration = Duration::from_millis(100);
const STEP: Duration = Duration::from_millis(20);
const MAX_GESTURE_AGE: Duration = Duration::from_millis(250);

pub struct Host<'h> {
    pub clock: &'h Clock<'h>,
    pub stop: &'h dyn Fn() -> bool,
    pub report: &'h dyn Fn(Notice),
}

struct Reported<'h, T> {
    trial: Option<T>,
    failed: bool,
    report: &'h dyn Fn(Notice),
}

impl<T: Trial> Trial for Reported<'_, T> {
    fn ready(&mut self) -> io::Result<bool> {
        let Some(trial) = &mut self.trial else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let result = trial.ready();
        if let Err(e) = &result {
            self.failed = true;
            (self.report)(Notice::TrialFailed(e.kind()));
        }
        result
    }

    fn persist(mut self) -> io::Result<()> {
        let Some(trial) = self.trial.take() else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let result = trial.persist();
        (self.report)(match &result {
            Ok(()) => Notice::ProfileSaved,
            Err(e) => Notice::SaveFailed(e.kind()),
        });
        result
    }
}

impl<T> Drop for Reported<'_, T> {
    fn drop(&mut self) {
        if self.trial.is_some() && !self.failed {
            (self.report)(Notice::TrialCancelled);
        }
    }
}

pub struct Service<'h, D, B> {
    gate: Gate<D>,
    backend: B,
    session: Session,
    host: Host<'h>,
}

impl<'h, D: ButtonDevice, B: BleBackend> Service<'h, D, B> {
    pub fn new(gate: Gate<D>, backend: B, host: Host<'h>) -> Self {
        Self {
            gate,
            backend,
            session: Session::default(),
            host,
        }
    }

    pub fn run<T: Trial>(
        &mut self,
        check: impl Fn() -> io::Result<()>,
        start: impl Fn(Settings<'_>) -> io::Result<T>,
    ) -> io::Result<()> {
        while !(self.host.stop)() {
            let Some(opened) = self.opened()? else {
                continue;
            };
            (self.host.report)(Notice::WindowOpened);
            let result = self.serve(opened, &check, &start);
            self.session.close();
            (self.host.report)(match result {
                Ok(()) => Notice::WindowClosed,
                Err(e) => Notice::WindowFailed(e.kind()),
            });
        }
        Ok(())
    }

    fn opened(&mut self) -> io::Result<Option<Duration>> {
        let events = self.gate.events(self.host.clock, IDLE)?;
        let now = (self.host.clock)();
        if now == Duration::MAX {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let _assist = self.session.route_batch(now, &events);
        let open = self.session.poll(now) == Some(State::AuthorizationRequired);
        let released = events.iter().rev().find_map(|&(at, event)| {
            (event == Event::Button(Button::Action, Action::Release)).then_some(at)
        });
        Ok(released.filter(|_| open))
    }

    fn serve<T: Trial>(
        &mut self,
        opened: Duration,
        check: impl Fn() -> io::Result<()>,
        start: impl Fn(Settings<'_>) -> io::Result<T>,
    ) -> io::Result<()> {
        let Host {
            clock,
            stop,
            report,
        } = self.host;
        check()?;
        if stop() || clock().saturating_sub(opened) > MAX_GESTURE_AGE {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut window = self
            .backend
            .open::<Reported<'h, T>>(&mut self.session, clock)?;
        loop {
            let events = self.gate.events(clock, STEP)?;
            if stop() {
                return window.close();
            }
            let begin = |settings: Settings<'_>| {
                report(Notice::TrialStarted);
                let trial =
                    start(settings).inspect_err(|e| report(Notice::TrialFailed(e.kind())))?;
                Ok(Reported {
                    trial: Some(trial),
                    failed: false,
                    report,
                })
            };
            window = match window.step(clock, &events, begin)? {
                Some(window) => window,
                None => return Ok(()),
            };
        }
    }
}

use opendot_peripherals::{
    Error, Result,
    files::Tree,
    input::{Action, Button, EVENT_BYTES, Event, EventDevice, Inputs},
    ring::{self, Color, Ring},
};
use std::{
    io,
    time::{Duration, Instant},
};

pub fn run() -> Result<()> {
    let files = Tree::new("/sys");
    let (path, mut inputs) = super::open_inputs()?;
    let end = Instant::now() + Duration::from_secs(60);
    let samples = observe(
        &mut inputs,
        || ring::discover(&files),
        |device| loop {
            let left = end
                .checked_duration_since(Instant::now())
                .ok_or_else(|| Error::invalid("mute-ring", "timed out"))?;
            if device.wait(left).map_err(|e| Error::Io(path.clone(), e))? {
                return Ok(());
            }
        },
        super::say,
    )?;
    if Instant::now() >= end {
        return Err(Error::invalid("mute-ring", "timed out"));
    }
    super::say(&summary(&samples))
}

fn quiet<D: EventDevice>(inputs: &mut Inputs<D>) -> Result<()> {
    if !inputs.at_report_boundary() || Button::ALL.into_iter().any(|b| inputs.held(b)) {
        return Err(Error::Changed("input"));
    }
    match inputs.device_mut().read(&mut [0; EVENT_BYTES]) {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
        Err(e) => Err(Error::Io("input".into(), e)),
        Ok(_) => Err(Error::Changed("input")),
    }
}

fn observe<D: EventDevice>(
    inputs: &mut Inputs<D>,
    mut scan: impl FnMut() -> Result<Ring>,
    mut wait: impl FnMut(&D) -> Result<()>,
    mut report: impl FnMut(&str) -> Result<()>,
) -> Result<[Ring; 3]> {
    let mut raw = inputs.switch().ok_or(Error::Changed("switch"))?;
    let mut sample = |inputs: &mut Inputs<D>, index: usize, level: bool| {
        quiet(inputs)?;
        let ring = scan()?;
        if ring != scan()? {
            return Err(Error::Changed("LED ring"));
        }
        quiet(inputs)?;
        report(&format!(
            "sample={index} switch={} chip={} sysfs_nonzero={} sysfs_red_only={}",
            u8::from(level),
            ring.chip.name(),
            ring.modules.iter().filter(|m| !m.state.dark()).count(),
            ring.modules
                .iter()
                .filter(|m| m.state.brightness > 0
                    && m.channels
                        .iter()
                        .zip(m.state.intensity)
                        .all(|(&color, value)| (color == Color::Red) == (value > 0)))
                .count()
        ))?;
        Ok(ring)
    };
    let initial = sample(inputs, 0, raw)?;
    let mut next = |index| {
        let mut pressed = false;
        let mut switched = false;
        let mut released = false;
        while !released {
            wait(inputs.device())?;
            for event in inputs.read()? {
                match event {
                    Event::Button(Button::Mute, Action::Press) if !pressed => pressed = true,
                    Event::Button(Button::Mute, Action::Repeat) if pressed && !released => (),
                    Event::MuteSwitch(value) if pressed && !switched && value != raw => {
                        switched = true
                    }
                    Event::Button(Button::Mute, Action::Release) if switched && !released => {
                        released = true
                    }
                    _ => return Err(Error::invalid("mute-ring", "unexpected input sequence")),
                }
            }
        }
        raw = !raw;
        if inputs.switch() != Some(raw) {
            return Err(Error::Changed("switch"));
        }
        let current = sample(inputs, index, raw)?;
        if current.chip != initial.chip
            || current
                .modules
                .iter()
                .zip(&initial.modules)
                .any(|(a, b)| a.name != b.name || a.channels != b.channels)
        {
            return Err(Error::Changed("LED layout"));
        }
        Ok(current)
    };
    let opposite = next(1)?;
    let returned = next(2)?;
    Ok([initial, opposite, returned])
}

fn summary([start, other, end]: &[Ring; 3]) -> String {
    let changed = |ring: &Ring| {
        start
            .modules
            .iter()
            .zip(&ring.modules)
            .filter(|(a, b)| a.state != b.state)
            .count()
    };
    format!(
        "complete sysfs_changed={} sysfs_unrestored={} polarity=unknown",
        changed(other),
        changed(end)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use opendot_peripherals::{
        input::Polarity,
        ring::Chip,
        simulate::{self, SimulatedInput},
    };

    fn reader(set: bool) -> Inputs<SimulatedInput> {
        let device = SimulatedInput::default();
        device.pending_switch(set);
        Inputs::new(device, &simulate::input_info(), Polarity::Unverified).unwrap()
    }

    fn tap(device: &SimulatedInput, level: bool) {
        device.button(Button::Mute, Action::Press);
        device.switch(level);
        device.button(Button::Mute, Action::Repeat);
        device.button(Button::Mute, Action::Release);
    }

    #[test]
    fn compares_three_samples_in_both_directions_and_channel_orders() {
        for chip in Chip::ALL {
            for start in [false, true] {
                let mut inputs = reader(start);
                let mut scans = 0;
                let mut events = 0;
                let mut reports = Vec::new();
                let samples = observe(
                    &mut inputs,
                    || {
                        let mut ring = simulate::ring(chip);
                        if scans >= 2 {
                            let red = usize::from(chip == Chip::Lp5036);
                            ring.modules[0].state.brightness = 20;
                            ring.modules[0].state.intensity[red] = 5;
                            if scans < 4 {
                                ring.modules[1].state.brightness = 20;
                                ring.modules[1].state.intensity = [4, 5, 6];
                            }
                        }
                        scans += 1;
                        Ok(ring)
                    },
                    |device| {
                        match events % 4 {
                            0 => device.button(Button::Mute, Action::Press),
                            1 => device.switch(if events == 1 { !start } else { start }),
                            2 => device.button(Button::Mute, Action::Repeat),
                            _ => device.button(Button::Mute, Action::Release),
                        }
                        events += 1;
                        Ok(())
                    },
                    |s| {
                        reports.push(s.to_owned());
                        Ok(())
                    },
                )
                .unwrap();
                assert_eq!((scans, events), (6, 8));
                assert_eq!(reports.len(), 3);
                assert!(reports[0].ends_with("sysfs_nonzero=0 sysfs_red_only=0"));
                assert!(reports[1].ends_with("sysfs_nonzero=2 sysfs_red_only=1"));
                assert!(reports[2].ends_with("sysfs_nonzero=1 sysfs_red_only=1"));
                assert_eq!(
                    summary(&samples),
                    "complete sysfs_changed=2 sysfs_unrestored=1 polarity=unknown"
                );
                assert_eq!(inputs.switch(), Some(start));
            }
        }
    }

    #[test]
    fn unchanged_cache_is_a_valid_observation() {
        let mut level = false;
        let samples = observe(
            &mut reader(false),
            || Ok(simulate::ring(Chip::Lp5036)),
            |d| {
                level = !level;
                tap(d, level);
                Ok(())
            },
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(
            summary(&samples),
            "complete sysfs_changed=0 sysfs_unrestored=0 polarity=unknown"
        );
    }

    #[test]
    fn refuses_queued_input_or_an_initially_held_key_before_scanning() {
        for held in [false, true] {
            let device = SimulatedInput::default();
            if held {
                device.button(Button::Mute, Action::Press);
            }
            let mut inputs =
                Inputs::new(device, &simulate::input_info(), Polarity::Unverified).unwrap();
            if !held {
                inputs.device().switch(true);
            }
            assert!(observe(&mut inputs, || panic!(), |_| panic!(), |_| panic!()).is_err());
        }
    }

    #[test]
    fn refuses_ambiguous_taps() {
        for case in 0..7 {
            let mut reports = 0;
            let mut waited = false;
            let result = observe(
                &mut reader(false),
                || Ok(simulate::ring(Chip::Lp5036)),
                |d| {
                    assert!(!waited);
                    waited = true;
                    match case {
                        0 => d.switch(true),
                        1 => d.lose_events(),
                        2 => d.button(Button::Action, Action::Press),
                        3 => {
                            tap(d, true);
                            tap(d, false);
                        }
                        4 => {
                            d.button(Button::Mute, Action::Press);
                            d.button(Button::Mute, Action::Release);
                        }
                        5 => d.unplug(),
                        _ => {
                            tap(d, true);
                            d.pending_switch(false);
                        }
                    }
                    Ok(())
                },
                |_| {
                    reports += 1;
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert_eq!(reports, 1);
        }
    }

    #[test]
    fn rejects_racing_samples_or_a_changed_layout() {
        for case in 0..4 {
            let mut inputs = reader(false);
            let device = inputs.device().clone();
            let mut scans = 0;
            let result = observe(
                &mut inputs,
                || {
                    scans += 1;
                    let mut ring = simulate::ring(Chip::Lp5036);
                    match (case, scans) {
                        (0, 2) => device.switch(true),
                        (1, 2) => ring.modules[11].state.brightness = 1,
                        (2, 1) => return Err(Error::Absent("ring")),
                        (3, 3..=4) => ring.modules[5].channels.swap(0, 1),
                        _ => (),
                    }
                    Ok(ring)
                },
                |d| {
                    tap(d, true);
                    Ok(())
                },
                |_| Ok(()),
            );
            assert!(result.is_err());
            assert!(scans <= 4);
        }
    }
}

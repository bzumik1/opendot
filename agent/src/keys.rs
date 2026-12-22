use crate::voice::{Mute, Voice};
use opendot_peripherals::{improv::buttons::Decision, scene::Mute as Switch};
use std::io;

pub(crate) trait Keys {
    fn next(&mut self) -> io::Result<(Decision, bool, Switch)>;
    fn window(&mut self, voice: &Voice) -> io::Result<()>;
}

impl Keys for Box<dyn Keys + Send> {
    fn next(&mut self) -> io::Result<(Decision, bool, Switch)> {
        (**self).next()
    }

    fn window(&mut self, voice: &Voice) -> io::Result<()> {
        (**self).window(voice)
    }
}

pub(crate) fn run(mut panel: impl Keys, voice: &Voice) -> io::Result<()> {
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

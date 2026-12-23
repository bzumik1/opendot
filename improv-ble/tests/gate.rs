#![cfg(target_os = "linux")]

mod common;

use common::{
    millis,
    panel::{Panel, World},
};
use opendot_peripherals::input::{
    Action::{Press, Release},
    Button,
    Event::{self, Lost, MuteSwitch},
};
use std::{io::ErrorKind, rc::Rc, time::Duration};

const ACTION: Event = Event::Button(Button::Action, Press);
const LIFTED: Event = Event::Button(Button::Action, Release);

struct Reader {
    world: Rc<World>,
    gate: improv_ble::gate::Gate<Panel>,
}

impl Reader {
    fn new(world: Rc<World>) -> Self {
        let gate = Panel::gate(&world);
        Self { world, gate }
    }

    fn read(&mut self) -> Vec<Event> {
        let world = self.world.clone();
        let batch = self
            .gate
            .events(&move || world.now(), Duration::from_secs(1));
        batch.unwrap().into_iter().map(|(_, event)| event).collect()
    }
}

#[test]
fn a_mute_press_blocks_action_until_the_switch_reports() {
    let world = World::simulated();
    world.key(millis(100), Button::Mute, true);
    world.key(millis(200), Button::Mute, false);
    world.key(millis(300), Button::Action, true);
    world.mute_switch(millis(400), true);
    world.key(millis(500), Button::Action, false);
    world.key(millis(600), Button::Action, true);
    let mut reader = Reader::new(world);
    assert_eq!(reader.read(), [Event::Button(Button::Mute, Press)]);
    assert_eq!(reader.read(), [Event::Button(Button::Mute, Release)]);
    assert_eq!(reader.read(), [Lost]);
    assert_eq!(reader.read(), [MuteSwitch(true)]);
    assert_eq!(reader.read(), [LIFTED]);
    assert_eq!(reader.read(), [ACTION]);
}

#[test]
fn a_mute_key_held_at_start_or_after_an_overflow_blocks_action() {
    for overflow in [false, true] {
        let world = World::simulated();
        let mut reader;
        if overflow {
            reader = Reader::new(world.clone());
            world.hold_down(Some(Button::Mute));
            world.overflow(millis(100));
            assert_eq!(reader.read(), [Lost]);
        } else {
            world.hold_down(Some(Button::Mute));
            reader = Reader::new(world.clone());
        }
        world.key(millis(200), Button::Mute, false);
        world.key(millis(300), Button::Action, true);
        assert_eq!(reader.read(), [Event::Button(Button::Mute, Release)]);
        assert_eq!(reader.read(), [Lost]);
    }
}

#[test]
fn an_overflow_discards_the_whole_batch() {
    let world = World::simulated();
    world.hold(millis(100), Duration::ZERO);
    world.overflow(millis(100));
    world.key(millis(200), Button::Action, true);
    world.key(millis(300), Button::Action, false);
    let mut reader = Reader::new(world);
    assert_eq!(reader.read(), [Lost]);
    assert_eq!(reader.read(), [ACTION]);
    assert_eq!(reader.read(), [LIFTED]);
}

#[test]
fn an_incomplete_report_is_lost() {
    let world = World::simulated();
    world.fragment(millis(100), &[(1, Button::Action.code(), 1)]);
    assert_eq!(Reader::new(world).read(), [Lost]);
}

#[test]
fn a_flood_of_reports_is_an_error() {
    let world = World::simulated();
    for _ in 0..9 {
        world.mute_switch(millis(100), true);
    }
    let clock = world.clone();
    let result = Panel::gate(&world).events(&move || clock.now(), Duration::from_secs(1));
    assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
}

#[test]
fn a_mute_press_after_a_switch_report_in_the_same_batch_still_blocks_action() {
    let world = World::simulated();
    world.mute_switch(millis(100), true);
    world.key(millis(100), Button::Mute, true);
    world.key(millis(200), Button::Mute, false);
    world.key(millis(300), Button::Action, true);
    let mut reader = Reader::new(world);
    assert_eq!(
        reader.read(),
        [MuteSwitch(true), Event::Button(Button::Mute, Press)]
    );
    assert_eq!(reader.read(), [Event::Button(Button::Mute, Release)]);
    assert_eq!(reader.read(), [Lost]);
}

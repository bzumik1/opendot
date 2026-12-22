mod common;

use common::only;
use opendot_room_temp::{
    calibration::Calibration,
    estimator::{Estimate, Estimator, Input, State},
    sensors::Sensor,
};
use std::time::Duration;

const C_AIR: f64 = 60.0;
const C_BOARD: f64 = 200.0;
const C_SOC: f64 = 15.0;
const G_AIR_ROOM: f64 = 0.15;
const G_AIR_BOARD: f64 = 0.20;
const G_BOARD_ROOM: f64 = 0.10;
const G_BOARD_SOC: f64 = 0.5;
const P_BOARD_IDLE: f64 = 1.0;
const P_SOC_IDLE: f64 = 0.7875;
const SAMPLE: u32 = 10;
const SPEAKER: Load = Load {
    board: 2.0,
    soc: 0.0,
    air: 0.0,
};
const LED_RING: Load = Load {
    board: 0.0,
    soc: 0.0,
    air: 1.0,
};
const CPU_SPIKE: Load = Load {
    board: 0.0,
    soc: 3.0,
    air: 0.0,
};
const NONE: Load = Load {
    board: 0.0,
    soc: 0.0,
    air: 0.0,
};
const CALIBRATED: &str = "offset = 5.5";

#[derive(Clone, Copy)]
struct Load {
    board: f64,
    soc: f64,
    air: f64,
}

struct Model {
    room: f64,
    air: f64,
    board: f64,
    soc: f64,
}

impl Model {
    fn cold(room: f64) -> Self {
        Model {
            room,
            air: room,
            board: room,
            soc: room,
        }
    }

    fn step(&mut self, load: Load) {
        let air =
            (self.room - self.air) * G_AIR_ROOM + (self.board - self.air) * G_AIR_BOARD + load.air;
        let board = (self.room - self.board) * G_BOARD_ROOM
            + (self.air - self.board) * G_AIR_BOARD
            + (self.soc - self.board) * G_BOARD_SOC
            + P_BOARD_IDLE
            + load.board;
        let soc = (self.board - self.soc) * G_BOARD_SOC + P_SOC_IDLE + load.soc;
        self.air += air / C_AIR;
        self.board += board / C_BOARD;
        self.soc += soc / C_SOC;
    }

    fn settled(room: f64) -> Self {
        let mut model = Model::cold(room);
        for _ in 0..43_200 {
            model.step(NONE);
        }
        model
    }

    fn ntc0_millidegrees(&self) -> i32 {
        (self.air * 1000.0).round() as i32
    }
}

struct Run {
    model: Model,
    estimator: Estimator,
    uptime: f64,
}

impl Run {
    fn new(model: Model, calibration: &str, uptime: f64) -> Self {
        Run {
            model,
            estimator: Estimator::new(Calibration::parse(calibration).unwrap()),
            uptime,
        }
    }

    fn advance(
        &mut self,
        seconds: u32,
        load: Load,
        loaded: Option<bool>,
        mut visit: impl FnMut(u32, Estimate, f64),
    ) {
        for second in 1..=seconds {
            self.model.step(load);
            self.uptime += 1.0;
            if second % SAMPLE == 0 {
                let snapshot = only(Sensor::Ntc0, self.model.ntc0_millidegrees());
                let estimate = self
                    .estimator
                    .update(&Input {
                        snapshot: &snapshot,
                        elapsed: Duration::from_secs(SAMPLE.into()),
                        uptime: Duration::from_secs_f64(self.uptime),
                        loaded,
                    })
                    .unwrap();
                visit(second, estimate, estimate.room - self.model.room);
            }
        }
    }
}

#[test]
fn the_model_has_the_intended_steady_rise_and_time_constant() {
    let steady = Model::settled(20.0);
    assert!((steady.air - 20.0 - 5.5).abs() < 0.01);
    let mut model = Model::cold(20.0);
    let mut seconds = 0;
    while model.air - 20.0 < 0.632 * 5.5 {
        model.step(NONE);
        seconds += 1;
    }
    let minutes = f64::from(seconds) / 60.0;
    assert!((20.0..=25.0).contains(&minutes), "{minutes}");
}

#[test]
fn cold_start_is_flagged_and_converges_by_the_default_warm_up() {
    let mut run = Run::new(Model::cold(20.0), CALIBRATED, 0.0);
    let mut first = None;
    let mut last = None;
    run.advance(6000, NONE, Some(false), |second, estimate, error| {
        first.get_or_insert(error);
        if second < 6000 {
            assert_eq!(estimate.state, State::WarmingUp);
            assert!(!estimate.trustworthy());
        }
        last = Some((estimate.state, error));
    });
    assert!(first.unwrap() < -5.0, "{first:?}");
    let (state, error) = last.unwrap();
    assert_eq!(state, State::Settled);
    assert!(error.abs() < 0.3, "{error}");
}

#[test]
fn steady_idle_is_exact_to_a_tenth() {
    let mut run = Run::new(Model::settled(21.5), CALIBRATED, 43_200.0);
    run.advance(3600, NONE, Some(false), |_, estimate, error| {
        assert!(error.abs() < 0.1, "{error}");
        assert!(estimate.trustworthy());
    });
}

fn load_and_recover(load: Load, minimum_error: f64) {
    let mut run = Run::new(Model::settled(21.0), CALIBRATED, 43_200.0);
    run.advance(600, NONE, Some(false), |_, estimate, _| {
        assert_eq!(estimate.state, State::Settled);
    });
    let mut worst = 0.0f64;
    run.advance(3000, load, Some(true), |_, estimate, error| {
        assert_eq!(estimate.state, State::LoadSettling);
        assert!(!estimate.trustworthy());
        worst = worst.max(error.abs());
    });
    assert!(worst > minimum_error, "{worst}");
    let mut settled_at = None;
    let mut settled_samples = 0;
    run.advance(14_400, NONE, Some(false), |second, estimate, error| {
        if second < 6000 {
            assert_eq!(estimate.state, State::LoadSettling, "{second}");
        }
        if second > 6000 {
            assert_eq!(estimate.state, State::Settled, "{second}");
        }
        if estimate.state == State::Settled {
            settled_at.get_or_insert(second);
            settled_samples += 1;
            assert!(error.abs() < 0.3, "{second}: {error}");
        }
    });
    assert!(settled_at.unwrap() >= 6000);
    assert!(settled_samples > 800);
}

#[test]
fn a_speaker_load_for_fifty_minutes() {
    load_and_recover(SPEAKER, 2.0);
}

#[test]
fn an_led_ring_load_for_fifty_minutes() {
    load_and_recover(LED_RING, 1.0);
}

#[test]
fn a_short_cpu_spike_stays_within_a_third_of_a_degree() {
    let mut run = Run::new(Model::settled(19.0), CALIBRATED, 43_200.0);
    run.advance(600, NONE, Some(false), |_, _, _| {});
    let mut worst = 0.0f64;
    run.advance(30, CPU_SPIKE, Some(false), |_, _, error| {
        worst = worst.max(error.abs());
    });
    run.advance(3600, NONE, Some(false), |_, estimate, error| {
        worst = worst.max(error.abs());
        assert_eq!(estimate.state, State::Settled);
    });
    assert!(worst < 0.3, "{worst}");
}

#[test]
fn a_room_step_down_is_followed() {
    let mut run = Run::new(Model::settled(20.0), CALIBRATED, 43_200.0);
    run.advance(600, NONE, Some(false), |_, _, _| {});
    run.model.room = 17.0;
    let mut previous = f64::INFINITY;
    let mut after_half_an_hour = None;
    let mut last = None;
    run.advance(7500, NONE, Some(false), |second, estimate, error| {
        assert!(estimate.room <= previous + 1e-9);
        previous = estimate.room;
        if second == 1800 {
            after_half_an_hour = Some(error);
        }
        last = Some((estimate.room, error));
    });
    assert!(after_half_an_hour.unwrap() > 0.3);
    let (room, error) = last.unwrap();
    assert!(error.abs() < 0.3, "{error}");
    assert!((room - 17.0).abs() < 0.3);
}

#[test]
fn a_cold_room_stays_valid() {
    let mut run = Run::new(Model::cold(-5.0), CALIBRATED, 0.0);
    run.advance(6000, NONE, Some(false), |_, estimate, _| {
        assert!(estimate.room > -11.0 && estimate.room < -4.0);
    });
    let mut run = Run::new(Model::settled(-5.0), CALIBRATED, 43_200.0);
    assert_eq!(run.model.ntc0_millidegrees(), 500);
    run.advance(1800, NONE, Some(false), |_, estimate, error| {
        assert!(error.abs() < 0.1, "{error}");
        assert!(estimate.trustworthy());
    });
}

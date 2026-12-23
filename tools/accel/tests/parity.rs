mod common;

use common::{Spec, Sys};
use opendot_accel::{accel, files::Tree};
use opendot_peripherals::{accel as agent, files as agent_files};

fn specs() -> Vec<Spec> {
    let at_100 = || Spec {
        raw: ["100", "-200", "1000"],
        frequency: "100",
        ..Spec::default()
    };
    vec![
        at_100(),
        Spec {
            raw: ["-2048", "2047", "0"],
            ..at_100()
        },
        Spec {
            raw: ["2048", "0", "0"],
            ..at_100()
        },
        Spec {
            raw: ["0", "0", "-2049"],
            ..at_100()
        },
        Spec {
            raw: ["", "0", "0"],
            ..at_100()
        },
        Spec {
            scale: ["0.117679"; 3],
            ..at_100()
        },
        Spec {
            scale: ["0.009806", "0.019613", "0.009806"],
            ..at_100()
        },
        Spec {
            scale: ["0.5"; 3],
            ..at_100()
        },
        Spec {
            scale: ["0.050000"; 3],
            ..at_100()
        },
        Spec {
            frequency_available: "1 10 25",
            ..at_100()
        },
        Spec {
            matrix: "0, -1, 0; 1, 0, 0; 0, 0, 1",
            ..at_100()
        },
        Spec {
            matrix: "0.6, -0.8, 0; 0.8, 0.6, 0; 0, 0, 1",
            ..at_100()
        },
        Spec {
            matrix: "1, 0, 0; 0, 1, 0; 0, 0, -1",
            ..at_100()
        },
        Spec {
            matrix: "2, 0, 0; 0, 2, 0; 0, 0, 2",
            ..at_100()
        },
        Spec {
            matrix: "1, 0, 0; 0, 1, 0",
            ..at_100()
        },
        Spec {
            matrix: "1, 0, 0; 0, nan, 0; 0, 0, 1",
            ..at_100()
        },
    ]
}

#[test]
fn the_tool_and_the_agent_read_an_accelerometer_alike() {
    let mut accepted = 0;
    let specs = specs();
    for (number, spec) in specs.iter().enumerate() {
        let sys = Sys::new();
        sys.sensor(3, "lis2dh12_accel", spec);
        let tool = accel::read(&Tree::new(sys.sys()))
            .map(|r| (r.device, r.name, r.settings, r.acceleration))
            .map_err(|e| e.to_string());
        let tree = agent_files::Tree::new(sys.sys());
        let agent = agent::Sensor::open(&tree)
            .and_then(|s| {
                let acceleration = s.read(&tree)?;
                Ok((s.found.device, s.found.name, s.settings, acceleration))
            })
            .map_err(|e| e.to_string());
        assert_eq!(format!("{tool:?}"), format!("{agent:?}"), "case {number}");
        accepted += usize::from(tool.is_ok());
    }
    assert!(accepted >= 4 && accepted <= specs.len() - 6, "{accepted}");
}

#[test]
fn the_tool_and_the_agent_find_the_same_device() {
    type Setup = fn(&Sys);
    let setups: [(Setup, bool); 6] = [
        (|_| {}, false),
        (
            |s| {
                s.sensor(2, "lis2dw12", &Spec::default());
            },
            true,
        ),
        (
            |s| {
                s.iio(0, "tsl2540");
            },
            false,
        ),
        (
            |s| {
                s.sensor(0, "lis2dw12", &Spec::default());
                s.sensor(1, "lis2dh12_accel", &Spec::default());
            },
            false,
        ),
        (|s| s.client("0-0019", "lis2dh12_accel", false), false),
        (|s| s.client("0-0019", "lis2dw12", true), false),
    ];
    for (number, (setup, found)) in setups.into_iter().enumerate() {
        let sys = Sys::new();
        setup(&sys);
        let tool = accel::discover(&Tree::new(sys.sys()));
        let agent = agent::discover(&agent_files::Tree::new(sys.sys()));
        assert_eq!(tool.is_ok(), found, "case {number}");
        match (tool, agent) {
            (Ok(tool), Ok(agent)) => {
                assert_eq!((tool.device, tool.name), (agent.device, agent.name));
            }
            (Err(_), Err(_)) => {}
            other => panic!("case {number}: {other:?}"),
        }
    }
}

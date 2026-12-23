mod common;

use common::Sysfs;
use opendot_peripherals::{files as agent_files, room as agent};
use opendot_room_temp::{
    calibration::Calibration,
    estimator::{Estimator, Input},
    sensors::Snapshot,
};
use std::time::Duration;

const FILES: [&str; 34] = [
    "",
    "offset = 4.25\n",
    "offset = -10\n",
    "offset = 30\n",
    "offset = -10.5\n",
    "offset = 30.01\n",
    "offset = 1\noffset = 1\n",
    "offset = nan\n",
    "offset = inf\n",
    "offset =\n",
    "offset\n",
    "= 3\n",
    "offset = 3 = 4\n",
    "# offset = 3\n",
    "\n  offset=3  \n\n",
    "warm_up = 0\nload_settle = 0\n",
    "warm_up = 86400\nload_settle = 86400\nsmoothing = 86400\n",
    "warm_up = 86401\n",
    "load_settle = -1\n",
    "smoothing = 600\noffset = 2\n",
    "ntc0.weight = 1\n",
    "ntc0.weight = 0.5\nntc1.weight = 0.5\noffset = 3\n",
    "ntc0.weight = 1.5\nntc1.weight = -1\nntc4.weight = 0.5\noffset = 3\n",
    "ntc0.weight = 0.5\nntc1.weight = 0.4\n",
    "ntc0.weight = 0\nntc1.weight = 1\n",
    "ntc3.weight = 2.1\n",
    "ntc2.weight = 1\n",
    "ntc5.weight = 1\n",
    "ntc0.colour = 1\n",
    "ntc0.time_constant = 300\noffset = 3\n",
    "ntc1.time_constant = 300\n",
    "ntc0.weight = 0.5\nntc0.time_constant = 60\nntc1.weight = 0.5\nntc1.time_constant = 1200\nsmoothing = 120\noffset = 4\nwarm_up = 600\nload_settle = 300\n",
    "ntc0.weight = 1\nntc3.time_constant = 60\n",
    "colour = 3\n",
];

fn both(
    text: &str,
) -> (
    Result<Calibration, String>,
    Result<agent::Calibration, String>,
) {
    (
        Calibration::parse(text).map_err(|e| e.to_string()),
        agent::Calibration::parse(text).map_err(|e| e.to_string()),
    )
}

#[test]
fn the_tool_and_the_agent_read_a_calibration_alike() {
    let mut accepted = 0;
    for text in FILES {
        let (tool, agent) = both(text);
        assert_eq!(format!("{tool:?}"), format!("{agent:?}"), "{text:?}");
        accepted += usize::from(tool.is_ok());
    }
    assert!(accepted >= 10 && accepted <= FILES.len() - 10, "{accepted}");
    assert_eq!(
        format!("{:?}", Calibration::default()),
        format!("{:?}", agent::Calibration::default())
    );
}

#[test]
fn the_tool_and_the_agent_estimate_the_same_temperature() {
    let steps: [(u64, Option<bool>, [i64; 5]); 10] = [
        (60, Some(false), [31_000, 32_000, 25_000, 33_000, 34_000]),
        (60, Some(false), [31_500, 32_100, 25_000, 33_300, 34_900]),
        (60, Some(true), [36_000, 37_000, 25_000, 39_000, 41_000]),
        (300, Some(false), [35_000, 36_000, 25_000, 37_000, 39_000]),
        (300, None, [33_000, 34_000, 25_000, 35_000, 36_000]),
        (301, Some(false), [32_000, 33_000, 25_000, 34_000, 35_000]),
        (900, Some(false), [31_000, 32_000, 25_000, 33_000, 34_000]),
        (901, Some(false), [29_000, 30_000, 25_000, 31_000, 32_000]),
        (60, Some(false), [130_000, 30_000, 25_000, 31_000, 32_000]),
        (6000, Some(false), [28_000, 29_000, 25_000, 30_000, 31_000]),
    ];
    let mut compared = 0;
    for text in FILES {
        let (Ok(tool), Ok(agent)) = both(text) else {
            continue;
        };
        let (mut tool, mut agent) = (Estimator::new(tool), agent::Estimator::new(agent));
        let mut uptime = 0;
        for (elapsed, loaded, board) in steps {
            uptime += elapsed;
            let sysfs = Sysfs::new();
            sysfs.board(board);
            let (elapsed, up) = (Duration::from_secs(elapsed), Duration::from_secs(uptime));
            let ours = tool
                .update(&Input {
                    snapshot: &Snapshot::take(&sysfs.tree()),
                    elapsed,
                    uptime: up,
                    loaded,
                })
                .map_err(|e| e.to_string());
            let theirs = agent
                .update(&agent::Input {
                    snapshot: &agent::Snapshot::take(
                        &agent_files::Tree::new(&sysfs.0),
                        agent::Sensor::ALL,
                    ),
                    elapsed,
                    uptime: up,
                    loaded,
                })
                .map_err(|e| e.to_string());
            assert_eq!(
                format!("{ours:?}"),
                format!("{theirs:?}"),
                "{text:?} at {uptime} s"
            );
            compared += usize::from(ours.is_ok());
        }
    }
    assert!(compared > 50, "{compared}");
}

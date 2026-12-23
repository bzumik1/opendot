use std::error::Error;
use std::thread::sleep;
use std::time::{Duration, Instant};

use mic_ipc::{CLEAN_SAMPLES, Client, Config, Identity, MICS_SAMPLES, Output, Status};

type Outcome = Result<(), Box<dyn Error>>;

fn wait_for(client: &Client, done: impl Fn(&Status) -> bool) -> Result<Status, Box<dyn Error>> {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let status = client.status();
        if done(&status) {
            return Ok(status);
        }
        if Instant::now() > end {
            return Err(format!("timed out: {status:?}").into());
        }
        sleep(Duration::from_millis(5));
    }
}

fn credentials(process: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let status = std::fs::read_to_string(format!("/proc/{process}/status"))?;
    Ok(["Uid:", "Gid:", "Groups:", "CapPrm:", "CapEff:", "CapAmb:"]
        .iter()
        .filter_map(|name| status.lines().find_map(|line| line.strip_prefix(name)))
        .map(|values| values.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect())
}

#[test]
#[ignore = "needs root and ECHO_MICD, run tools/test-echo-mic-ipc.sh"]
fn root_starts_the_helper_as_its_own_user() -> Outcome {
    let program = std::env::var("ECHO_MICD")?;
    let own = credentials("self")?;
    assert_eq!(own.first().map(String::as_str), Some("0 0 0 0"));
    assert!(own.get(2).is_some_and(|groups| !groups.is_empty()));

    let mut config = Config::new(&program);
    config.block_deadline = Duration::from_secs(5);
    config.start_deadline = Duration::from_secs(10);
    let refused = Client::start(config.clone())?;
    let status = wait_for(&refused, |status| status.last_exit.is_some())?;
    assert_eq!(status.last_exit.and_then(|exit| exit.code()), Some(77));
    drop(refused);

    config.identity = Identity::new(760, 760);
    let mut client = Client::start(config)?;
    let status = wait_for(&client, |status| status.ready)?;
    let pid = status.pid.ok_or("no process id")?;
    assert_eq!(
        credentials(&pid.to_string())?,
        [
            "760 760 760 760",
            "760 760 760 760",
            "",
            "0000000000000000",
            "0000000000000000",
            "0000000000000000",
        ]
    );
    client.gate_opened();
    let mics = Box::new([0; MICS_SAMPLES]);
    let mut clean = [1; CLEAN_SAMPLES];
    assert_eq!(client.process(&mics, None, &mut clean), Output::Clean);
    Ok(())
}

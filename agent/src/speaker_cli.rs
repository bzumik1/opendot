#![cfg_attr(not(opendot_ul9), allow(dead_code))]

use crate::{
    announce::Player,
    http_source::{MediaOrigin, Origin},
    output::{Order, Output, Playback, Transport},
    speaker::Ceiling,
    stop::Closing,
    voice::Voice,
};
use opendot_speaker_dsp::{Rate, Refusal, Tuning, store::Marker};
use std::{
    ffi::OsString,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

pub const OUTPUT_FLAG: &str = "--output";
pub const CEILING_FLAG: &str = "--speaker-ceiling-dbfs";
const PROFILE: &str = "/data/opendot/speaker/profile";
const MARKER: &str = "/run/opendot-speaker-profile-in-use";
const SETTLE: Duration = Duration::from_millis(3500);

pub struct Setup {
    pub ceiling: Ceiling,
    pub sources: Vec<Origin>,
    pub media: Vec<MediaOrigin>,
}

pub struct Installed {
    pub playback: Arc<dyn Playback>,
    pub player: Option<Arc<Player>>,
    pub output: Arc<Output>,
    in_use: InUse,
}

type InUse = Arc<Mutex<Option<Marker>>>;

pub fn flat() -> Tuning {
    Tuning::flat(Rate::Hz96000, Refusal::Missing)
}

fn load() -> (Tuning, InUse) {
    let owner = unsafe { libc::geteuid() };
    let (bytes, marker) =
        opendot_speaker_dsp::store::open(Path::new(PROFILE), Path::new(MARKER), owner);
    (
        Tuning::load(bytes, Rate::Hz96000),
        Arc::new(Mutex::new(marker)),
    )
}

fn stopped_cleanly(in_use: &InUse) {
    let marker = in_use.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(Err(error)) = marker.map(Marker::stopped_cleanly) {
        eprintln!("output: the next start plays flat: {error}");
    }
}

fn closed_cleanly(in_use: &InUse, output: &Output) {
    if output.failed() {
        eprintln!("output: the speaker failed, the next start plays flat");
    } else {
        stopped_cleanly(in_use);
    }
}

pub enum Failure {
    Unbuildable(String),
    Unavailable(String),
}

impl Failure {
    pub fn into_message(self) -> String {
        match self {
            Failure::Unbuildable(reason) | Failure::Unavailable(reason) => reason,
        }
    }
}

struct Unavailable;

impl Playback for Unavailable {
    fn announce(&self, _url: &str, _order: Order) -> Result<(), String> {
        Err("the speaker is unavailable".into())
    }

    fn play(&self, _url: &str, _order: Order) -> Result<(), String> {
        Err("the speaker is unavailable".into())
    }

    fn enqueue(&self, _url: &str, _order: Order) -> Result<(), String> {
        Err("the speaker is unavailable".into())
    }

    fn transport(&self, _transport: Transport) {}

    fn stop(&self) {}
}

pub fn once_ceiling(current: &mut Option<Ceiling>, value: &str) -> Result<(), String> {
    let ceiling = Ceiling::parse(value)?;
    if current.replace(ceiling).is_some() {
        return Err(format!("{CEILING_FLAG} can be given once"));
    }
    Ok(())
}

pub fn parse(tail: &[OsString]) -> Result<Option<Setup>, String> {
    if tail.first().is_none_or(|flag| flag != OUTPUT_FLAG) {
        return Ok(None);
    }
    let mut selected = false;
    let mut ceiling = None;
    let mut sources = Vec::new();
    let mut media = Vec::new();
    #[cfg(feature = "announce-https")]
    let mut secure = crate::Secure::default();
    let mut args = tail.iter();
    while let Some(flag) = args.next() {
        let flag = flag.to_str().ok_or("arguments must be UTF-8")?;
        let value = args
            .next()
            .and_then(|value| value.to_str())
            .ok_or(format!("{flag} needs a UTF-8 value"))?;
        match flag {
            OUTPUT_FLAG if value != "speaker" => {
                return Err(format!("unknown output {value:?}: use speaker"));
            }
            OUTPUT_FLAG if selected => return Err(format!("{OUTPUT_FLAG} can be given once")),
            OUTPUT_FLAG => selected = true,
            CEILING_FLAG => once_ceiling(&mut ceiling, value)?,
            #[cfg(feature = "announce-https")]
            "--announce-source" if value.starts_with("https://") => {
                secure.sites.push(crate::https_source::Site::parse(value)?);
            }
            #[cfg(feature = "announce-https")]
            "--announce-address" => secure.pins.push(crate::https_source::Pin::parse(value)?),
            #[cfg(feature = "announce-https")]
            "--announce-ca" if secure.ca.is_some() => {
                return Err("--announce-ca can be given once".into());
            }
            #[cfg(feature = "announce-https")]
            "--announce-ca" => secure.ca = Some(value.into()),
            "--announce-source" => sources.push(Origin::parse(value)?),
            "--media-source" => MediaOrigin::add(&mut media, value)?,
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    #[cfg(feature = "announce-https")]
    sources.extend(secure.sources()?);
    if sources.is_empty() {
        return Err("--output speaker needs --announce-source".into());
    }
    Ok(Some(Setup {
        ceiling: ceiling.unwrap_or(Ceiling::new(crate::speaker::DEFAULT_CEILING)?),
        sources,
        media,
    }))
}

#[cfg(all(feature = "speaker-output", any(opendot_aloop, opendot_ul9)))]
pub fn build(
    sources: Vec<Origin>,
    media: Vec<MediaOrigin>,
    ceiling: Ceiling,
    tuning: Tuning,
    output: Arc<Output>,
    voice: Option<Arc<Voice>>,
    tap: crate::OutputTap,
) -> Result<Arc<Player>, Failure> {
    use crate::{
        speaker::Speaker,
        speaker_board::Hardware,
        speaker_tone::{Tone, processor},
    };
    output.set_percent(0, "the speaker start");
    let speaker = Tone::new(tuning, ceiling, Arc::clone(&output), processor())
        .and_then(|tone| Speaker::new(Hardware::production()?, tone))
        .map_err(Failure::Unavailable)?;
    crate::player_with_sink(sources, media, Box::new(speaker), output, voice, true, tap)
        .map_err(Failure::Unbuildable)
}

#[cfg(not(any(opendot_aloop, opendot_ul9)))]
pub fn build(
    _sources: Vec<Origin>,
    _media: Vec<MediaOrigin>,
    _ceiling: Ceiling,
    _tuning: Tuning,
    _output: Arc<Output>,
    _voice: Option<Arc<Voice>>,
    _tap: crate::OutputTap,
) -> Result<Arc<Player>, Failure> {
    Err(Failure::Unbuildable(
        "this build has no ALSA backend for --output speaker".into(),
    ))
}

pub fn install(setup: Setup, voice: &Arc<Voice>) -> Result<Installed, String> {
    let output = Arc::new(Output::default());
    let (tuning, in_use) = load();
    let built = build(
        setup.sources,
        setup.media,
        setup.ceiling,
        tuning,
        Arc::clone(&output),
        Some(Arc::clone(voice)),
        None,
    );
    installed(built, output, in_use)
}

fn installed(
    built: Result<Arc<Player>, Failure>,
    output: Arc<Output>,
    in_use: InUse,
) -> Result<Installed, String> {
    match built {
        Ok(player) => Ok(Installed {
            playback: player.clone(),
            player: Some(player),
            output,
            in_use,
        }),
        Err(Failure::Unbuildable(reason)) => Err(reason),
        Err(Failure::Unavailable(reason)) => {
            eprintln!("output: speaker unavailable, continuing without playback: {reason}");
            output.fail();
            stopped_cleanly(&in_use);
            Ok(Installed {
                playback: Arc::new(Unavailable),
                player: None,
                output,
                in_use,
            })
        }
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        if let Some(player) = &self.player {
            player.close();
            if !player.wait_closed(Instant::now() + SETTLE) {
                return;
            }
        }
        closed_cleanly(&self.in_use, &self.output);
    }
}

pub struct Both {
    player: Arc<Player>,
    other: Arc<dyn Closing>,
    output: Arc<Output>,
    in_use: InUse,
}

impl Closing for Both {
    fn close(&self) {
        self.player.close();
        self.other.close();
    }

    fn wait_closed(&self, deadline: Instant) -> bool {
        let player = self.player.wait_closed(deadline);
        let closed = self.other.wait_closed(deadline) && player;
        if closed {
            closed_cleanly(&self.in_use, &self.output);
        }
        closed
    }
}

pub fn closing(other: Arc<dyn Closing>, installed: Option<&Installed>) -> Arc<dyn Closing> {
    match installed.and_then(|installed| Some((installed.player.as_ref()?, installed))) {
        Some((player, installed)) => Arc::new(Both {
            player: Arc::clone(player),
            other,
            output: Arc::clone(&installed.output),
            in_use: Arc::clone(&installed.in_use),
        }),
        None => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tail(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    const SOURCE: &str = "http://127.0.0.1:8000/announce/";

    #[test]
    fn a_tail_that_does_not_start_with_the_output_option_is_not_ours() {
        assert!(parse(&[]).unwrap().is_none());
        assert!(
            parse(&tail(&["--action-once-fd3", "--name", "x"]))
                .unwrap()
                .is_none()
        );
        assert!(
            parse(&tail(&["--announce-source", SOURCE, "--output", "speaker"]))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_defaults_and_the_given_values_are_taken() {
        let setup = parse(&tail(&["--output", "speaker", "--announce-source", SOURCE]))
            .unwrap()
            .unwrap();
        assert_eq!(setup.ceiling.dbfs(), -31);
        assert_eq!(setup.sources.len(), 1);
        let setup = parse(&tail(&[
            "--output",
            "speaker",
            "--speaker-ceiling-dbfs",
            "-20",
            "--announce-source",
            SOURCE,
            "--announce-source",
            "http://127.0.0.1:8001/other/",
            "--media-source",
            "http://10.0.0.2:8097/flow/",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(setup.ceiling.dbfs(), -20);
        assert_eq!(setup.sources.len(), 2);
        assert_eq!(setup.media.len(), 1);
    }

    #[test]
    fn everything_else_is_refused_with_a_plain_reason() {
        let cases: [(&[&str], &str); 11] = [
            (
                &["--output", "speaker"],
                "--output speaker needs --announce-source",
            ),
            (
                &["--output", "simulated", "--announce-source", SOURCE],
                "unknown output \"simulated\": use speaker",
            ),
            (
                &[
                    "--output",
                    "speaker",
                    "--output",
                    "speaker",
                    "--announce-source",
                    SOURCE,
                ],
                "--output can be given once",
            ),
            (
                &[
                    "--output",
                    "speaker",
                    "--announce-source",
                    SOURCE,
                    "--speaker-ceiling-dbfs",
                    "-11",
                ],
                "--speaker-ceiling-dbfs must be an integer from -60 to -12",
            ),
            (
                &[
                    "--output",
                    "speaker",
                    "--announce-source",
                    SOURCE,
                    "--speaker-ceiling-dbfs",
                    "-30",
                    "--speaker-ceiling-dbfs",
                    "-30",
                ],
                "--speaker-ceiling-dbfs can be given once",
            ),
            (
                &[
                    "--output",
                    "speaker",
                    "--announce-source",
                    SOURCE,
                    "--mute",
                    "x",
                ],
                "unknown option --mute",
            ),
            (
                &["--output", "speaker", "--announce-source"],
                "--announce-source needs a UTF-8 value",
            ),
            (
                &[
                    "--output",
                    "speaker",
                    "--announce-source",
                    "http://example.com:80/token/",
                ],
                "the announcement source must be http://LOOPBACK-IP:PORT/PATH/",
            ),
            (&["--output"], "--output needs a UTF-8 value"),
            (
                &[
                    "--output",
                    "speaker",
                    "--media-source",
                    "http://10.0.0.2:8097/flow/",
                ],
                "--output speaker needs --announce-source",
            ),
            (
                &[
                    "--output",
                    "speaker",
                    "--announce-source",
                    SOURCE,
                    "--media-source",
                    "http://8.8.8.8:8097/flow/",
                ],
                "the media source must be an RFC 1918 or fc00::/7 address",
            ),
        ];
        for (args, expected) in cases {
            assert_eq!(
                parse(&tail(args)).err().as_deref(),
                Some(expected),
                "{args:?}"
            );
        }
    }

    #[cfg(not(any(opendot_aloop, opendot_ul9)))]
    #[test]
    fn a_build_without_alsa_refuses_the_speaker() {
        use crate::voice::Voice;
        let setup = parse(&tail(&["--output", "speaker", "--announce-source", SOURCE]))
            .unwrap()
            .unwrap();
        let voice = Arc::new(Voice::synthetic());
        assert_eq!(
            install(setup, &voice).err().as_deref(),
            Some("this build has no ALSA backend for --output speaker")
        );
    }

    #[test]
    fn a_build_mistake_refuses_the_start() {
        let output = Arc::new(Output::default());
        let built = Err(Failure::Unbuildable("no backend".into()));
        assert_eq!(
            installed(built, output, InUse::default()).err().as_deref(),
            Some("no backend")
        );
    }

    #[test]
    fn an_unusable_speaker_leaves_the_rest_running_with_the_problem_on() {
        use crate::{
            speech::{Completion, Speaker},
            stop::Closing,
        };
        struct Mute;
        impl Speaker for Mute {
            fn speak(&self, _: &[&str], _: Order, _: Completion) -> Result<u64, String> {
                Err("unused".into())
            }
            fn hush(&self, _: u64) {}
            fn interrupt(&self) {}
            fn generation(&self) -> u64 {
                0
            }
            fn playing(&self) -> bool {
                false
            }
            fn quiet(&self) -> bool {
                true
            }
        }
        struct Idle;
        impl Closing for Idle {
            fn close(&self) {}
            fn wait_closed(&self, _: Instant) -> bool {
                true
            }
        }
        let output = Arc::new(Output::default());
        let mut link = output.attach().unwrap();
        link.subscribe();
        assert_eq!(link.pending_problem(), Some(false));
        link.problem_reported(false);
        let voice = Arc::new(Voice::synthetic());
        let built = Err(Failure::Unavailable("no amplifier".into()));
        let installed = installed(built, Arc::clone(&output), InUse::default()).unwrap();
        assert!(installed.player.is_none());
        let refusal = Err("the speaker is unavailable".to_string());
        assert_eq!(installed.playback.announce("u", Order::now()), refusal);
        assert_eq!(installed.playback.play("u", Order::now()), refusal);
        assert_eq!(installed.playback.enqueue("u", Order::now()), refusal);
        installed.playback.transport(Transport::Play);
        installed.playback.stop();
        assert_eq!(link.pending_problem(), Some(true));
        assert!(voice.set_speaker(Arc::new(Mute)));
        let other: Arc<dyn Closing> = Arc::new(Idle);
        let closing = closing(other, Some(&installed));
        closing.close();
        assert!(closing.wait_closed(Instant::now()));
        drop(installed);
    }

    #[test]
    fn a_failed_speaker_keeps_its_marker_and_a_clean_stop_removes_it() {
        let base = std::env::temp_dir().join(format!("opendot-marker-{}", std::process::id()));
        std::fs::create_dir(&base).unwrap();
        let path = base.join("in-use");
        for failed in [true, false] {
            let (_, marker) = opendot_speaker_dsp::store::open(&base.join("none"), &path, 0);
            let in_use = Arc::new(Mutex::new(marker));
            let output = Output::default();
            if failed {
                output.fail();
            }
            closed_cleanly(&in_use, &output);
            assert_eq!(path.exists(), failed);
        }
        std::fs::remove_dir(&base).unwrap();
    }
}

use std::{env, fs, process::ExitCode};

const FRAME: usize = 4;
const RATE: usize = 96_000;
const QUEUE: usize = 7_680;

fn check(
    capture: &[u8],
    reference: &[u8],
    accepted: usize,
) -> Result<(usize, usize), &'static str> {
    if capture.len() != RATE * FRAME
        || !reference.len().is_multiple_of(FRAME)
        || accepted == 0
        || accepted >= reference.len() / FRAME
    {
        return Err("invalid capture length, reference length or frame count");
    }
    let capture = capture.as_chunks::<FRAME>().0;
    let reference = reference.as_chunks::<FRAME>().0;
    let sound = |frame: &[u8; FRAME]| *frame != [0; FRAME];
    let first = reference.iter().position(sound).ok_or("silent reference")?;
    let start = capture
        .iter()
        .position(sound)
        .and_then(|i| i.checked_sub(first))
        .ok_or("cannot align the capture")?;
    let audio = &capture[start..];
    if start == 0 || audio.len() < accepted + QUEUE {
        return Err("insufficient recording around playback");
    }
    let end = audio.iter().rposition(sound).unwrap() + 1;
    if end < RATE / 250 || end >= accepted || audio[..end] != reference[..end] {
        return Err("expected a shorter exact prefix followed by silence");
    }
    let upper = reference[end..accepted]
        .iter()
        .position(sound)
        .ok_or("no nonzero queued frames were dropped")?
        + end;
    Ok((start, upper))
}

fn run() -> Result<(), &'static str> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [capture, reference, count] = args.as_slice() else {
        return Err("usage: check-stop CAPTURE REFERENCE ACCEPTED_FRAMES");
    };
    let accepted = count
        .to_str()
        .and_then(|n| n.parse().ok())
        .ok_or("invalid frame count")?;
    let capture = fs::read(capture).map_err(|_| "cannot read the capture")?;
    let reference = fs::read(reference).map_err(|_| "cannot read the reference")?;
    let (offset, prefix) = check(&capture, &reference, accepted)?;
    println!("offset={offset} prefix_max={prefix} accepted={accepted}");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Vec<u8>, Vec<u8>) {
        let reference: Vec<_> = (0u32..12000).flat_map(u32::to_le_bytes).collect();
        let mut capture = vec![0; RATE * FRAME];
        capture[100 * FRAME..4100 * FRAME].copy_from_slice(&reference[..4000 * FRAME]);
        (capture, reference)
    }

    #[test]
    fn aligns_leading_silence_and_bounds_the_stop_inside_silence() {
        let (capture, mut reference) = fixture();
        assert_eq!(check(&capture, &reference, 9600), Ok((100, 4000)));
        reference[4000 * FRAME..4100 * FRAME].fill(0);
        assert_eq!(check(&capture, &reference, 9600), Ok((100, 4100)));
        assert!(check(&capture, &reference, 4100).is_err());
    }

    #[test]
    fn rejects_changes_in_either_channel_and_stray_sound() {
        let (mut capture, reference) = fixture();
        for index in [
            0,
            500 * FRAME,
            500 * FRAME + 2,
            4200 * FRAME,
            capture.len() - 1,
        ] {
            capture[index] ^= 1;
            assert!(check(&capture, &reference, 9600).is_err());
            capture[index] ^= 1;
        }
    }

    #[test]
    fn rejects_silence_short_recordings_and_no_drop() {
        let (mut capture, reference) = fixture();
        for count in [0, 4000, 12000, usize::MAX] {
            assert!(check(&capture, &reference, count).is_err());
        }
        assert!(check(&capture[1..], &reference, 9600).is_err());
        assert!(check(&capture, &reference[1..], 9600).is_err());
        capture.rotate_right((RATE - 5000) * FRAME);
        assert!(check(&capture, &reference, 9600).is_err());
        capture.fill(0);
        assert!(check(&capture, &reference, 9600).is_err());
    }
}

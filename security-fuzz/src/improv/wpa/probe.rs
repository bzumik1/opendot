use super::*;

pub(in crate::improv) fn accepted(command: &[u8]) -> bool {
    let accepted = validate(command).is_ok();
    let plain = !command.iter().any(|byte| matches!(byte, 0 | b'\n' | b'\r'));
    assert_eq!(accepted, plain && (1..=512).contains(&command.len()));
    accepted
}

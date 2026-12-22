use super::*;
use crate::source::Source;

fn built(source: &mut Source) -> Vec<u8> {
    let mut frame = Vec::new();
    frame.extend([source.byte() % 4, 0]);
    frame.extend([source.byte() % 2, 0]);
    let mut params = vec![source.byte() % 3, 0, source.byte() % 24];
    params.extend(source.block());
    params.truncate(source.below(300));
    let length = match source.below(8) {
        0 => source.u16(),
        _ => params.len() as u16,
    };
    frame.extend(length.to_le_bytes());
    frame.extend(params);
    frame
}

pub fn frames(data: &[u8]) {
    let mut source = Source::new(data);
    let (index, opcode) = (u16::from(source.byte() % 2), u16::from(source.byte() % 3));
    let frame = match source.below(4) {
        0 => source.rest().to_vec(),
        _ => built(&mut source),
    };
    let whole = frame.len() >= 6
        && frame.len() == 6 + usize::from(u16::from_le_bytes([frame[4], frame[5]]));
    let answer = reply(index, opcode, &frame);
    assert_eq!(parse(&frame).is_ok(), whole);
    if !whole {
        assert!(answer.is_err());
        return;
    }
    let code = u16::from_le_bytes([frame[0], frame[1]]);
    let ours = matches!(code, 1 | 2) && frame[2..4] == index.to_le_bytes();
    let params = &frame[6..];
    match answer {
        Ok(Some(data)) => {
            assert!(ours && code == 1 && params[..2] == opcode.to_le_bytes());
            assert!(params[2] == 0 && data == params[3..]);
        }
        Ok(None) => assert!(!ours || params[..2] != opcode.to_le_bytes()),
        Err(_) => assert!(ours && (params.len() < 3 || code == 2 || params[2] != 0)),
    }
    let command = encode(index, opcode, params);
    assert_eq!(command.is_ok(), params.len() <= 1022);
    if let Ok(command) = command {
        let again = parse(&command).unwrap();
        assert_eq!((again.code, again.index, again.params), (opcode, index, params));
    }
}

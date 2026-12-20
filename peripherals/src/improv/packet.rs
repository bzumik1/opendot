use std::ops::RangeInclusive;

use super::Error;

const WIFI_SETTINGS_COMMAND: u8 = 0x01;
const SSID_LENGTH: RangeInclusive<usize> = 1..=32;
const PASSPHRASE_LENGTH: RangeInclusive<usize> = 8..=63;

pub struct Settings<'a> {
    pub ssid: &'a [u8],
    pub passphrase: &'a [u8],
}

pub(super) fn parse(data: &[u8]) -> Result<Settings<'_>, Error> {
    let (command, payload) = split_frame(data)?;
    if command != WIFI_SETTINGS_COMMAND {
        return Err(Error::UnknownCommand);
    }
    let (ssid, rest) = take_field(payload)?;
    let (passphrase, rest) = take_field(rest)?;
    if !rest.is_empty() {
        return Err(Error::InvalidPacket);
    }
    checked(ssid, passphrase)
}

pub(super) fn checked<'a>(ssid: &'a [u8], passphrase: &'a [u8]) -> Result<Settings<'a>, Error> {
    validate_text(ssid, SSID_LENGTH)?;
    validate_text(passphrase, PASSPHRASE_LENGTH)?;
    Ok(Settings { ssid, passphrase })
}

fn split_frame(data: &[u8]) -> Result<(u8, &[u8]), Error> {
    let Some((&checksum, body)) = data.split_last() else {
        return Err(Error::InvalidPacket);
    };
    let [command, length, payload @ ..] = body else {
        return Err(Error::InvalidPacket);
    };
    if usize::from(*length) != payload.len() {
        return Err(Error::InvalidPacket);
    }
    if checksum_of(body) != checksum {
        return Err(Error::InvalidPacket);
    }
    Ok((*command, payload))
}

fn take_field(data: &[u8]) -> Result<(&[u8], &[u8]), Error> {
    let (&length, rest) = data.split_first().ok_or(Error::InvalidPacket)?;
    let length = usize::from(length);
    if length > rest.len() {
        return Err(Error::InvalidPacket);
    }
    Ok(rest.split_at(length))
}

fn validate_text(bytes: &[u8], length: RangeInclusive<usize>) -> Result<(), Error> {
    if !length.contains(&bytes.len()) {
        return Err(Error::InvalidPacket);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::InvalidPacket)?;
    if text.chars().any(char::is_control) {
        return Err(Error::InvalidPacket);
    }
    Ok(())
}

fn checksum_of(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(command: u8, payload: &[u8]) -> Vec<u8> {
        let mut data = vec![command, payload.len() as u8];
        data.extend_from_slice(payload);
        data.push(checksum_of(&data));
        data
    }

    fn settings_payload(ssid: &[u8], passphrase: &[u8]) -> Vec<u8> {
        let mut payload = vec![ssid.len() as u8];
        payload.extend_from_slice(ssid);
        payload.push(passphrase.len() as u8);
        payload.extend_from_slice(passphrase);
        payload
    }

    fn settings_packet(ssid: &[u8], passphrase: &[u8]) -> Vec<u8> {
        frame(WIFI_SETTINGS_COMMAND, &settings_payload(ssid, passphrase))
    }

    fn assert_parses(data: &[u8], ssid: &[u8], passphrase: &[u8]) {
        let Ok(settings) = parse(data) else {
            panic!("packet {data:?} was rejected");
        };
        assert_eq!(settings.ssid, ssid);
        assert_eq!(settings.passphrase, passphrase);
    }

    fn assert_invalid(data: &[u8]) {
        assert!(
            matches!(parse(data), Err(Error::InvalidPacket)),
            "packet {data:?} was not rejected as invalid"
        );
    }

    fn assert_unknown(data: &[u8]) {
        assert!(
            matches!(parse(data), Err(Error::UnknownCommand)),
            "packet {data:?} was not rejected as an unknown command"
        );
    }

    #[test]
    fn parses_known_packet_bytes() {
        let mut data = vec![0x01, 0x0e, 0x04];
        data.extend_from_slice(b"Test");
        data.push(0x08);
        data.extend_from_slice(b"password");
        let checksum = data.iter().map(|byte| u32::from(*byte)).sum::<u32>() % 256;
        data.push(checksum as u8);
        assert_eq!(data, settings_packet(b"Test", b"password"));
        assert_parses(&data, b"Test", b"password");
    }

    #[test]
    fn parses_multibyte_utf8() {
        let ssid = "Kavárna 🐱".as_bytes();
        let passphrase = "žluťoučký kůň".as_bytes();
        assert_parses(&settings_packet(ssid, passphrase), ssid, passphrase);
    }

    #[test]
    fn parses_multibyte_at_byte_limits() {
        let ssid = "€".repeat(10).into_bytes();
        let passphrase = format!("{}x", "🐱".repeat(15)).into_bytes();
        assert_eq!(ssid.len(), 30);
        assert_eq!(passphrase.len(), 61);
        assert_parses(&settings_packet(&ssid, &passphrase), &ssid, &passphrase);
        let too_long_ssid = "€".repeat(11).into_bytes();
        assert_invalid(&settings_packet(&too_long_ssid, b"password"));
    }

    #[test]
    fn accepts_length_boundaries() {
        let longest_ssid = [b's'; 32];
        let longest_passphrase = [b'p'; 63];
        assert_parses(&settings_packet(b"s", b"12345678"), b"s", b"12345678");
        assert_parses(
            &settings_packet(&longest_ssid, &longest_passphrase),
            &longest_ssid,
            &longest_passphrase,
        );
    }

    #[test]
    fn rejects_lengths_outside_boundaries() {
        assert_invalid(&settings_packet(b"", b"password"));
        assert_invalid(&settings_packet(&[b's'; 33], b"password"));
        assert_invalid(&settings_packet(b"ssid", b"1234567"));
        assert_invalid(&settings_packet(b"ssid", &[b'p'; 64]));
    }

    #[test]
    fn rejects_open_network() {
        assert_invalid(&settings_packet(b"ssid", b""));
    }

    #[test]
    fn rejects_invalid_utf8() {
        assert_invalid(&settings_packet(b"ss\xffid", b"password"));
        assert_invalid(&settings_packet(b"ssid", b"pass\xc3word"));
        assert_invalid(&settings_packet(b"ssid", b"password\xe2\x82"));
    }

    #[test]
    fn rejects_control_characters() {
        assert_invalid(&settings_packet(b"ss\0id", b"password"));
        assert_invalid(&settings_packet(b"ssid\n", b"password"));
        assert_invalid(&settings_packet(b"ssid", b"pass\tword"));
        assert_invalid(&settings_packet(b"ssid", b"password\x7f"));
        assert_invalid(&settings_packet("ssid\u{85}".as_bytes(), b"password"));
    }

    #[test]
    fn accepts_spaces_and_punctuation() {
        assert_parses(
            &settings_packet(b" my wifi ", b" !\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~"),
            b" my wifi ",
            b" !\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~",
        );
    }

    #[test]
    fn rejects_bad_checksum() {
        let mut data = settings_packet(b"ssid", b"password");
        let last = data.len() - 1;
        data[last] = data[last].wrapping_add(1);
        assert_invalid(&data);
    }

    #[test]
    fn rejects_corrupted_byte_with_original_checksum() {
        let data = settings_packet(b"ssid", b"password");
        for index in 0..data.len() - 1 {
            let mut corrupted = data.clone();
            corrupted[index] ^= 0x20;
            assert!(
                parse(&corrupted).is_err(),
                "corruption at {index} was accepted"
            );
        }
    }

    #[test]
    fn accepts_wrapping_checksum() {
        let ssid = [0x7e; 32];
        let passphrase = [0x7e; 63];
        let data = settings_packet(&ssid, &passphrase);
        let unwrapped: u32 = data[..data.len() - 1]
            .iter()
            .map(|byte| u32::from(*byte))
            .sum();
        assert!(unwrapped > 255);
        assert_eq!(u32::from(data[data.len() - 1]), unwrapped % 256);
        assert_parses(&data, &ssid, &passphrase);
    }

    #[test]
    fn rejects_empty_and_short_input() {
        assert_invalid(&[]);
        assert_invalid(&[0x01]);
        assert_invalid(&[0x01, 0x00]);
    }

    #[test]
    fn rejects_empty_payload() {
        assert_invalid(&frame(WIFI_SETTINGS_COMMAND, &[]));
    }

    #[test]
    fn rejects_truncation_at_every_length() {
        let data = settings_packet(b"ssid", b"password");
        for length in 0..data.len() {
            assert_invalid(&data[..length]);
        }
    }

    #[test]
    fn rejects_trailing_data_after_checksum() {
        let mut data = settings_packet(b"ssid", b"password");
        data.push(0x00);
        assert_invalid(&data);
        let mut doubled = settings_packet(b"ssid", b"password");
        doubled.extend(settings_packet(b"ssid", b"password"));
        assert_invalid(&doubled);
    }

    #[test]
    fn rejects_extra_bytes_inside_payload() {
        let mut payload = settings_payload(b"ssid", b"password");
        payload.push(b'x');
        assert_invalid(&frame(WIFI_SETTINGS_COMMAND, &payload));
    }

    #[test]
    fn rejects_payload_length_mismatch() {
        let mut data = settings_packet(b"ssid", b"password");
        data[1] += 1;
        let last = data.len() - 1;
        data[last] = checksum_of(&data[..last]);
        assert_invalid(&data);
        data[1] -= 2;
        data[last] = checksum_of(&data[..last]);
        assert_invalid(&data);
    }

    #[test]
    fn rejects_maximum_payload_length_overflow() {
        let mut data = vec![WIFI_SETTINGS_COMMAND, 0xff, 0x04];
        data.extend_from_slice(b"ssid");
        data.push(checksum_of(&data));
        assert_invalid(&data);
    }

    #[test]
    fn rejects_field_lengths_overflowing_payload() {
        assert_invalid(&frame(WIFI_SETTINGS_COMMAND, &[0xff, b's', b's']));
        let mut payload = vec![0x04];
        payload.extend_from_slice(b"ssid");
        payload.push(0xff);
        payload.extend_from_slice(b"password");
        assert_invalid(&frame(WIFI_SETTINGS_COMMAND, &payload));
        let mut payload = vec![0x04];
        payload.extend_from_slice(b"ssid");
        payload.push(0x09);
        payload.extend_from_slice(b"password");
        assert_invalid(&frame(WIFI_SETTINGS_COMMAND, &payload));
    }

    #[test]
    fn rejects_missing_passphrase_field() {
        let mut payload = vec![0x04];
        payload.extend_from_slice(b"ssid");
        assert_invalid(&frame(WIFI_SETTINGS_COMMAND, &payload));
    }

    #[test]
    fn accepts_full_size_frame() {
        let payload = settings_payload(&[b'a'; 32], &[b'b'; 63]);
        assert_eq!(payload.len(), 97);
        let data = frame(WIFI_SETTINGS_COMMAND, &payload);
        assert_eq!(data.len(), 100);
        assert!(parse(&data).is_ok());
    }

    #[test]
    fn reports_other_valid_commands_as_unknown() {
        assert_unknown(&frame(0x02, &[]));
        assert_unknown(&frame(0x03, &[]));
        assert_unknown(&frame(0x00, &[]));
        assert_unknown(&frame(0xff, &[0x01, 0x02]));
        assert_unknown(&frame(0x02, &settings_payload(b"ssid", b"password")));
    }

    #[test]
    fn rejects_malformed_other_commands_as_invalid() {
        let mut data = frame(0x02, &[]);
        data[2] ^= 0x01;
        assert_invalid(&data);
        let mut data = frame(0x03, &[]);
        data.push(0x00);
        assert_invalid(&data);
        assert_invalid(&[0x02, 0x00]);
    }
}

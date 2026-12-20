use std::ops::RangeInclusive;

type Uuid = [u8; 16];

const MIN_MTU: usize = 23;
const MAX_ENTRY_LENGTH: usize = 255;

const ERROR_RESPONSE: u8 = 0x01;
const FIND_INFORMATION_REQUEST: u8 = 0x04;
const FIND_INFORMATION_RESPONSE: u8 = 0x05;
const FIND_BY_TYPE_VALUE_REQUEST: u8 = 0x06;
const FIND_BY_TYPE_VALUE_RESPONSE: u8 = 0x07;
const READ_BY_TYPE_REQUEST: u8 = 0x08;
const READ_BY_TYPE_RESPONSE: u8 = 0x09;
const READ_BY_GROUP_TYPE_REQUEST: u8 = 0x10;
const READ_BY_GROUP_TYPE_RESPONSE: u8 = 0x11;

const INVALID_HANDLE: u8 = 0x01;
const INVALID_PDU: u8 = 0x04;
const REQUEST_NOT_SUPPORTED: u8 = 0x06;
const ATTRIBUTE_NOT_FOUND: u8 = 0x0a;
const UNSUPPORTED_GROUP_TYPE: u8 = 0x10;

const SHORT_FORMAT: u8 = 0x01;
const LONG_FORMAT: u8 = 0x02;

const READ: u8 = 0x02;
const WRITE: u8 = 0x08;
const NOTIFY: u8 = 0x10;

const BASE_UUID: Uuid = [
    0xfb, 0x34, 0x9b, 0x5f, 0x80, 0x00, 0x00, 0x80, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
pub(super) const IMPROV_SERVICE: Uuid = [
    0x00, 0x80, 0x26, 0x78, 0x74, 0x27, 0x63, 0x46, 0x72, 0x22, 0x28, 0x62, 0x68, 0x77, 0x46, 0x00,
];

const PRIMARY_SERVICE: Uuid = short(0x2800);
const SECONDARY_SERVICE: Uuid = short(0x2801);
const CHARACTERISTIC: Uuid = short(0x2803);
const CLIENT_CONFIGURATION: Uuid = short(0x2902);
const GENERIC_ACCESS: Uuid = short(0x1800);
const GENERIC_ATTRIBUTE: Uuid = short(0x1801);
const DEVICE_NAME: Uuid = short(0x2a00);

const DEVICE_NAME_HANDLE: u16 = 3;
const DEVICE_NAME_VALUE: &[u8] = b"OpenDot";

struct Attribute {
    handle: u16,
    kind: Uuid,
}

struct Service {
    start: u16,
    end: u16,
    uuid: Uuid,
}

struct Characteristic {
    declaration: u16,
    properties: u8,
    uuid: Uuid,
}

struct Failure {
    handle: u16,
    code: u8,
}

static ATTRIBUTES: [Attribute; 18] = [
    attribute(1, PRIMARY_SERVICE),
    attribute(2, CHARACTERISTIC),
    attribute(3, DEVICE_NAME),
    attribute(4, PRIMARY_SERVICE),
    attribute(5, PRIMARY_SERVICE),
    attribute(6, CHARACTERISTIC),
    attribute(7, improv(0x01)),
    attribute(8, CLIENT_CONFIGURATION),
    attribute(9, CHARACTERISTIC),
    attribute(10, improv(0x02)),
    attribute(11, CLIENT_CONFIGURATION),
    attribute(12, CHARACTERISTIC),
    attribute(13, improv(0x03)),
    attribute(14, CHARACTERISTIC),
    attribute(15, improv(0x04)),
    attribute(16, CLIENT_CONFIGURATION),
    attribute(17, CHARACTERISTIC),
    attribute(18, improv(0x05)),
];

static SERVICES: [Service; 3] = [
    Service {
        start: 1,
        end: 3,
        uuid: GENERIC_ACCESS,
    },
    Service {
        start: 4,
        end: 4,
        uuid: GENERIC_ATTRIBUTE,
    },
    Service {
        start: 5,
        end: 18,
        uuid: IMPROV_SERVICE,
    },
];

static CHARACTERISTICS: [Characteristic; 6] = [
    Characteristic {
        declaration: 2,
        properties: READ,
        uuid: DEVICE_NAME,
    },
    Characteristic {
        declaration: 6,
        properties: READ | NOTIFY,
        uuid: improv(0x01),
    },
    Characteristic {
        declaration: 9,
        properties: READ | NOTIFY,
        uuid: improv(0x02),
    },
    Characteristic {
        declaration: 12,
        properties: WRITE,
        uuid: improv(0x03),
    },
    Characteristic {
        declaration: 14,
        properties: READ | NOTIFY,
        uuid: improv(0x04),
    },
    Characteristic {
        declaration: 17,
        properties: READ,
        uuid: improv(0x05),
    },
];

const fn attribute(handle: u16, kind: Uuid) -> Attribute {
    Attribute { handle, kind }
}

const fn short(value: u16) -> Uuid {
    let bytes = value.to_le_bytes();
    let mut uuid = BASE_UUID;
    uuid[12] = bytes[0];
    uuid[13] = bytes[1];
    uuid
}

const fn improv(suffix: u8) -> Uuid {
    let mut uuid = IMPROV_SERVICE;
    uuid[0] = suffix;
    uuid
}

fn compact(uuid: &Uuid) -> &[u8] {
    if uuid[..12] == BASE_UUID[..12] && uuid[14..] == BASE_UUID[14..] {
        &uuid[12..14]
    } else {
        uuid
    }
}

fn parse_uuid(bytes: &[u8]) -> Option<Uuid> {
    match bytes {
        [low, high] => Some(short(u16::from_le_bytes([*low, *high]))),
        _ => bytes.try_into().ok(),
    }
}

pub(super) fn fixed(handle: u16) -> Option<Vec<u8>> {
    if handle == DEVICE_NAME_HANDLE {
        return Some(DEVICE_NAME_VALUE.to_vec());
    }
    if let Some(service) = SERVICES.iter().find(|service| service.start == handle) {
        return Some(compact(&service.uuid).to_vec());
    }
    CHARACTERISTICS
        .iter()
        .find(|characteristic| characteristic.declaration == handle)
        .map(declaration_value)
}

fn declaration_value(characteristic: &Characteristic) -> Vec<u8> {
    let mut value = vec![characteristic.properties];
    value.extend((characteristic.declaration + 1).to_le_bytes());
    value.extend(compact(&characteristic.uuid));
    value
}

pub(super) fn discover(pdu: &[u8], mtu: usize, read: impl Fn(u16) -> Option<Vec<u8>>) -> Vec<u8> {
    let mtu = mtu.max(MIN_MTU);
    let Some((&opcode, parameters)) = pdu.split_first() else {
        return error(
            0,
            Failure {
                handle: 0,
                code: INVALID_PDU,
            },
        );
    };
    let result = match opcode {
        FIND_INFORMATION_REQUEST => find_information(parameters, mtu),
        FIND_BY_TYPE_VALUE_REQUEST => find_by_type_value(parameters, mtu, read),
        READ_BY_TYPE_REQUEST => read_by_type(parameters, mtu, read),
        READ_BY_GROUP_TYPE_REQUEST => read_by_group_type(parameters, mtu),
        _ => Err(Failure {
            handle: 0,
            code: REQUEST_NOT_SUPPORTED,
        }),
    };
    result.unwrap_or_else(|failure| error(opcode, failure))
}

fn error(opcode: u8, failure: Failure) -> Vec<u8> {
    let [low, high] = failure.handle.to_le_bytes();
    vec![ERROR_RESPONSE, opcode, low, high, failure.code]
}

fn split_range(
    parameters: &[u8],
    valid_length: impl Fn(usize) -> bool,
) -> Result<(RangeInclusive<u16>, &[u8]), Failure> {
    let [start_low, start_high, end_low, end_high, rest @ ..] = parameters else {
        return Err(Failure {
            handle: 0,
            code: INVALID_PDU,
        });
    };
    if !valid_length(rest.len()) {
        return Err(Failure {
            handle: 0,
            code: INVALID_PDU,
        });
    }
    let start = u16::from_le_bytes([*start_low, *start_high]);
    let end = u16::from_le_bytes([*end_low, *end_high]);
    if start == 0 || start > end {
        return Err(Failure {
            handle: start,
            code: INVALID_HANDLE,
        });
    }
    Ok((start..=end, rest))
}

fn not_found(range: &RangeInclusive<u16>) -> Failure {
    Failure {
        handle: *range.start(),
        code: ATTRIBUTE_NOT_FOUND,
    }
}

fn attributes_in(range: RangeInclusive<u16>) -> impl Iterator<Item = &'static Attribute> {
    ATTRIBUTES
        .iter()
        .filter(move |attribute| range.contains(&attribute.handle))
}

fn group_end(handle: u16) -> u16 {
    SERVICES
        .iter()
        .find(|service| service.start == handle)
        .map_or(handle, |service| service.end)
}

fn find_information(parameters: &[u8], mtu: usize) -> Result<Vec<u8>, Failure> {
    let (range, _) = split_range(parameters, |length| length == 0)?;
    let mut entries =
        attributes_in(range.clone()).map(|attribute| (attribute.handle, compact(&attribute.kind)));
    let (first_handle, first_uuid) = entries.next().ok_or_else(|| not_found(&range))?;
    let format = if first_uuid.len() == 2 {
        SHORT_FORMAT
    } else {
        LONG_FORMAT
    };
    let mut response = vec![FIND_INFORMATION_RESPONSE, format];
    let entries = std::iter::once((first_handle, first_uuid))
        .chain(entries)
        .take_while(|(_, uuid)| uuid.len() == first_uuid.len());
    for (handle, uuid) in entries {
        if response.len() + 2 + uuid.len() > mtu {
            break;
        }
        response.extend(handle.to_le_bytes());
        response.extend(uuid);
    }
    Ok(response)
}

fn find_by_type_value(
    parameters: &[u8],
    mtu: usize,
    read: impl Fn(u16) -> Option<Vec<u8>>,
) -> Result<Vec<u8>, Failure> {
    let (range, rest) = split_range(parameters, |length| length >= 2)?;
    let (kind, value) = rest.split_at(2);
    let kind = short(u16::from_le_bytes([kind[0], kind[1]]));
    let mut response = vec![FIND_BY_TYPE_VALUE_RESPONSE];
    let matches = attributes_in(range.clone())
        .filter(|attribute| attribute.kind == kind)
        .filter(|attribute| read(attribute.handle).as_deref() == Some(value));
    for attribute in matches {
        if response.len() + 4 > mtu {
            break;
        }
        response.extend(attribute.handle.to_le_bytes());
        response.extend(group_end(attribute.handle).to_le_bytes());
    }
    if response.len() == 1 {
        return Err(not_found(&range));
    }
    Ok(response)
}

fn read_by_type(
    parameters: &[u8],
    mtu: usize,
    read: impl Fn(u16) -> Option<Vec<u8>>,
) -> Result<Vec<u8>, Failure> {
    let (range, rest) = split_range(parameters, |length| length == 2 || length == 16)?;
    let kind = parse_uuid(rest).ok_or(Failure {
        handle: 0,
        code: INVALID_PDU,
    })?;
    let value_limit = (mtu - 4).min(MAX_ENTRY_LENGTH - 2);
    let mut response = Vec::new();
    for attribute in attributes_in(range.clone()).filter(|attribute| attribute.kind == kind) {
        let Some(mut value) = read(attribute.handle) else {
            if response.is_empty() {
                return Err(Failure {
                    handle: attribute.handle,
                    code: 2,
                });
            }
            break;
        };
        value.truncate(value_limit);
        let length = 2 + value.len();
        if response.is_empty() {
            response = vec![READ_BY_TYPE_RESPONSE, length as u8];
        } else if length != usize::from(response[1]) || response.len() + length > mtu {
            break;
        }
        response.extend(attribute.handle.to_le_bytes());
        response.extend(value);
    }
    if response.is_empty() {
        return Err(not_found(&range));
    }
    Ok(response)
}

fn read_by_group_type(parameters: &[u8], mtu: usize) -> Result<Vec<u8>, Failure> {
    let (range, rest) = split_range(parameters, |length| length == 2 || length == 16)?;
    let kind = parse_uuid(rest).ok_or(Failure {
        handle: 0,
        code: INVALID_PDU,
    })?;
    if kind == SECONDARY_SERVICE {
        return Err(not_found(&range));
    }
    if kind != PRIMARY_SERVICE {
        return Err(Failure {
            handle: *range.start(),
            code: UNSUPPORTED_GROUP_TYPE,
        });
    }
    let mut response = Vec::new();
    for service in SERVICES
        .iter()
        .filter(|service| range.contains(&service.start))
    {
        let uuid = compact(&service.uuid);
        let length = 4 + uuid.len();
        if response.is_empty() {
            response = vec![READ_BY_GROUP_TYPE_RESPONSE, length as u8];
        } else if length != usize::from(response[1]) || response.len() + length > mtu {
            break;
        }
        response.extend(service.start.to_le_bytes());
        response.extend(service.end.to_le_bytes());
        response.extend(uuid);
    }
    if response.is_empty() {
        return Err(not_found(&range));
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn discover(pdu: &[u8], mtu: usize) -> Vec<u8> {
        super::discover(pdu, mtu, fixed)
    }

    const SERVICE_LE: [u8; 16] = [
        0x00, 0x80, 0x26, 0x78, 0x74, 0x27, 0x63, 0x46, 0x72, 0x22, 0x28, 0x62, 0x68, 0x77, 0x46,
        0x00,
    ];
    const STATE_LE: [u8; 16] = [
        0x01, 0x80, 0x26, 0x78, 0x74, 0x27, 0x63, 0x46, 0x72, 0x22, 0x28, 0x62, 0x68, 0x77, 0x46,
        0x00,
    ];
    const BASE_PRIMARY_LE: [u8; 16] = [
        0xfb, 0x34, 0x9b, 0x5f, 0x80, 0x00, 0x00, 0x80, 0x00, 0x10, 0x00, 0x00, 0x00, 0x28, 0x00,
        0x00,
    ];

    fn characteristic_uuid(suffix: u8) -> Vec<u8> {
        let mut uuid = SERVICE_LE.to_vec();
        uuid[0] = suffix;
        uuid
    }

    fn concat(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    #[test]
    fn find_information_lists_short_uuids_within_mtu() {
        assert_eq!(
            discover(&[0x04, 0x01, 0x00, 0xff, 0xff], 23),
            [
                0x05, 0x01, 0x01, 0x00, 0x00, 0x28, 0x02, 0x00, 0x03, 0x28, 0x03, 0x00, 0x00, 0x2a,
                0x04, 0x00, 0x00, 0x28, 0x05, 0x00, 0x00, 0x28,
            ]
        );
    }

    #[test]
    fn find_information_stops_at_format_change() {
        let expected = concat(&[&[0x05, 0x02, 0x07, 0x00], &STATE_LE]);
        assert_eq!(discover(&[0x04, 0x07, 0x00, 0x08, 0x00], 23), expected);
        assert_eq!(discover(&[0x04, 0x07, 0x00, 0xff, 0xff], 512), expected);
        assert_eq!(
            discover(&[0x04, 0x08, 0x00, 0x09, 0x00], 23),
            [0x05, 0x01, 0x08, 0x00, 0x02, 0x29, 0x09, 0x00, 0x03, 0x28]
        );
    }

    #[test]
    fn find_information_rejects_bad_requests() {
        assert_eq!(
            discover(&[0x04, 0x00, 0x00, 0xff, 0xff], 23),
            [0x01, 0x04, 0x00, 0x00, 0x01]
        );
        assert_eq!(
            discover(&[0x04, 0x05, 0x00, 0x04, 0x00], 23),
            [0x01, 0x04, 0x05, 0x00, 0x01]
        );
        assert_eq!(
            discover(&[0x04, 0x13, 0x00, 0xff, 0xff], 23),
            [0x01, 0x04, 0x13, 0x00, 0x0a]
        );
        assert_eq!(
            discover(&[0x04, 0x01, 0x00, 0xff], 23),
            [0x01, 0x04, 0x00, 0x00, 0x04]
        );
        assert_eq!(
            discover(&[0x04, 0x01, 0x00, 0xff, 0xff, 0x00], 23),
            [0x01, 0x04, 0x00, 0x00, 0x04]
        );
    }

    #[test]
    fn mtu_below_minimum_is_raised() {
        assert_eq!(
            discover(&[0x04, 0x01, 0x00, 0xff, 0xff], 0),
            discover(&[0x04, 0x01, 0x00, 0xff, 0xff], 23)
        );
    }

    #[test]
    fn read_by_group_type_groups_by_uuid_size() {
        assert_eq!(
            discover(&[0x10, 0x01, 0x00, 0xff, 0xff, 0x00, 0x28], 23),
            [
                0x11, 0x06, 0x01, 0x00, 0x03, 0x00, 0x00, 0x18, 0x04, 0x00, 0x04, 0x00, 0x01, 0x18,
            ]
        );
        assert_eq!(
            discover(&[0x10, 0x05, 0x00, 0xff, 0xff, 0x00, 0x28], 23),
            concat(&[&[0x11, 0x14, 0x05, 0x00, 0x12, 0x00], &SERVICE_LE])
        );
        assert_eq!(
            discover(
                &concat(&[&[0x10, 0x01, 0x00, 0xff, 0xff], &BASE_PRIMARY_LE]),
                23
            ),
            discover(&[0x10, 0x01, 0x00, 0xff, 0xff, 0x00, 0x28], 23)
        );
    }

    #[test]
    fn read_by_group_type_rejects_bad_requests() {
        assert_eq!(
            discover(&[0x10, 0x13, 0x00, 0xff, 0xff, 0x00, 0x28], 23),
            [0x01, 0x10, 0x13, 0x00, 0x0a]
        );
        assert_eq!(
            discover(&[0x10, 0x01, 0x00, 0xff, 0xff, 0x01, 0x28], 23),
            [0x01, 0x10, 0x01, 0x00, 0x0a]
        );
        assert_eq!(
            discover(&[0x10, 0x01, 0x00, 0xff, 0xff, 0x03, 0x28], 23),
            [0x01, 0x10, 0x01, 0x00, 0x10]
        );
        assert_eq!(
            discover(&[0x10, 0x02, 0x00, 0x01, 0x00, 0x00, 0x28], 23),
            [0x01, 0x10, 0x02, 0x00, 0x01]
        );
        assert_eq!(
            discover(&[0x10, 0x01, 0x00, 0xff, 0xff, 0x00], 23),
            [0x01, 0x10, 0x00, 0x00, 0x04]
        );
    }

    #[test]
    fn read_by_type_returns_characteristic_declarations() {
        assert_eq!(
            discover(&[0x08, 0x01, 0x00, 0xff, 0xff, 0x03, 0x28], 23),
            [0x09, 0x07, 0x02, 0x00, 0x02, 0x03, 0x00, 0x00, 0x2a]
        );
        assert_eq!(
            discover(&[0x08, 0x06, 0x00, 0xff, 0xff, 0x03, 0x28], 23),
            concat(&[&[0x09, 0x15, 0x06, 0x00, 0x12, 0x07, 0x00], &STATE_LE])
        );
        assert_eq!(
            discover(&[0x08, 0x06, 0x00, 0xff, 0xff, 0x03, 0x28], 64),
            concat(&[
                &[0x09, 0x15, 0x06, 0x00, 0x12, 0x07, 0x00],
                &STATE_LE,
                &[0x09, 0x00, 0x12, 0x0a, 0x00],
                &characteristic_uuid(0x02),
            ])
        );
        assert_eq!(
            discover(&[0x08, 0x06, 0x00, 0xff, 0xff, 0x03, 0x28], 512),
            concat(&[
                &[0x09, 0x15, 0x06, 0x00, 0x12, 0x07, 0x00],
                &characteristic_uuid(0x01),
                &[0x09, 0x00, 0x12, 0x0a, 0x00],
                &characteristic_uuid(0x02),
                &[0x0c, 0x00, 0x08, 0x0d, 0x00],
                &characteristic_uuid(0x03),
                &[0x0e, 0x00, 0x12, 0x0f, 0x00],
                &characteristic_uuid(0x04),
                &[0x11, 0x00, 0x02, 0x12, 0x00],
                &characteristic_uuid(0x05),
            ])
        );
    }

    #[test]
    fn read_by_type_reads_device_name() {
        assert_eq!(
            discover(&[0x08, 0x01, 0x00, 0xff, 0xff, 0x00, 0x2a], 23),
            [
                0x09, 0x09, 0x03, 0x00, b'O', b'p', b'e', b'n', b'D', b'o', b't'
            ]
        );
    }

    #[test]
    fn read_by_type_rejects_bad_requests() {
        assert_eq!(
            discover(&[0x08, 0x07, 0x00, 0x08, 0x00, 0x03, 0x28], 23),
            [0x01, 0x08, 0x07, 0x00, 0x0a]
        );
        assert_eq!(
            discover(&[0x08, 0x01, 0x00, 0xff, 0xff, 0x03, 0x28, 0x00], 23),
            [0x01, 0x08, 0x00, 0x00, 0x04]
        );
        assert_eq!(
            discover(&[0x08, 0x00, 0x00, 0xff, 0xff, 0x03, 0x28], 23),
            [0x01, 0x08, 0x00, 0x00, 0x01]
        );
        assert_eq!(
            discover(&concat(&[&[0x08, 0x01, 0x00, 0xff, 0xff], &STATE_LE]), 23),
            [0x01, 0x08, 0x07, 0x00, 0x02]
        );
    }

    #[test]
    fn find_by_type_value_finds_services() {
        assert_eq!(
            discover(
                &concat(&[&[0x06, 0x01, 0x00, 0xff, 0xff, 0x00, 0x28], &SERVICE_LE]),
                23
            ),
            [0x07, 0x05, 0x00, 0x12, 0x00]
        );
        assert_eq!(
            discover(&[0x06, 0x01, 0x00, 0xff, 0xff, 0x00, 0x28, 0x00, 0x18], 23),
            [0x07, 0x01, 0x00, 0x03, 0x00]
        );
    }

    #[test]
    fn find_by_type_value_rejects_bad_requests() {
        assert_eq!(
            discover(&[0x06, 0x01, 0x00, 0xff, 0xff, 0x00, 0x28, 0x0a, 0x18], 23),
            [0x01, 0x06, 0x01, 0x00, 0x0a]
        );
        assert_eq!(
            discover(&[0x06, 0x02, 0x00, 0x01, 0x00, 0x00, 0x28, 0x00, 0x18], 23),
            [0x01, 0x06, 0x02, 0x00, 0x01]
        );
        assert_eq!(
            discover(&[0x06, 0x01, 0x00, 0xff, 0xff, 0x00], 23),
            [0x01, 0x06, 0x00, 0x00, 0x04]
        );
    }

    #[test]
    fn unknown_and_empty_requests_are_rejected() {
        assert_eq!(
            discover(&[0x0a, 0x07, 0x00], 23),
            [0x01, 0x0a, 0x00, 0x00, 0x06]
        );
        assert_eq!(discover(&[], 23), [0x01, 0x00, 0x00, 0x00, 0x04]);
    }

    #[test]
    fn fixed_reads_static_attributes() {
        assert_eq!(fixed(1).unwrap(), [0x00, 0x18]);
        assert_eq!(fixed(2).unwrap(), [0x02, 0x03, 0x00, 0x00, 0x2a]);
        assert_eq!(fixed(3).unwrap(), b"OpenDot");
        assert_eq!(fixed(4).unwrap(), [0x01, 0x18]);
        assert_eq!(fixed(5).unwrap(), SERVICE_LE);
        assert_eq!(fixed(6).unwrap(), concat(&[&[0x12, 0x07, 0x00], &STATE_LE]));
        assert_eq!(
            fixed(12).unwrap(),
            concat(&[&[0x08, 0x0d, 0x00], &characteristic_uuid(0x03)])
        );
        assert_eq!(
            fixed(17).unwrap(),
            concat(&[&[0x02, 0x12, 0x00], &characteristic_uuid(0x05)])
        );
        for handle in [0, 7, 8, 10, 11, 13, 15, 16, 18, 19] {
            assert_eq!(fixed(handle), None);
        }
    }
}

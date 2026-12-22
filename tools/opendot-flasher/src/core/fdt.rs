use crate::api::Outcome;
use crate::core::bytes::be32;
use crate::core::stop::plain;

pub struct FdtProperty<'a> {
    pub path: String,
    pub name: String,
    pub value: &'a [u8],
}

pub fn is_fit(data: &[u8]) -> bool {
    data.len() >= 40 && data[0..4] == [0xd0, 0x0d, 0xfe, 0xed]
}

pub fn fdt_size(data: &[u8]) -> Outcome<usize> {
    if !is_fit(data) {
        return Err(plain("not a FIT"));
    }
    let size = be32(data, 4) as usize;
    if size < 40 {
        return Err(plain("bad FIT size"));
    }
    Ok(size)
}

pub fn properties(data: &[u8]) -> Outcome<Vec<FdtProperty<'_>>> {
    let size = fdt_size(data)?;
    if size > data.len() {
        return Err(plain("the FIT is cut off"));
    }
    let strings = be32(data, 12) as usize;
    let end = size;
    let mut offset = be32(data, 8) as usize;
    let word = |offset: &mut usize| -> Outcome<u32> {
        if *offset + 4 > end {
            return Err(plain("the FIT structure is cut off"));
        }
        let value = be32(data, *offset);
        *offset += 4;
        Ok(value)
    };
    let string = |start: usize| -> Outcome<(String, usize)> {
        let length = data
            .get(start..end)
            .and_then(|rest| rest.iter().take(256).position(|byte| *byte == 0))
            .ok_or_else(|| plain("bad string in the FIT"))?;
        let name = data[start..start + length].iter().map(|byte| *byte as char);
        Ok((name.collect(), length))
    };
    let mut path: Vec<String> = Vec::new();
    let mut out = Vec::new();
    loop {
        match word(&mut offset)? {
            1 => {
                let (name, length) = string(offset)?;
                offset += (length + 4) & !3;
                path.push(name);
                if path.len() > 32 {
                    return Err(plain("the FIT is too deep"));
                }
            }
            2 => {
                if path.pop().is_none() {
                    return Err(plain("bad FIT structure"));
                }
            }
            3 => {
                let length = word(&mut offset)? as usize;
                let name_at = strings + word(&mut offset)? as usize;
                let (name, _) = string(name_at)?;
                if offset + length > end {
                    return Err(plain("a FIT property is cut off"));
                }
                out.push(FdtProperty {
                    path: if path.is_empty() {
                        "/".to_owned()
                    } else {
                        path.join("/")
                    },
                    name,
                    value: &data[offset..offset + length],
                });
                offset += (length + 3) & !3;
            }
            9 => {
                if !path.is_empty() {
                    return Err(plain("bad FIT structure"));
                }
                return Ok(out);
            }
            4 => {}
            _ => return Err(plain("unknown token in the FIT")),
        }
    }
}

pub fn anti_rollback(data: &[u8]) -> Outcome<Vec<u32>> {
    properties(data)?
        .into_iter()
        .filter(|property| property.name == "anti-rollback-version")
        .map(|property| {
            if property.value.len() != 4 {
                return Err(plain("bad anti-rollback-version"));
            }
            Ok(be32(property.value, 0))
        })
        .collect()
}

pub fn build_fit(version: Option<u32>) -> Vec<u8> {
    build_fit_with(&version.into_iter().collect::<Vec<_>>())
}

pub fn build_fit_with(versions: &[u32]) -> Vec<u8> {
    let mut structure = Vec::new();
    let mut strings = Vec::new();
    let put = |out: &mut Vec<u8>, value: u32| out.extend_from_slice(&value.to_be_bytes());
    put(&mut structure, 1);
    structure.extend_from_slice(&[0, 0, 0, 0]);
    put(&mut structure, 1);
    structure.extend_from_slice(b"images\0\0");
    let name = b"anti-rollback-version\0";
    if !versions.is_empty() {
        strings.extend_from_slice(name);
    }
    for value in versions {
        put(&mut structure, 3);
        put(&mut structure, 4);
        put(&mut structure, 0);
        structure.extend_from_slice(&value.to_be_bytes());
    }
    put(&mut structure, 2);
    put(&mut structure, 2);
    put(&mut structure, 9);
    let off_struct = 40usize;
    let off_strings = off_struct + structure.len();
    let total = off_strings + strings.len();
    let mut out = Vec::new();
    for value in [
        0xd00d_feed,
        total as u32,
        off_struct as u32,
        off_strings as u32,
        0,
        17,
        16,
        0,
        strings.len() as u32,
        structure.len() as u32,
    ] {
        put(&mut out, value);
    }
    out.extend_from_slice(&structure);
    out.extend_from_slice(&strings);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_version() {
        assert_eq!(anti_rollback(&build_fit(Some(2))).unwrap(), vec![2]);
        assert!(anti_rollback(&build_fit(None)).unwrap().is_empty());
    }

    #[test]
    fn a_node_name_of_unusual_bytes_hides_nothing() {
        let put = |out: &mut Vec<u8>, value: u32| out.extend_from_slice(&value.to_be_bytes());
        let mut structure = Vec::new();
        put(&mut structure, 1);
        structure.extend_from_slice(&[0x80; 20]);
        structure.extend_from_slice(&[0; 4]);
        for value in [3, 4, 0, 3, 4, 2, 9] {
            put(&mut structure, value);
        }
        let mut fit = Vec::new();
        let strings = 40 + structure.len();
        for value in [
            0xd00d_feed,
            strings as u32 + 22,
            40,
            strings as u32,
            0,
            17,
            16,
            0,
            22,
            structure.len() as u32,
        ] {
            put(&mut fit, value);
        }
        fit.extend_from_slice(&structure);
        fit.extend_from_slice(b"anti-rollback-version\0");
        assert_eq!(anti_rollback(&fit).unwrap(), vec![3]);
    }

    #[test]
    fn refuses_cut_and_broken_images() {
        let fit = build_fit(Some(2));
        assert!(properties(&fit[..fit.len() - 4]).is_err());
        assert!(properties(&[0u8; 64]).is_err());
        let mut bad = fit.clone();
        let structure = u32::from_be_bytes(fit[8..12].try_into().unwrap()) as usize;
        bad[structure + 8..structure + 12].copy_from_slice(&0x77u32.to_be_bytes());
        assert!(properties(&bad).is_err());
        assert!(properties(&fit[..10]).is_err());
    }
}

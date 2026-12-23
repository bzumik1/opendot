use crate::api::Outcome;
use crate::core::bytes::be32;
use crate::core::stop::plain;
use std::collections::BTreeMap;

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

pub struct FdtHeader {
    pub total: usize,
    pub start: usize,
    pub end: usize,
    pub names: usize,
    pub names_end: usize,
}

pub fn fdt_header(data: &[u8]) -> Outcome<FdtHeader> {
    let total = fdt_size(data)?;
    let at = |offset: usize| be32(data, offset) as usize;
    let start = at(8);
    let names = at(12);
    let end = start + at(36);
    let names_end = names + at(32);
    if at(20) != 17 {
        return Err(plain("the FIT has another version"));
    }
    if total > data.len() {
        return Err(plain("the FIT is cut off"));
    }
    if start < 40 || !start.is_multiple_of(4) || end > total || names < 40 || names_end > total {
        return Err(plain("bad FIT header"));
    }
    Ok(FdtHeader {
        total,
        start,
        end,
        names,
        names_end,
    })
}

#[derive(Clone, Copy, Debug)]
pub struct FdtField<'a> {
    pub at: usize,
    pub value: &'a [u8],
}

pub struct Tree<'a> {
    pub nodes: Vec<(String, BTreeMap<String, FdtField<'a>>)>,
}

impl<'a> Tree<'a> {
    pub fn field(&self, path: &str, name: &str) -> Option<FdtField<'a>> {
        let (_, fields) = self.nodes.iter().find(|(own, _)| own == path)?;
        fields.get(name).copied()
    }
}

pub fn strict_tree(data: &[u8]) -> Outcome<Tree<'_>> {
    let header = fdt_header(data)?;
    if data[header.total..].iter().any(|byte| *byte != 0) {
        return Err(plain("data behind the FIT"));
    }
    let word = |offset: usize| -> Outcome<usize> {
        if offset + 4 > header.end {
            return Err(plain("the FIT structure is cut off"));
        }
        Ok(be32(data, offset) as usize)
    };
    let string = |from: usize, limit: usize| -> Outcome<(String, usize)> {
        let length = data
            .get(from..limit)
            .and_then(|rest| rest.iter().take(256).position(|byte| *byte == 0))
            .ok_or_else(|| plain("bad string in the FIT"))?;
        let name = data[from..from + length].iter().map(|byte| *byte as char);
        Ok((name.collect(), length))
    };
    let mut nodes: Vec<(String, BTreeMap<String, FdtField>)> = Vec::new();
    let mut path: Vec<(String, usize)> = Vec::new();
    let mut offset = header.start;
    let mut closed = false;
    for _ in 0..500 {
        match word(offset)? {
            1 => {
                let (name, length) = string(offset + 4, header.end)?;
                if length > 63 || name.contains('/') {
                    return Err(plain("bad node name in the FIT"));
                }
                let own = match path.last() {
                    None => "/".to_owned(),
                    Some((parent, _)) if parent == "/" => format!("/{name}"),
                    Some((parent, _)) => format!("{parent}/{name}"),
                };
                if nodes.iter().any(|(other, _)| *other == own) {
                    return Err(plain("a part of it is there twice"));
                }
                path.push((own.clone(), nodes.len()));
                nodes.push((own, BTreeMap::new()));
                offset += 4 + ((length + 4) & !3);
                closed = false;
            }
            2 => {
                path.pop();
                offset += 4;
                closed = true;
                if path.is_empty() {
                    if word(offset)? != 9 || offset + 4 != header.end {
                        return Err(plain("bad FIT structure"));
                    }
                    return Ok(Tree { nodes });
                }
            }
            3 => {
                let length = word(offset + 4)?;
                let name = header.names + word(offset + 8)?;
                let at = offset + 12;
                let Some((_, node)) = path
                    .last()
                    .filter(|_| !closed && at + length <= header.end && name < header.names_end)
                else {
                    return Err(plain("bad FIT property"));
                };
                let (key, _) = string(name, header.names_end)?;
                let value = &data[at..at + length];
                if nodes[*node].1.insert(key, FdtField { at, value }).is_some() {
                    return Err(plain("a property of it is there twice"));
                }
                offset = at + ((length + 3) & !3);
            }
            4 => offset += 4,
            _ => return Err(plain("unknown token in the FIT")),
        }
    }
    Err(plain("the FIT has too many parts"))
}

pub fn every_configuration_declares(data: &[u8]) -> Outcome<bool> {
    let tree = strict_tree(data)?;
    let mut found = false;
    for (path, fields) in &tree.nodes {
        let Some(name) = path.strip_prefix("/configurations/") else {
            continue;
        };
        if name.contains('/') {
            continue;
        }
        if !fields.contains_key("anti-rollback-version") {
            return Ok(false);
        }
        found |= name == "conf-1";
    }
    Ok(found)
}

#[cfg(test)]
pub enum Part<'a> {
    Open(&'a str),
    Value(&'a str, &'a [u8]),
    Close,
}

#[cfg(test)]
pub fn build_tree(parts: &[Part]) -> Vec<u8> {
    let mut structure = Vec::new();
    let mut strings = Vec::new();
    let put = |out: &mut Vec<u8>, value: usize| {
        out.extend_from_slice(&(value as u32).to_be_bytes());
    };
    let pad = |out: &mut Vec<u8>| out.resize(out.len().next_multiple_of(4), 0);
    for part in parts {
        match part {
            Part::Open(name) => {
                put(&mut structure, 1);
                structure.extend_from_slice(name.as_bytes());
                structure.push(0);
                pad(&mut structure);
            }
            Part::Value(name, value) => {
                put(&mut structure, 3);
                put(&mut structure, value.len());
                put(&mut structure, strings.len());
                structure.extend_from_slice(value);
                pad(&mut structure);
                strings.extend_from_slice(name.as_bytes());
                strings.push(0);
            }
            Part::Close => put(&mut structure, 2),
        }
    }
    put(&mut structure, 9);
    let off_strings = 40 + structure.len();
    let mut out = Vec::new();
    for value in [
        0xd00d_feed,
        off_strings + strings.len(),
        40,
        off_strings,
        0,
        17,
        16,
        0,
        strings.len(),
        structure.len(),
    ] {
        put(&mut out, value);
    }
    out.extend_from_slice(&structure);
    out.extend_from_slice(&strings);
    out
}

#[cfg(test)]
pub fn build_uboot(versions: &[Option<&[u8]>]) -> Vec<u8> {
    let names: Vec<String> = (1..=versions.len()).map(|i| format!("conf-{i}")).collect();
    let mut parts = vec![
        Part::Open(""),
        Part::Value("description", b"u-boot\0"),
        Part::Open("images"),
        Part::Open("uboot"),
        Part::Value("data", &[1, 2, 3]),
        Part::Close,
        Part::Close,
        Part::Open("configurations"),
        Part::Value("default", b"conf-1\0"),
    ];
    for (name, version) in names.iter().zip(versions) {
        parts.push(Part::Open(name));
        parts.push(Part::Value("description", b"one\0"));
        if let Some(value) = version {
            parts.push(Part::Value("anti-rollback-version", value));
        }
        parts.push(Part::Open("signature"));
        parts.push(Part::Value("algo", b"sha256,rsa2048\0"));
        parts.push(Part::Close);
        parts.push(Part::Close);
    }
    parts.push(Part::Close);
    parts.push(Part::Close);
    build_tree(&parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO: Option<&[u8]> = Some(&[0, 0, 0, 2]);

    #[test]
    fn reads_the_version() {
        assert_eq!(anti_rollback(&build_uboot(&[TWO])).unwrap(), vec![2]);
        assert!(anti_rollback(&build_uboot(&[None])).unwrap().is_empty());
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
        let fit = build_uboot(&[TWO]);
        assert!(properties(&fit[..fit.len() - 4]).is_err());
        assert!(properties(&[0u8; 64]).is_err());
        let mut bad = fit.clone();
        let structure = u32::from_be_bytes(fit[8..12].try_into().unwrap()) as usize;
        bad[structure + 8..structure + 12].copy_from_slice(&0x77u32.to_be_bytes());
        assert!(properties(&bad).is_err());
        assert!(properties(&fit[..10]).is_err());
    }

    #[test]
    fn the_header_must_fit_the_file() {
        let good = build_uboot(&[TWO]);
        assert_eq!(fdt_header(&good).unwrap().total, good.len());
        let wrong = |at: usize, value: usize| {
            let mut data = good.clone();
            data[at..at + 4].copy_from_slice(&(value as u32).to_be_bytes());
            fdt_header(&data).err().unwrap().text
        };
        assert!(wrong(4, good.len() + 1).contains("cut off"));
        assert!(wrong(20, 16).contains("another version"));
        for (at, value) in [
            (8, 36),
            (8, 42),
            (12, 36),
            (32, good.len()),
            (36, good.len()),
        ] {
            assert!(wrong(at, value).contains("bad FIT header"), "{at}");
        }
    }

    #[test]
    fn every_configuration_must_declare_its_own_version() {
        for (versions, good) in [
            (&[TWO][..], true),
            (&[TWO, TWO], true),
            (&[TWO, None], false),
            (&[None, TWO], false),
            (&[], false),
        ] {
            assert_eq!(
                every_configuration_declares(&build_uboot(versions)).unwrap(),
                good
            );
        }
    }

    #[test]
    fn a_version_somewhere_else_does_not_count() {
        use Part::{Close, Open, Value};
        let version = || Value("anti-rollback-version", &[0, 0, 0, 2]);
        let trees: [&[Part]; 4] = [
            &[Open(""), version(), Close],
            &[
                Open(""),
                Open("configurations"),
                version(),
                Open("conf-1"),
                Close,
                Close,
                Close,
            ],
            &[
                Open(""),
                Open("configurations"),
                Open("conf-1"),
                Open("deep"),
                version(),
                Close,
                Close,
                Close,
                Close,
            ],
            &[
                Open(""),
                Open("configurations"),
                Open("conf-2"),
                version(),
                Close,
                Close,
                Close,
            ],
        ];
        for tree in trees {
            assert!(!every_configuration_declares(&build_tree(tree)).unwrap());
        }
    }

    #[test]
    fn the_strict_reader_refuses_damage() {
        use Part::{Close, Open, Value};
        let text = |data: &[u8]| every_configuration_declares(data).err().unwrap().text;
        let good = build_uboot(&[TWO]);
        let mut padded = good.clone();
        padded.extend_from_slice(&[0, 0, 0]);
        assert!(every_configuration_declares(&padded).unwrap());
        *padded.last_mut().unwrap() = 1;
        assert!(text(&padded).contains("data behind the FIT"));
        let long = "n".repeat(64);
        let late = [
            Open(""),
            Open("a"),
            Close,
            Value("late", &[0, 0, 0, 2]),
            Close,
        ];
        assert!(text(&build_tree(&late)).contains("bad FIT property"));
        let early = [Value("early", &[0, 0, 0, 2]), Open(""), Close];
        assert!(text(&build_tree(&early)).contains("bad FIT property"));
        for name in ["a/b", &long] {
            let tree = [Open(""), Open(name), Close, Close];
            assert!(text(&build_tree(&tree)).contains("bad node name"));
        }
        let names: Vec<String> = (0..260).map(|n| format!("n{n}")).collect();
        let mut many = vec![Open("")];
        for name in &names {
            many.push(Open(name));
            many.push(Close);
        }
        many.push(Close);
        assert!(text(&build_tree(&many)).contains("too many parts"));
        for length in 0..good.len() {
            assert!(every_configuration_declares(&good[..length]).is_err());
        }
    }
}

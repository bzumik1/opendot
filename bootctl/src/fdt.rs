use std::collections::HashSet;
use std::fmt;

pub const MAGIC: u32 = 0xd00d_feed;
const HEADER: usize = 40;
const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROP: u32 = 3;
const NOP: u32 = 4;
const END: u32 = 9;
const MAX_DEPTH: usize = 16;
const MAX_NODES: usize = 4096;
const MAX_NAME: usize = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FdtError(pub &'static str);

impl fmt::Display for FdtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for FdtError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Property<'a> {
    pub name: &'a str,
    pub value: &'a [u8],
    pub at: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node<'a> {
    pub name: &'a str,
    pub properties: Vec<Property<'a>>,
    pub children: Vec<Node<'a>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tree<'a> {
    pub total: usize,
    pub root: Node<'a>,
}

fn word(raw: &[u8], at: usize) -> Result<u32, FdtError> {
    let bytes = at
        .checked_add(4)
        .and_then(|end| raw.get(at..end))
        .ok_or(FdtError("cut"))?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn text(raw: &[u8], at: usize) -> Result<&str, FdtError> {
    let rest = raw.get(at..).ok_or(FdtError("bad name"))?;
    let end = rest
        .iter()
        .take(MAX_NAME + 1)
        .position(|&b| b == 0)
        .ok_or(FdtError("bad name"))?;
    let name = &rest[..end];
    if !name.iter().all(|b| b.is_ascii_graphic()) {
        return Err(FdtError("bad name"));
    }
    std::str::from_utf8(name).map_err(|_| FdtError("bad name"))
}

fn aligned(at: usize) -> usize {
    at.div_ceil(4) * 4
}

struct Walk<'a> {
    raw: &'a [u8],
    structure: usize,
    end: usize,
    strings: &'a [u8],
    nodes: usize,
}

impl<'a> Walk<'a> {
    fn token(&self, at: &mut usize) -> Result<u32, FdtError> {
        loop {
            let token = word(&self.raw[..self.end], *at)?;
            *at += 4;
            if token != NOP {
                return Ok(token);
            }
        }
    }

    fn node(&mut self, at: &mut usize, depth: usize) -> Result<Node<'a>, FdtError> {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            return Err(FdtError("too deep or too many nodes"));
        }
        let name = text(&self.raw[..self.end], *at)?;
        if (depth == 0) != name.is_empty() {
            return Err(FdtError("bad node name"));
        }
        *at = aligned(*at + name.len() + 1);
        let mut node = Node {
            name,
            ..Node::default()
        };
        let mut seen = HashSet::new();
        loop {
            match self.token(at)? {
                PROP => {
                    if !node.children.is_empty() {
                        return Err(FdtError("a property after a subnode"));
                    }
                    let len = word(&self.raw[..self.end], *at)? as usize;
                    let name_at = word(&self.raw[..self.end], *at + 4)? as usize;
                    let from = *at + 8;
                    let value = from
                        .checked_add(len)
                        .filter(|&to| to <= self.end)
                        .map(|to| &self.raw[from..to])
                        .ok_or(FdtError("cut property"))?;
                    let name = text(self.strings, name_at)?;
                    if name.is_empty() || !seen.insert(name) {
                        return Err(FdtError("repeated or empty property name"));
                    }
                    node.properties.push(Property {
                        name,
                        value,
                        at: from,
                    });
                    *at = aligned(from + len);
                }
                BEGIN_NODE => {
                    let child = self.node(at, depth + 1)?;
                    if node.children.iter().any(|c| c.name == child.name) {
                        return Err(FdtError("repeated node name"));
                    }
                    node.children.push(child);
                }
                END_NODE => return Ok(node),
                _ => return Err(FdtError("bad token")),
            }
        }
    }
}

impl<'a> Tree<'a> {
    pub fn parse(raw: &'a [u8]) -> Result<Tree<'a>, FdtError> {
        if word(raw, 0).map_err(|_| FdtError("not a device tree"))? != MAGIC {
            return Err(FdtError("not a device tree"));
        }
        let field = |index: usize| word(raw, index * 4).map(|v| v as usize);
        let total = field(1)?;
        if total < HEADER || total > raw.len() {
            return Err(FdtError("bad total size"));
        }
        let raw = &raw[..total];
        let (structure, strings, reserve) = (field(2)?, field(3)?, field(4)?);
        let (version, compatible) = (field(5)?, field(6)?);
        let (strings_len, structure_len) = (field(8)?, field(9)?);
        if version != 17 || compatible > 17 {
            return Err(FdtError("bad version"));
        }
        let structure_end = structure
            .checked_add(structure_len)
            .filter(|&end| end <= total);
        let strings_end = strings.checked_add(strings_len).filter(|&end| end <= total);
        let (Some(structure_end), Some(strings_end)) = (structure_end, strings_end) else {
            return Err(FdtError("bad block"));
        };
        if structure < HEADER
            || strings < HEADER
            || !structure.is_multiple_of(4)
            || !reserve.is_multiple_of(8)
            || (structure < strings_end && strings < structure_end)
        {
            return Err(FdtError("bad block"));
        }
        let mut at = reserve;
        loop {
            let entry = at
                .checked_add(16)
                .and_then(|end| raw.get(at..end))
                .ok_or(FdtError("bad reserve map"))?;
            if at < HEADER {
                return Err(FdtError("bad reserve map"));
            }
            at += 16;
            if entry.iter().all(|&b| b == 0) {
                break;
            }
        }
        if (reserve < structure_end && structure < at) || (reserve < strings_end && strings < at) {
            return Err(FdtError("bad reserve map"));
        }
        let mut walk = Walk {
            raw,
            structure,
            end: structure_end,
            strings: &raw[strings..strings_end],
            nodes: 0,
        };
        let mut at = walk.structure;
        if walk.token(&mut at)? != BEGIN_NODE {
            return Err(FdtError("no root node"));
        }
        let root = walk.node(&mut at, 0)?;
        if walk.token(&mut at)? != END {
            return Err(FdtError("more than one root node"));
        }
        Ok(Tree { total, root })
    }
}

impl<'a> Node<'a> {
    pub fn child(&self, name: &str) -> Option<&Node<'a>> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn value(&self, name: &str) -> Option<&'a [u8]> {
        self.properties
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.value)
    }

    pub fn cell(&self, name: &str) -> Option<u32> {
        let value: [u8; 4] = self.value(name)?.try_into().ok()?;
        Some(u32::from_be_bytes(value))
    }

    pub fn text(&self, name: &str) -> Option<&'a str> {
        let value = self.value(name)?.strip_suffix(&[0])?;
        std::str::from_utf8(value)
            .ok()
            .filter(|t| !t.contains('\0'))
    }

    pub fn walk(&self, visit: &mut impl FnMut(&Node<'a>)) {
        visit(self);
        for child in &self.children {
            child.walk(visit);
        }
    }
}

struct Writer {
    structure: Vec<u8>,
    strings: Vec<u8>,
}

impl Writer {
    fn cell(&mut self, value: u32) {
        self.structure.extend_from_slice(&value.to_be_bytes());
    }

    fn padded(&mut self, bytes: &[u8]) {
        self.structure.extend_from_slice(bytes);
        self.structure.resize(aligned(self.structure.len()), 0);
    }

    fn name(&mut self, name: &str) -> u32 {
        let mut wanted = name.as_bytes().to_vec();
        wanted.push(0);
        let mut at = 0;
        while at < self.strings.len() {
            if self.strings[at..].starts_with(&wanted) {
                return at as u32;
            }
            at += self.strings[at..].iter().position(|&b| b == 0).unwrap() + 1;
        }
        self.strings.extend_from_slice(&wanted);
        at as u32
    }

    fn node(&mut self, node: &Node<'_>) {
        self.cell(BEGIN_NODE);
        self.padded(&[node.name.as_bytes(), &[0]].concat());
        for property in &node.properties {
            let name = self.name(property.name);
            self.cell(PROP);
            self.cell(property.value.len() as u32);
            self.cell(name);
            self.padded(property.value);
        }
        for child in &node.children {
            self.node(child);
        }
        self.cell(END_NODE);
    }
}

pub fn write(root: &Node<'_>) -> Vec<u8> {
    let mut writer = Writer {
        structure: Vec::new(),
        strings: Vec::new(),
    };
    writer.node(root);
    writer.cell(END);
    let reserve = HEADER;
    let structure = reserve + 16;
    let strings = structure + writer.structure.len();
    let total = aligned(strings + writer.strings.len());
    let mut out = Vec::with_capacity(total);
    for value in [
        MAGIC as usize,
        total,
        structure,
        strings,
        reserve,
        17,
        16,
        0,
        writer.strings.len(),
        writer.structure.len(),
    ] {
        out.extend_from_slice(&(value as u32).to_be_bytes());
    }
    out.extend_from_slice(&[0; 16]);
    out.extend_from_slice(&writer.structure);
    out.extend_from_slice(&writer.strings);
    out.resize(total, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn property<'a>(name: &'a str, value: &'a [u8]) -> Property<'a> {
        Property { name, value, at: 0 }
    }

    fn sample() -> Node<'static> {
        Node {
            name: "",
            properties: vec![property("description", b"x\0"), property("empty", b"")],
            children: vec![
                Node {
                    name: "one",
                    properties: vec![property("cell", &[0, 0, 0, 7])],
                    children: vec![],
                },
                Node {
                    name: "two@1",
                    properties: vec![property("cell", &[1, 2, 3])],
                    children: vec![Node {
                        name: "deep",
                        ..Node::default()
                    }],
                },
            ],
        }
    }

    fn plain(node: &Node<'_>) -> String {
        let props: Vec<String> = node
            .properties
            .iter()
            .map(|p| format!("{}={:?}", p.name, p.value))
            .collect();
        let children: Vec<String> = node.children.iter().map(plain).collect();
        format!("{}({props:?}{children:?})", node.name)
    }

    #[test]
    fn a_written_tree_reads_back() {
        let raw = write(&sample());
        let tree = Tree::parse(&raw).unwrap();
        assert_eq!(tree.total, raw.len());
        assert_eq!(plain(&tree.root), plain(&sample()));
        assert_eq!(tree.root.child("one").unwrap().cell("cell"), Some(7));
        assert_eq!(tree.root.child("two@1").unwrap().cell("cell"), None);
        assert_eq!(tree.root.text("description"), Some("x"));
        let at = tree.root.child("two@1").unwrap().properties[0].at;
        assert_eq!(raw[at..at + 3], [1, 2, 3]);
        assert_eq!(write(&tree.root), raw);
    }

    #[test]
    fn every_cut_and_every_changed_byte_is_safe_to_parse() {
        let raw = write(&sample());
        for len in 0..raw.len() {
            assert!(Tree::parse(&raw[..len]).is_err());
        }
        for at in 0..raw.len() {
            for flip in [1u8, 0x80, 0xff] {
                let mut bad = raw.clone();
                bad[at] ^= flip;
                let _ = Tree::parse(&bad);
            }
        }
    }

    #[test]
    fn ambiguous_trees_are_refused() {
        let mut twice = sample();
        twice.properties.push(property("empty", b""));
        assert!(Tree::parse(&write(&twice)).is_err());
        let mut twins = sample();
        let copy = twins.children[0].clone();
        twins.children.push(copy);
        assert_eq!(
            Tree::parse(&write(&twins)),
            Err(FdtError("repeated node name"))
        );
    }

    #[test]
    fn overlapping_blocks_are_refused() {
        let raw = write(&sample());
        for field in [2usize, 3, 4] {
            for value in [0u32, 8, 40, 48, 56, 64, raw.len() as u32 - 8] {
                let mut bad = raw.clone();
                bad[field * 4..field * 4 + 4].copy_from_slice(&value.to_be_bytes());
                if bad != raw {
                    assert!(Tree::parse(&bad).is_err(), "field {field} value {value}");
                }
            }
        }
    }

    fn wide(count: u32, last: u32) -> Vec<u8> {
        let mut structure = vec![0, 0, 0, 1, 0, 0, 0, 0];
        let mut strings = Vec::new();
        for index in 0..count {
            let name = if index + 1 == count { last } else { index };
            structure.extend_from_slice(&[0, 0, 0, 3, 0, 0, 0, 0]);
            structure.extend_from_slice(&(name * 8).to_be_bytes());
            strings.extend_from_slice(format!("p{index:06}\0").as_bytes());
        }
        structure.extend_from_slice(&[0, 0, 0, 2, 0, 0, 0, 9]);
        let at = HEADER + 16;
        let total = at + structure.len() + strings.len();
        let header = [
            MAGIC as usize,
            total,
            at,
            at + structure.len(),
            HEADER,
            17,
            16,
            0,
            strings.len(),
            structure.len(),
        ];
        let mut raw = Vec::with_capacity(total);
        for value in header {
            raw.extend_from_slice(&(value as u32).to_be_bytes());
        }
        raw.extend_from_slice(&[0; 16]);
        raw.extend_from_slice(&structure);
        raw.extend_from_slice(&strings);
        raw
    }

    #[test]
    fn a_name_is_at_most_255_bytes() {
        let longest = "n".repeat(MAX_NAME);
        let longer = "n".repeat(MAX_NAME + 1);
        for (name, read) in [(&longest[..], true), (&longer[..], false)] {
            let mut held = sample();
            held.properties.push(property(name, b""));
            assert_eq!(Tree::parse(&write(&held)).is_ok(), read);
            let mut parent = sample();
            parent.children.push(Node {
                name,
                ..Node::default()
            });
            assert_eq!(Tree::parse(&write(&parent)).is_ok(), read);
        }
    }

    #[test]
    fn a_node_of_many_properties_is_read_and_its_repeat_is_found() {
        let count = 60_000;
        let tree = wide(count, count - 1);
        assert_eq!(
            Tree::parse(&tree).unwrap().root.properties.len(),
            count as usize
        );
        assert_eq!(
            Tree::parse(&wide(count, 0)),
            Err(FdtError("repeated or empty property name"))
        );
    }
}

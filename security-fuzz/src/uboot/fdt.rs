use crate::source::Source;
use bootctl::fdt::{self, Node, Property, Tree};
use std::collections::HashMap;

pub const MAGIC: u32 = 0xd00d_feed;
const DEEPEST: usize = 16;
const MOST_NODES: usize = 4096;
const LONGEST_NAME: usize = 255;

#[derive(Debug, PartialEq, Eq)]
pub enum Event<'a> {
    Begin(&'a str),
    Property(&'a str, usize, usize),
    End,
}

pub struct Flat<'a> {
    pub total: usize,
    pub events: Vec<Event<'a>>,
}

fn cell(raw: &[u8], at: usize) -> Option<usize> {
    let bytes: [u8; 4] = raw.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes) as usize)
}

fn name(block: &[u8], at: usize) -> Option<&str> {
    let rest = block.get(at..)?;
    let length = rest.iter().position(|byte| *byte == 0)?;
    if length > LONGEST_NAME {
        return None;
    }
    let name = &rest[..length];
    if name.iter().any(|byte| !(0x21..=0x7e).contains(byte)) {
        return None;
    }
    std::str::from_utf8(name).ok()
}

fn round(at: usize) -> usize {
    (at + 3) & !3
}

fn meet(first: (usize, usize), second: (usize, usize)) -> bool {
    first.0 < second.1 && second.0 < first.1
}

struct Open<'a> {
    name: &'a str,
    properties: Vec<&'a str>,
    children: Vec<&'a str>,
}

pub fn read(raw: &[u8]) -> Option<Flat<'_>> {
    if cell(raw, 0)? != MAGIC as usize {
        return None;
    }
    let total = cell(raw, 4)?;
    if total < 40 || total > raw.len() {
        return None;
    }
    let raw = &raw[..total];
    let field = |index: usize| cell(raw, index * 4);
    let (structure, strings, reserve) = (field(2)?, field(3)?, field(4)?);
    if field(5)? != 17 || field(6)? > 17 {
        return None;
    }
    let strings_end = strings + field(8)?;
    let structure_end = structure + field(9)?;
    if structure_end > total || strings_end > total || structure < 40 || strings < 40 {
        return None;
    }
    if structure % 4 != 0 || reserve % 8 != 0 {
        return None;
    }
    if meet((structure, structure_end), (strings, strings_end)) {
        return None;
    }
    let mut map_end = reserve;
    loop {
        let entry = raw.get(map_end..map_end.checked_add(16)?)?;
        if map_end < 40 {
            return None;
        }
        map_end += 16;
        if entry == [0; 16] {
            break;
        }
    }
    if meet((reserve, map_end), (structure, structure_end))
        || meet((reserve, map_end), (strings, strings_end))
    {
        return None;
    }
    let block = &raw[..structure_end];
    let names = &raw[strings..strings_end];
    let mut at = structure;
    let token = |at: &mut usize| loop {
        let token = cell(block, *at)?;
        *at += 4;
        if token != 4 {
            return Some(token);
        }
    };
    let mut events = Vec::new();
    let mut open: Vec<Open<'_>> = Vec::new();
    let mut nodes = 0;
    if token(&mut at)? != 1 {
        return None;
    }
    loop {
        nodes += 1;
        if open.len() > DEEPEST || nodes > MOST_NODES {
            return None;
        }
        let node = name(block, at)?;
        if open.is_empty() != node.is_empty() {
            return None;
        }
        at = round(at + node.len() + 1);
        events.push(Event::Begin(node));
        open.push(Open {
            name: node,
            properties: Vec::new(),
            children: Vec::new(),
        });
        loop {
            match token(&mut at)? {
                3 => {
                    let here = open.last_mut()?;
                    if !here.children.is_empty() {
                        return None;
                    }
                    let length = cell(block, at)?;
                    let name_at = cell(block, at + 4)?;
                    let from = at + 8;
                    if from + length > structure_end {
                        return None;
                    }
                    let property = name(names, name_at)?;
                    if property.is_empty() || here.properties.contains(&property) {
                        return None;
                    }
                    here.properties.push(property);
                    events.push(Event::Property(property, from, length));
                    at = round(from + length);
                }
                1 => break,
                2 => {
                    let closed = open.pop()?.name;
                    events.push(Event::End);
                    let Some(parent) = open.last_mut() else {
                        return (token(&mut at)? == 9).then_some(Flat { total, events });
                    };
                    if parent.children.contains(&closed) {
                        return None;
                    }
                    parent.children.push(closed);
                }
                _ => return None,
            }
        }
    }
}

pub fn flatten<'a>(raw: &[u8], node: &Node<'a>, depth: usize, events: &mut Vec<Event<'a>>) {
    assert!(depth <= DEEPEST, "a node deeper than the limit");
    events.push(Event::Begin(node.name));
    for property in &node.properties {
        let held = &raw[property.at..property.at + property.value.len()];
        assert!(
            std::ptr::eq(held, property.value),
            "a value is not where the property says"
        );
        events.push(Event::Property(
            property.name,
            property.at,
            property.value.len(),
        ));
    }
    for child in &node.children {
        flatten(raw, child, depth + 1, events);
    }
    events.push(Event::End);
}

pub fn same(first: &Node<'_>, second: &Node<'_>) -> bool {
    first.name == second.name
        && first.properties.len() == second.properties.len()
        && first.children.len() == second.children.len()
        && first
            .properties
            .iter()
            .zip(&second.properties)
            .all(|(first, second)| first.name == second.name && first.value == second.value)
        && first
            .children
            .iter()
            .zip(&second.children)
            .all(|(first, second)| same(first, second))
}

pub fn agree(raw: &[u8]) -> bool {
    let parsed = Tree::parse(raw);
    let Some(flat) = read(raw) else {
        assert!(parsed.is_err(), "only the parser takes this tree");
        return false;
    };
    let tree = parsed.expect("only the second reader takes this tree");
    assert_eq!(tree.total, flat.total);
    let mut events = Vec::new();
    flatten(raw, &tree.root, 0, &mut events);
    assert!(events == flat.events, "the readers see other trees");
    assert!(events.len() <= 2 * MOST_NODES + raw.len() / 12);
    let written = fdt::write(&tree.root);
    let again = Tree::parse(&written).expect("a written tree is read again");
    assert_eq!(again.total, written.len());
    assert!(same(&tree.root, &again.root), "writing changes the tree");
    assert_eq!(fdt::write(&again.root), written);
    let cut = Tree::parse(&raw[..tree.total]).expect("the tree alone is read");
    assert!(cut == tree, "the bytes after the tree change it");
    assert!(Tree::parse(&raw[..tree.total - 1]).is_err());
    true
}

pub fn raw(data: &[u8]) {
    agree(data);
}

#[derive(Clone, Debug, Default)]
pub struct Own {
    pub name: String,
    pub properties: Vec<(String, Vec<u8>)>,
    pub children: Vec<Own>,
}

impl Own {
    pub fn named(name: &str) -> Own {
        Own {
            name: name.to_owned(),
            ..Own::default()
        }
    }

    pub fn with(mut self, name: &str, value: &[u8]) -> Own {
        self.properties.push((name.to_owned(), value.to_vec()));
        self
    }

    pub fn text(self, name: &str, value: &str) -> Own {
        self.with(name, &[value.as_bytes(), &[0]].concat())
    }

    pub fn child(mut self, child: Own) -> Own {
        self.children.push(child);
        self
    }

    pub fn set(&mut self, name: &str, value: &[u8]) {
        match self.properties.iter_mut().find(|(found, _)| found == name) {
            Some((_, held)) => *held = value.to_vec(),
            None => self.properties.push((name.to_owned(), value.to_vec())),
        }
    }

    pub fn drop(&mut self, name: &str) {
        self.properties.retain(|(found, _)| found != name);
    }

    pub fn node(&self) -> Node<'_> {
        Node {
            name: &self.name,
            properties: self
                .properties
                .iter()
                .map(|(name, value)| Property { name, value, at: 0 })
                .collect(),
            children: self.children.iter().map(Own::node).collect(),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Shape {
    pub nops: u8,
    pub strings_first: bool,
    pub reserved: u8,
    pub compatible: u8,
    pub gap: u8,
    pub repeat_names: bool,
    pub after_end: u8,
}

impl Shape {
    pub fn from(source: &mut Source<'_>) -> Shape {
        let bits = source.byte();
        Shape {
            nops: if bits & 1 == 0 { 0 } else { source.byte() % 5 },
            strings_first: bits & 2 != 0,
            reserved: if bits & 4 == 0 { 0 } else { source.byte() % 4 },
            compatible: if bits & 8 == 0 {
                16
            } else {
                source.byte() % 18
            },
            gap: if bits & 16 == 0 { 0 } else { source.byte() % 9 },
            repeat_names: bits & 32 != 0,
            after_end: if bits & 64 == 0 { 0 } else { source.byte() % 4 },
        }
    }
}

struct Pen<'a> {
    shape: &'a Shape,
    structure: Vec<u8>,
    strings: Vec<u8>,
    known: HashMap<&'a str, u32>,
    tokens: usize,
}

impl<'a> Pen<'a> {
    fn token(&mut self, token: u32) {
        self.tokens += 1;
        if self.shape.nops != 0 && self.tokens.is_multiple_of(usize::from(self.shape.nops)) {
            self.structure.extend_from_slice(&4u32.to_be_bytes());
        }
        self.structure.extend_from_slice(&token.to_be_bytes());
    }

    fn padded(&mut self, bytes: &[u8]) {
        self.structure.extend_from_slice(bytes);
        self.structure.resize(round(self.structure.len()), 0);
    }

    fn string(&mut self, name: &'a str) -> u32 {
        match self.known.get(name) {
            Some(at) if !self.shape.repeat_names => *at,
            _ => {
                let at = self.strings.len() as u32;
                self.strings.extend_from_slice(name.as_bytes());
                self.strings.push(0);
                self.known.insert(name, at);
                at
            }
        }
    }

    fn node(&mut self, node: &'a Own) {
        self.token(1);
        self.padded(&[node.name.as_bytes(), &[0]].concat());
        for (name, value) in &node.properties {
            let name = self.string(name);
            self.token(3);
            self.structure
                .extend_from_slice(&(value.len() as u32).to_be_bytes());
            self.structure.extend_from_slice(&name.to_be_bytes());
            self.padded(value);
        }
        for child in &node.children {
            self.node(child);
        }
        self.token(2);
    }
}

pub fn pack(root: &Own, shape: &Shape) -> Vec<u8> {
    let mut pen = Pen {
        shape,
        structure: Vec::new(),
        strings: Vec::new(),
        known: HashMap::new(),
        tokens: 0,
    };
    pen.node(root);
    pen.token(9);
    for _ in 0..shape.after_end {
        pen.structure.extend_from_slice(&[0xee; 4]);
    }
    let gap = usize::from(shape.gap) * 8;
    let reserve = 40 + gap;
    let map = 16 * (usize::from(shape.reserved) + 1);
    let blocks = reserve + map + gap;
    let (structure, strings) = if shape.strings_first {
        (round(blocks + pen.strings.len()), blocks)
    } else {
        (blocks, blocks + pen.structure.len() + gap)
    };
    let end = (structure + pen.structure.len()).max(strings + pen.strings.len());
    let total = round(end) + gap / 16;
    let mut out = Vec::with_capacity(total);
    for value in [
        MAGIC as usize,
        total,
        structure,
        strings,
        reserve,
        17,
        usize::from(shape.compatible),
        usize::from(shape.nops),
        pen.strings.len(),
        pen.structure.len(),
    ] {
        out.extend_from_slice(&(value as u32).to_be_bytes());
    }
    out.resize(total, 0);
    for entry in 0..usize::from(shape.reserved) {
        out[reserve + 16 * entry + 7] = 1;
        out[reserve + 16 * entry + 15] = 0x10;
    }
    out[structure..structure + pen.structure.len()].copy_from_slice(&pen.structure);
    out[strings..strings + pen.strings.len()].copy_from_slice(&pen.strings);
    out
}

fn plain(name: &str) -> bool {
    name.len() <= LONGEST_NAME && name.bytes().all(|byte| byte.is_ascii_graphic())
}

fn sound(node: &Own, depth: usize, nodes: &mut usize) -> bool {
    *nodes += 1;
    let distinct = |names: Vec<&str>| {
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        sorted.len() == names.len()
    };
    depth <= DEEPEST
        && plain(&node.name)
        && (depth == 0) == node.name.is_empty()
        && node
            .properties
            .iter()
            .all(|(name, _)| !name.is_empty() && plain(name))
        && distinct(node.properties.iter().map(|(name, _)| &name[..]).collect())
        && distinct(node.children.iter().map(|child| &child.name[..]).collect())
        && node
            .children
            .iter()
            .all(|child| sound(child, depth + 1, nodes))
}

const NAMES: [&str; 12] = [
    "images",
    "configurations",
    "kernel-1",
    "hash-1",
    "data",
    "value",
    "algo",
    "signature",
    "#address-cells",
    "key-sample",
    "a",
    "reg@0",
];

fn word(source: &mut Source<'_>) -> String {
    match source.byte() {
        index @ 0..=199 => NAMES[usize::from(index) % NAMES.len()].to_owned(),
        200..=235 => format!("n{}", source.byte()),
        236..=239 => "w".repeat(usize::from(source.u16()) % 300),
        _ => String::from_utf8_lossy(source.block()).into_owned(),
    }
}

fn place<'a>(root: &'a mut Own, path: &[usize]) -> &'a mut Own {
    path.iter()
        .fold(root, |node, index| &mut node.children[*index])
}

fn grown(source: &mut Source<'_>) -> Own {
    let mut root = Own::default();
    let mut path: Vec<usize> = Vec::new();
    let mut nodes = 4200usize;
    let mut wide = 1500usize;
    for _ in 0..64 {
        if source.is_empty() {
            break;
        }
        let here = place(&mut root, &path);
        match source.byte() % 8 {
            0 | 1 => {
                let name = word(source);
                here.properties.push((name, source.block().to_vec()));
            }
            2 => {
                here.children.push(Own::named(&word(source)));
                path.push(here.children.len() - 1);
            }
            3 => {
                path.pop();
            }
            4 => {
                let count = usize::from(source.u16()).min(nodes);
                nodes -= count;
                let from = here.children.len();
                here.children
                    .extend((from..from + count).map(|index| Own::named(&format!("f{index}"))));
            }
            5 => {
                let count = usize::from(source.u16()).min(wide);
                wide -= count;
                let from = here.properties.len();
                here.properties
                    .extend((from..from + count).map(|index| (format!("p{index}"), Vec::new())));
            }
            6 => {
                for _ in 0..source.byte() % 20 {
                    let here = place(&mut root, &path);
                    here.children.push(Own::named("d"));
                    path.push(here.children.len() - 1);
                }
            }
            _ => {
                let length = usize::from(source.u16()) % 4096;
                let fill = source.byte();
                here.properties.push((word(source), vec![fill; length]));
            }
        }
    }
    root
}

pub fn tree(data: &[u8]) {
    let mut source = Source::new(data);
    let shape = Shape::from(&mut source);
    let patch = source.byte();
    let value = source.number() as u32;
    let own = grown(&mut source);
    let mut nodes = 0;
    let sound = sound(&own, 0, &mut nodes) && nodes <= MOST_NODES;
    let mut packed = pack(&own, &shape);
    let read = Tree::parse(&packed);
    let kept = read
        .as_ref()
        .is_ok_and(|tree| same(&tree.root, &own.node()));
    assert_eq!(kept, sound, "{:?}", read.err());
    assert_eq!(agree(&packed), read.is_ok());
    let written = fdt::write(&own.node());
    let again = Tree::parse(&written);
    assert_eq!(again.is_ok_and(|tree| same(&tree.root, &own.node())), sound);
    if patch < 10 {
        let at = usize::from(patch) * 4;
        packed[at..at + 4].copy_from_slice(&value.to_be_bytes());
    } else if !packed.is_empty() {
        let at = (value as usize) % packed.len();
        packed[at] ^= patch;
    }
    agree(&packed);
}

use std::io::{self, BufRead, Read};

const MAX_LINE: u64 = 64;

pub struct Split<'a, H> {
    input: &'a mut dyn BufRead,
    prefix: &'static str,
    handle: H,
    line_start: bool,
}

impl<'a, H: FnMut(&[&str]) -> bool> Split<'a, H> {
    pub fn new(input: &'a mut dyn BufRead, prefix: &'static str, handle: H) -> Self {
        Split {
            input,
            prefix,
            handle,
            line_start: true,
        }
    }
}

impl<H: FnMut(&[&str]) -> bool> Read for Split<'_, H> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let mut line = Vec::new();
            let most = MAX_LINE.min(buf.len() as u64);
            (&mut *self.input).take(most).read_until(b'\n', &mut line)?;
            let text = String::from_utf8_lossy(&line);
            let line_start = std::mem::replace(&mut self.line_start, line.ends_with(b"\n"));
            let words: Vec<_> = text.split_whitespace().collect();
            match words.split_first() {
                Some((first, words)) if line_start && *first == self.prefix => {
                    if !self.line_start || !(self.handle)(words) {
                        return Ok(0);
                    }
                }
                _ => {
                    buf[..line.len()].copy_from_slice(&line);
                    return Ok(line.len());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_only_taken_at_the_start_of_a_line() {
        let long = "x".repeat(MAX_LINE as usize);
        let text = format!("one\nring mute on\n{long}ring mute off\ntwo\n");
        let mut input = text.as_bytes();
        let mut taken = Vec::new();
        let mut rest = String::new();
        Split::new(&mut input, "ring", |words| {
            taken.push(words.join(" "));
            true
        })
        .read_to_string(&mut rest)
        .unwrap();
        assert_eq!(taken, ["mute on"]);
        assert_eq!(rest, format!("one\n{long}ring mute off\ntwo\n"));
    }
}

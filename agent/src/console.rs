use std::io::{self, BufRead, Read};

const MAX_LINE: u64 = 64;

pub struct Split<'a, H> {
    input: &'a mut dyn BufRead,
    prefix: &'static str,
    handle: H,
}

impl<'a, H: FnMut(&[&str]) -> bool> Split<'a, H> {
    pub fn new(input: &'a mut dyn BufRead, prefix: &'static str, handle: H) -> Self {
        Split {
            input,
            prefix,
            handle,
        }
    }
}

impl<H: FnMut(&[&str]) -> bool> Read for Split<'_, H> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let mut line = Vec::new();
            let most = MAX_LINE.min(buf.len() as u64);
            (&mut *self.input).take(most).read_until(b'\n', &mut line)?;
            let text = String::from_utf8_lossy(&line);
            let words: Vec<_> = text.split_whitespace().collect();
            match words.split_first() {
                Some((first, words)) if *first == self.prefix => {
                    if line.last() != Some(&b'\n') || !(self.handle)(words) {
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

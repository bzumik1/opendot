// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::Failure;
use std::ffi::OsString;

pub struct Args(Vec<String>);

impl Args {
    pub fn new(args: Vec<OsString>) -> Result<Self, Failure> {
        args.into_iter()
            .map(|a| {
                a.into_string()
                    .map_err(|a| Failure::usage(format!("{a:?} is not valid UTF-8")))
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn flag(&mut self, names: &[&str]) -> bool {
        let before = self.0.len();
        self.0.retain(|a| !names.contains(&a.as_str()));
        self.0.len() != before
    }

    pub fn value(&mut self, name: &str) -> Result<Option<String>, Failure> {
        let mut found = None;
        let mut i = 0;
        while i < self.0.len() {
            let joined = self.0[i]
                .strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('='))
                .map(str::to_owned);
            let value = if let Some(joined) = joined {
                self.0.remove(i);
                joined
            } else if self.0[i] == name {
                self.0.remove(i);
                if self.0.get(i).is_none_or(|v| v.starts_with("--")) {
                    return Err(Failure::usage(format!(
                        "{name} needs a value (write {name}=VALUE if the value starts with --)"
                    )));
                }
                self.0.remove(i)
            } else {
                i += 1;
                continue;
            };
            if found.replace(value).is_some() {
                return Err(Failure::usage(format!("{name} is given twice")));
            }
        }
        Ok(found)
    }

    pub fn positional(&mut self) -> Option<String> {
        let at = self
            .0
            .iter()
            .position(|a| a == "-" || !a.starts_with('-'))?;
        Some(self.0.remove(at))
    }

    pub fn finish(self) -> Result<(), Failure> {
        match self.0.first() {
            None => Ok(()),
            Some(a) if a.starts_with('-') => Err(Failure::usage(format!("unknown option {a:?}"))),
            Some(a) => Err(Failure::usage(format!("unexpected argument {a:?}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Args {
        Args::new(list.iter().map(OsString::from).collect()).unwrap()
    }

    #[test]
    fn takes_flags_values_and_positionals_in_any_order() {
        let mut a = args(&["--json", "status", "--file", "x", "--url=--y"]);
        assert!(a.flag(&["--json"]));
        assert!(!a.flag(&["--json"]));
        assert_eq!(a.value("--file").unwrap().as_deref(), Some("x"));
        assert_eq!(a.value("--url").unwrap().as_deref(), Some("--y"));
        assert_eq!(a.positional().as_deref(), Some("status"));
        assert_eq!(a.positional(), None);
        a.finish().unwrap();
    }

    #[test]
    fn refuses_missing_repeated_and_unknown() {
        assert!(args(&["--file"]).value("--file").is_err());
        assert!(args(&["--file", "--json"]).value("--file").is_err());
        assert!(args(&["--file", "a", "--file=b"]).value("--file").is_err());
        assert!(args(&["--nope"]).finish().is_err());
        assert!(args(&["more"]).finish().is_err());
    }

    #[test]
    fn a_single_dash_is_a_positional() {
        assert_eq!(args(&["-"]).positional().as_deref(), Some("-"));
    }
}

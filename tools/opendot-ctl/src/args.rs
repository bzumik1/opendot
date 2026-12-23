// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::Failure;
use std::ffi::OsString;

const VALUE_OPTIONS: [&str; 10] = [
    "--approver-key",
    "--approver-key-file",
    "--file",
    "--http",
    "--out",
    "--password-file",
    "--section",
    "--serial",
    "--ssh",
    "--ssid",
];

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
        let mut found = false;
        let mut i = 0;
        while i < self.0.len() {
            if !names.contains(&self.0[i].as_str()) || self.is_value(i) {
                i += 1;
                continue;
            }
            found = true;
            if self.follows_option(i) {
                i += 1;
            } else {
                self.0.remove(i);
            }
        }
        found
    }

    fn follows_option(&self, at: usize) -> bool {
        at > 0 && VALUE_OPTIONS.contains(&self.0[at - 1].as_str())
    }

    fn is_value(&self, at: usize) -> bool {
        self.follows_option(at) && !self.0[at].starts_with("--")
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
        let at = (0..self.0.len()).find(|&i| {
            let a = &self.0[i];
            (a == "-" || !a.starts_with('-')) && !self.is_value(i)
        })?;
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
    fn the_value_of_an_option_is_no_flag_and_no_positional() {
        let mut a = args(&["--ssid", "-V", "--out", "x", "wifi", "-V"]);
        assert!(a.flag(&["--version", "-V"]));
        assert_eq!(a.positional().as_deref(), Some("wifi"));
        assert_eq!(a.value("--ssid").unwrap().as_deref(), Some("-V"));
        assert_eq!(a.value("--out").unwrap().as_deref(), Some("x"));
        a.finish().unwrap();
    }

    #[test]
    fn a_flag_in_the_place_of_a_value_is_reported() {
        let mut a = args(&["--out", "--json", "wifi"]);
        assert!(a.flag(&["--json"]));
        assert_eq!(a.positional().as_deref(), Some("wifi"));
        assert!(a.value("--out").is_err());
    }

    #[test]
    fn a_single_dash_is_a_positional() {
        assert_eq!(args(&["-"]).positional().as_deref(), Some("-"));
    }
}

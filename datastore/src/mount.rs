const POINT: &str = "/data";

struct Line<'a> {
    point: &'a str,
    root: &'a str,
    options: &'a str,
    fstype: &'a str,
    source: &'a str,
    super_options: &'a str,
}

fn parse(line: &str) -> Option<Line<'_>> {
    let fields: Vec<&str> = line.split_ascii_whitespace().collect();
    let separator = fields.iter().skip(6).position(|&f| f == "-")? + 6;
    let (head, tail) = (&fields[..separator], &fields[separator + 1..]);
    let [id, parent, device, root, point, options, ..] = head else {
        return None;
    };
    let [fstype, source, super_options] = tail else {
        return None;
    };
    if id.parse::<u64>().is_err() || parent.parse::<u64>().is_err() || !device.contains(':') {
        return None;
    }
    Some(Line {
        point,
        root,
        options,
        fstype,
        source,
        super_options,
    })
}

fn has_rw(options: &str) -> bool {
    options.split(',').any(|option| option == "rw")
}

pub fn writable(mountinfo: &str) -> bool {
    let mut last = None;
    for line in mountinfo.lines().filter(|line| !line.trim().is_empty()) {
        let Some(parsed) = parse(line) else {
            return false;
        };
        if parsed.point == POINT {
            last = Some(parsed);
        }
    }
    last.is_some_and(|line| {
        line.root == "/"
            && has_rw(line.options)
            && line.fstype == "ubifs"
            && line.source == "ubi0:userdata"
            && has_rw(line.super_options)
    })
}

#[cfg(test)]
mod tests {
    use super::writable;

    const GOOD: &str = "42 30 0:38 / /data rw,noatime - ubifs ubi0:userdata rw,bulk_read";

    fn lines(extra: &[&str]) -> String {
        let mut out = String::from(
            "20 1 0:5 / / rw,relatime shared:1 - ext4 /dev/root rw\n21 20 0:6 / /proc rw - proc proc rw\n",
        );
        for line in extra {
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    #[test]
    fn accepts_the_writable_userdata_volume() {
        assert!(writable(&lines(&[GOOD])));
        assert!(writable(GOOD));
    }

    #[test]
    fn accepts_optional_fields() {
        for optional in ["", " shared:1", " shared:1 master:2", " a b c d"] {
            let line = format!("42 30 0:38 / /data rw,noatime{optional} - ubifs ubi0:userdata rw");
            assert!(writable(&line), "{optional}");
        }
    }

    #[test]
    fn needs_a_data_mount() {
        assert!(!writable(""));
        assert!(!writable(&lines(&[])));
        assert!(!writable(&lines(&[
            "42 30 0:38 / /data2 rw - ubifs ubi0:userdata rw",
            "43 30 0:39 / /data/opendot rw - ubifs ubi0:userdata rw",
            "44 30 0:40 / /mnt/data rw - ubifs ubi0:userdata rw",
        ])));
    }

    #[test]
    fn the_last_data_mount_decides() {
        let tmpfs = "50 30 0:50 / /data rw,nosuid - tmpfs tmpfs rw";
        assert!(!writable(&lines(&[GOOD, tmpfs])));
        assert!(writable(&lines(&[tmpfs, GOOD])));
        let read_only = "51 30 0:38 / /data ro - ubifs ubi0:userdata ro";
        assert!(!writable(&lines(&[GOOD, read_only])));
        assert!(writable(&lines(&[read_only, GOOD])));
    }

    #[test]
    fn refuses_a_read_only_mount_with_a_writable_superblock() {
        assert!(!writable(
            "42 30 0:38 / /data ro,noatime - ubifs ubi0:userdata rw"
        ));
    }

    #[test]
    fn refuses_a_writable_mount_with_a_read_only_superblock() {
        assert!(!writable(
            "42 30 0:38 / /data rw,noatime - ubifs ubi0:userdata ro"
        ));
    }

    #[test]
    fn refuses_a_bind_mount_with_another_root() {
        assert!(!writable(
            "42 30 0:38 /sub /data rw - ubifs ubi0:userdata rw"
        ));
        assert!(!writable(
            "42 30 0:38 /opendot /data rw - ubifs ubi0:userdata rw"
        ));
    }

    #[test]
    fn refuses_other_filesystems_and_sources() {
        for tail in [
            "tmpfs tmpfs rw",
            "ubifs ubi0:userdata2 rw",
            "ubifs ubi1:userdata rw",
            "ubifs ubi0:data rw",
            "ubifs2 ubi0:userdata rw",
            "ext4 ubi0:userdata rw",
        ] {
            assert!(
                !writable(&format!("42 30 0:38 / /data rw - {tail}")),
                "{tail}"
            );
        }
    }

    #[test]
    fn matches_whole_options_only() {
        assert!(!writable("42 30 0:38 / /data rwx - ubifs ubi0:userdata rw"));
        assert!(!writable("42 30 0:38 / /data rw - ubifs ubi0:userdata rwx"));
        assert!(!writable(
            "42 30 0:38 / /data nosuid - ubifs ubi0:userdata rw"
        ));
        assert!(writable(
            "42 30 0:38 / /data nosuid,rw - ubifs ubi0:userdata ro,rw"
        ));
    }

    #[test]
    fn malformed_lines_make_it_false() {
        for bad in [
            "garbage",
            "42 30 0:38 / /data rw ubifs ubi0:userdata rw",
            "42 30 0:38 / /data rw - ubifs ubi0:userdata",
            "42 30 0:38 / /data rw - ubifs ubi0:userdata rw extra",
            "42 30 0:38 / /data - ubifs ubi0:userdata rw",
            "x 30 0:38 / /data rw - ubifs ubi0:userdata rw",
            "42 30 38 / /data rw - ubifs ubi0:userdata rw",
            "42 30 0:38 / /data rw - ",
            "-",
        ] {
            assert!(!writable(bad), "{bad}");
            assert!(!writable(&lines(&[GOOD, bad])), "{bad}");
            assert!(!writable(&lines(&[bad, GOOD])), "{bad}");
        }
    }
}

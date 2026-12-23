use std::process::Command;

fn run(args: &[&str], code: i32) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_opendot-agent"))
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?}");
    let bytes = if code == 0 {
        assert!(output.stderr.is_empty());
        output.stdout
    } else {
        assert!(output.stdout.is_empty());
        output.stderr
    };
    String::from_utf8(bytes).unwrap()
}

#[test]
fn help_is_available_without_configuration() {
    let usage = run(&["--help"], 0);
    assert!(usage.starts_with("Usage: opendot-agent status"));
    assert!(usage.contains("--encryption-key-file PATH"));
    assert_eq!(
        usage.contains("--announce-ca PATH"),
        cfg!(feature = "announce-https")
    );
    assert_eq!(
        usage.contains("--media-source http://PRIVATE-IP:PORT/PATH/"),
        cfg!(feature = "announce")
    );
    assert_eq!(
        usage.contains("simulated-speaker"),
        cfg!(all(
            feature = "announce",
            any(
                feature = "simulated-output",
                not(feature = "speaker-output")
            )
        ))
    );
    for flag in ["-h", "--help"] {
        assert_eq!(run(&[flag], 0), usage);
        assert_eq!(run(&["serve", flag], 0), usage);
        let check = run(&["check", flag], 0);
        assert!(check.starts_with("Usage: opendot-agent check"));
        assert!(check.contains("/etc/opendot/api.key"));
        assert!(!check.contains("--listen"));
        let status = run(&["status", flag], 0);
        assert!(status.contains("JSON"));
        assert!(!status.contains("--listen"));
    }
    assert_eq!(run(&["check", "--listen", "elsewhere"], 2), usage);
    assert_eq!(run(&[], 2), usage);
    assert_eq!(run(&["unknown", "--help"], 2), usage);
}

#[test]
fn help_does_not_hide_configuration_errors() {
    assert!(run(&["serve", "--listen", "--help"], 1).contains("invalid listen address"));
    assert!(run(&["serve", "--help", "unexpected"], 1).contains("unknown option --help"));
    assert!(run(&["status", "-h", "extra"], 2).starts_with("Usage:"));
}

// SPDX-License-Identifier: MIT OR Apache-2.0
pub const COMMANDS: [&str; 6] = [
    "doctor",
    "verify-package",
    "status",
    "diagnostics",
    "improv",
    "recovery-guide",
];

pub const GENERAL: &str = "\
opendot-ctl - helper on your computer for an Echo Dot with OpenDot

Usage: opendot-ctl COMMAND [OPTIONS]

Commands:
  doctor          Check this computer: USB, serial port, fastboot, browser, SSH
  verify-package  Check an update package offline: files, sizes, SHA-256
  status          Show boot slot, version, sensors, mute and LED ring in short
  diagnostics     Show everything the device reports, for a bug report
  improv          Build and read Improv packets for Wi-Fi setup over Bluetooth
  recovery-guide  Print the checklist for the USB session and the way back
  help COMMAND    Show the options and examples of one command

Options for every command:
  --json          Print one JSON object instead of text
  -h, --help      Show help
  -V, --version   Show the version

Exit codes:
  0  done, no problem found
  1  done, and a problem was found
  2  wrong command or option
  3  the command could not do its work

This program never writes to an Echo. It has no default address and makes no
network connection unless you give --http or --ssh.
";

const DOCTOR: &str = "\
opendot-ctl doctor - check this computer before you connect an Echo

Usage: opendot-ctl doctor [--udev-rules] [--json]

Looks for fastboot, ssh, a browser with WebUSB, serial ports, known USB
devices and (on Linux) udev rules. It opens no device and changes nothing.

Options:
  --udev-rules   Print only the udev rules file, for Linux

Examples:
  opendot-ctl doctor
  opendot-ctl doctor --udev-rules | sudo tee /etc/udev/rules.d/70-opendot.rules
";

const VERIFY: &str = "\
opendot-ctl verify-package - check an update package offline

Usage: opendot-ctl verify-package DIR [OPTIONS]

DIR is a release package (one directory per version and SHA256SUMS), the
output of approve-package.sh (with a file named approved), or one build, such
as out/build/images. The command checks names, sizes, manifests and SHA-256
digests.

It does not check the RSA signature inside a FIT. Without an approver key the
result only means that the files are complete, not who made them.

Options:
  --approver-key HEX         Public key of the approver, 64 hex digits
  --approver-key-file FILE   The same key from a file, such as approver.pub

Examples:
  opendot-ctl verify-package ./package
  opendot-ctl verify-package ./approved --approver-key-file approver.pub
";

const STATUS: &str = "\
opendot-ctl status - show the state of an Echo in short

Usage: opendot-ctl status SOURCE [--json]

SOURCE is exactly one of:
  --ssh TARGET    Run the read-only probe over SSH, for example root@ECHO.
                  The host key must already be in known_hosts.
  --serial PATH   Run it on a root shell of the USB console (Linux, macOS)
  --http URL      Fetch a saved report from a http:// address
  --file PATH     Read a saved report; - reads standard input

Or:
  --print-probe   Print the probe, to read it or to run it yourself

Exit code 1 also means that the report is not from an Echo Dot 5 (cannoli).
The probe only reads. A muted microphone is reported as unknown, because the
polarity of the mute switch is not proven yet.

Examples:
  opendot-ctl status --ssh root@ECHO
  opendot-ctl status --print-probe > probe.sh
  opendot-ctl status --file report.txt
";

const DIAGNOSTICS: &str = "\
opendot-ctl diagnostics - show everything the device reports

Usage: opendot-ctl diagnostics SOURCE [--json]

Takes the same SOURCE as status and shows all values and checks. With --json
it includes the raw report. The report holds no Wi-Fi name, address, serial
number or key, but read it before you publish it.

SOURCE is exactly one of:
  --ssh TARGET    Run the read-only probe over SSH, for example root@ECHO
  --serial PATH   Run it on a root shell of the USB console (Linux, macOS)
  --http URL      Fetch a saved report from a http:// address
  --file PATH     Read a saved report; - reads standard input

Or:
  --print-probe   Print the probe, to read it or to run it yourself

Examples:
  opendot-ctl diagnostics --ssh root@ECHO --json > opendot-report.json
";

const IMPROV: &str = "\
opendot-ctl improv - build and read Improv packets (Wi-Fi over Bluetooth)

Usage: opendot-ctl improv wifi --ssid NAME (--password-stdin | --password-file FILE)
                               [--out FILE] [--show-packet]
       opendot-ctl improv identify
       opendot-ctl improv parse KIND (HEX | -) [--show-password]
       opendot-ctl improv info

This command has no Bluetooth of its own: it prepares and explains packets for
another program. Improv sends the Wi-Fi password in readable form over the air.

Actions:
  wifi       Build the packet with the Wi-Fi name and password. The packet
             holds the password, so it is shown only with --show-packet;
             --out writes it to a new file that only you can read.
  identify   Build the packet that asks the device to show itself
  parse      Explain a packet. KIND is state, error, capabilities,
             service-data, command or result. A command packet holds the
             password: give it with -, so it stays out of the shell history
  info       Show the UUIDs, states, errors and the steps on the device

Examples:
  opendot-ctl improv info
  opendot-ctl improv wifi --ssid Home --password-stdin --out packet.bin
  opendot-ctl improv parse state 02
  opendot-ctl improv parse command - < packet.hex
";

const RECOVERY: &str = "\
opendot-ctl recovery-guide - print the USB session and the way back

Usage: opendot-ctl recovery-guide [--section NAME | --list] [--json]

Prints a checklist. It connects to nothing and writes nothing.

Options:
  --list           Show the names of the sections
  --section NAME   Print one section: rules, before, session, way-back,
                   flasher or no-usb

Examples:
  opendot-ctl recovery-guide
  opendot-ctl recovery-guide --section way-back
";

pub fn command(name: &str) -> Option<&'static str> {
    Some(match name {
        "doctor" => DOCTOR,
        "verify-package" => VERIFY,
        "status" => STATUS,
        "diagnostics" => DIAGNOSTICS,
        "improv" => IMPROV,
        "recovery-guide" => RECOVERY,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_help() {
        for name in COMMANDS {
            let text = command(name).unwrap();
            assert!(text.starts_with(&format!("opendot-ctl {name} - ")));
            assert!(text.contains("\nUsage: opendot-ctl "));
            assert!(GENERAL.contains(&format!("\n  {name} ")));
        }
        assert!(command("other").is_none());
    }

    #[test]
    fn help_fits_a_terminal() {
        for text in COMMANDS.iter().filter_map(|c| command(c)).chain([GENERAL]) {
            for line in text.lines() {
                assert!(line.chars().count() <= 84, "{line}");
            }
        }
    }
}

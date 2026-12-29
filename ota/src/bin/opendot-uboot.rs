#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::process::ExitCode;

use bootctl::confirm::VerifyingKey;
use bootctl::identity::{hex, unhex};
use otactl::files;
use otactl::loader::Bundle;
use otactl::loader_tool::{self as tool, Release};

const USAGE: &str = "usage: opendot-uboot pack U_BOOT_SIGNED_BIN LABEL SEQUENCE TIMESTAMP NEW_DIR
              (stamps the production u-boot-signed.bin and writes uboot_a.fit and uboot_b.fit)
       opendot-uboot describe IMAGE
       opendot-uboot bl2 COPY_0 COPY_1 COPY_2 COPY_3
              (prints the line of a supported BL2 for BL2_LIST)
       opendot-uboot message [--new|--existing] UBOOT_B_FIT BL2_LIST NEW_MESSAGE
       opendot-uboot seal [--new|--existing] UBOOT_B_FIT BL2_LIST SIGNATURE APPROVER_HEX NEW_BUNDLE
              (--existing signs a release that is already out again, its os may be u-boot;
               without an option and with --new its os must be linux)
       opendot-uboot verify APPROVER_HEX BUNDLE
       opendot-uboot status SOCKET
       opendot-uboot install SOCKET REQUEST DEVICE VERSION
       opendot-uboot allow-retry SOCKET REQUEST DEVICE VERSION
       opendot-uboot result SOCKET REQUEST";

fn number(text: &str) -> Result<u32, Box<dyn Error>> {
    match text.parse::<u32>() {
        Ok(value) if value.to_string() == text => Ok(value),
        _ => Err(format!("not a number: {text}").into()),
    }
}

fn approver(text: &str) -> Result<VerifyingKey, Box<dyn Error>> {
    let bytes = unhex(text).ok_or("the approver's key is not 64 hex digits")?;
    Ok(VerifyingKey::from_bytes(&bytes).map_err(|_| "not an Ed25519 key")?)
}

fn read(path: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    fs::read(path).map_err(|e| format!("{path}: {e}").into())
}

fn bl2_list(path: &str) -> Result<Vec<bootctl::uboot_bundle::Bl2Build>, Box<dyn Error>> {
    Ok(tool::read_bl2_list(std::str::from_utf8(&read(path)?)?)?)
}

fn pack(args: [&str; 5]) -> Result<(), Box<dyn Error>> {
    let [payload, label, sequence, timestamp, dir] = args;
    let pair = tool::pack(
        &read(payload)?,
        label,
        number(sequence)?,
        number(timestamp)?,
    )?;
    let dir = Path::new(dir);
    fs::DirBuilder::new().mode(0o755).create(dir)?;
    for (name, image) in [("uboot_a.fit", &pair.a), ("uboot_b.fit", &pair.b)] {
        files::create(&dir.join(name), image)?;
        print!("{name}\n{}", tool::describe(image)?);
    }
    files::sync_parent(dir)?;
    Ok(())
}

fn message(args: [&str; 3], kind: Release) -> Result<(), Box<dyn Error>> {
    let [image, list, new] = args;
    let message = tool::message(&read(image)?, bl2_list(list)?, kind)?;
    Ok(files::create(Path::new(new), &message)?)
}

fn seal(args: [&str; 5], kind: Release) -> Result<(), Box<dyn Error>> {
    let [image, list, signature, key, new] = args;
    let bundle = tool::seal(
        &read(image)?,
        bl2_list(list)?,
        &read(signature)?,
        &approver(key)?,
        kind,
    )?;
    Ok(files::create(Path::new(new), &bundle)?)
}

fn control(socket: &str, request: &[&str]) -> Result<(), Box<dyn Error>> {
    let answer = tool::ask(Path::new(socket), &request.join(" "))?;
    println!("{answer}");
    if answer.starts_with("{\"ok\":true") {
        Ok(())
    } else {
        Err("the controller refused".into())
    }
}

fn run(args: &[&str]) -> Result<(), Box<dyn Error>> {
    match *args {
        ["pack", payload, label, sequence, timestamp, dir] => {
            pack([payload, label, sequence, timestamp, dir])
        }
        ["describe", image] => {
            print!("{}", tool::describe(&read(image)?)?);
            Ok(())
        }
        ["bl2", a, b, c, d] => {
            let build = tool::measure_bl2(&[read(a)?, read(b)?, read(c)?, read(d)?])?;
            println!("bl2 {} {}", build.bytes, hex(&build.sha256));
            Ok(())
        }
        ["message", "--existing", image, list, new] => {
            message([image, list, new], Release::Existing)
        }
        ["message", image, list, new] | ["message", "--new", image, list, new] => {
            message([image, list, new], Release::New)
        }
        ["seal", "--existing", image, list, signature, key, new] => {
            seal([image, list, signature, key, new], Release::Existing)
        }
        ["seal", image, list, signature, key, new]
        | ["seal", "--new", image, list, signature, key, new] => {
            seal([image, list, signature, key, new], Release::New)
        }
        ["verify", key, bundle] => {
            let (found, image) = Bundle::open(Path::new(bundle), &approver(key)?)?;
            println!("version {}", found.name);
            print!("{}{}", found.manifest.body(), tool::describe(&image)?);
            Ok(())
        }
        ["status", socket] => control(socket, &["status"]),
        ["install", socket, request, device, version] => {
            control(socket, &["uboot-install", request, device, version])
        }
        ["allow-retry", socket, request, device, version] => {
            control(socket, &["uboot-allow-retry", request, device, version])
        }
        ["result", socket, request] => control(socket, &["result", request]),
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("opendot-uboot: {e}");
            ExitCode::FAILURE
        }
    }
}

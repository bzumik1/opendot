#![forbid(unsafe_code)]

use otactl::boot_ssh;

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use bootctl::confirm::{DeviceKey, SigningKey, VerifyingKey};
use bootctl::control::Ledger;
use bootctl::identity::{hex, unhex};
use bootctl::remote::{self, Observation};
use otactl::api;
use otactl::enrol;
use otactl::files;
use otactl::first_record;
use otactl::journal::Journal;
use otactl::loader::Bundles;
use otactl::real;
use otactl::registry::Registry;
use otactl::service::{Service, Settings};

const USAGE: &str = "usage: opendot-ota-controller init STATE_DIR
       opendot-ota-controller serve STATE_DIR SOCKET [--simulation] [--idle-ms N] [--step-ms N]
              [--link-timeout-ms N] [--prepare-limit-ms N]
              [--lab-install-ssh PRIVATE_DIR USER 127.0.0.1 PORT APPROVER_HEX SEQUENCE]
              [--lab-control-ssh PRIVATE_DIR PORT]
              (the lab options need --simulation; without it the registry holds only ssh:A.B.C.D:PORT devices)
       opendot-ota-controller first-record SYSTEM_SQFS SYSTEM_MANIFEST NEW_CACHE_IMAGE
       opendot-ota-controller enrol STATE_DIR ID IPV4 PORT HOSTKEY_FILE DEVICE_PUB_HEX OUT_DIR
              (prints: device ID DEVICE_PUB_HEX ssh:IPV4:PORT OFFER VERSION[,VERSION...]; replace OFFER and the
               versions by registered build versions before adding the line to STATE_DIR/registry)
       opendot-ota-controller init-boot-key NEW_DIR
       opendot-ota-controller observe-boot PUBLIC_KEY_HEX PORT
       opendot-ota-controller serve-boot SOCKET PUBLIC_KEY_HEX PORT
       opendot-ota-controller serve-boot-ssh SOCKET PUBLIC_KEY_HEX PRIVATE_DIR USER IPV4 PORT
       opendot-ota-controller verify-slot-ssh PRIVATE_DIR USER IPV4 PORT SLOT APPROVER_HEX SEQUENCE VERSION APPROVED_FILE
       opendot-ota-controller install-ssh PRIVATE_DIR USER IPV4 PORT SLOT APPROVER_HEX SEQUENCE VERSION APPROVED_FILE BUILDS_DIR BOOT_ID_HEX RECORD_SEQUENCE";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

fn init(state: &Path) -> Result<(), Box<dyn Error>> {
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).map_err(|_| "no randomness")?;
    files::create(
        &state.join("controller.key"),
        format!("{}\n", hex(&seed)).as_bytes(),
    )?;
    Ledger::create(&state.join("ledger"))?;
    Journal::create(&state.join("journal"))?;
    println!(
        "{}",
        hex(&SigningKey::from_bytes(&seed).verifying_key().to_bytes())
    );
    Ok(())
}

fn init_boot_key(dir: &Path) -> Result<(), Box<dyn Error>> {
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).map_err(|_| "no randomness")?;
    let pin = hex(&SigningKey::from_bytes(&seed).verifying_key().to_bytes());
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    files::sync_parent(dir)?;
    if fs::metadata(dir)?.permissions().mode() & 0o7777 != 0o700 {
        return Err("expected a private directory with mode 0700".into());
    }
    let private = dir.join("boot.seed");
    files::create(&private, &seed)?;
    if fs::metadata(&private)?.permissions().mode() & 0o7777 != 0o600 {
        return Err("expected a private seed with mode 0600".into());
    }
    let public = format!("{pin}\n");
    files::create(&dir.join("boot.pub"), public.as_bytes())?;
    io::stdout().write_all(public.as_bytes())?;
    Ok(())
}

fn read_key(path: &Path) -> Result<SigningKey, Box<dyn Error>> {
    if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
        return Err("controller.key is readable by others".into());
    }
    let text = fs::read_to_string(path)?;
    let seed = unhex(text.trim_end()).ok_or("controller.key is damaged")?;
    Ok(SigningKey::from_bytes(&seed))
}

fn serve(state: &Path, socket: &Path, options: &[String]) -> Result<(), Box<dyn Error>> {
    let mut settings = Settings::default();
    let mut simulation = false;
    let mut ssh = None;
    let mut control = None;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        if option == "--simulation" {
            simulation = true;
            continue;
        }
        if option == "--lab-control-ssh" {
            let dir = rest.next().ok_or(USAGE)?;
            let port = rest.next().ok_or(USAGE)?;
            let number = port.parse::<u16>().map_err(|_| USAGE)?;
            if control.is_some() || number == 0 || number.to_string() != *port {
                return Err(USAGE.into());
            }
            control = Some(boot_ssh::Endpoint::address(
                dir.into(),
                "root",
                "127.0.0.1",
                number,
            )?);
            continue;
        }
        if option == "--lab-install-ssh" {
            if ssh.is_some() {
                return Err(USAGE.into());
            }
            let mut arg = || rest.next().map(String::as_str).ok_or(USAGE);
            let (dir, user, host, port, pin, seq) =
                (arg()?, arg()?, arg()?, arg()?, arg()?, arg()?);
            let (key, port) = endpoint(pin, port)?;
            let sequence = seq.parse::<u64>().map_err(|_| USAGE)?;
            if host != "127.0.0.1" || sequence == 0 || sequence.to_string() != seq {
                return Err(USAGE.into());
            }
            let remote = boot_ssh::Endpoint::address(dir.into(), user, host, port)?;
            ssh = Some((
                remote,
                VerifyingKey::from_bytes(&key).map_err(|_| USAGE)?,
                sequence,
            ));
            continue;
        }
        let field = match option.as_str() {
            "--idle-ms" => &mut settings.idle,
            "--step-ms" => &mut settings.step,
            "--link-timeout-ms" => &mut settings.link_timeout,
            "--prepare-limit-ms" => &mut settings.prepare_limit,
            _ => return Err(USAGE.into()),
        };
        let value: u64 = rest.next().ok_or(USAGE)?.parse()?;
        if value == 0 {
            return Err(USAGE.into());
        }
        *field = Duration::from_millis(value);
    }
    if !simulation && (ssh.is_some() || control.is_some()) {
        return Err("the lab SSH options need --simulation".into());
    }
    let registry = Registry::load(&state.join("registry"))?;
    if simulation && registry.has_ssh() {
        return Err("--simulation refuses a registry with ssh devices".into());
    }
    if !simulation && registry.has_simulation() {
        return Err("a registry with simulated devices needs --simulation".into());
    }
    let key = read_key(&state.join("controller.key"))?;
    let real = if registry.has_ssh() {
        let state = state.canonicalize()?;
        let approver = real::approver(&state)?;
        let loaders = Bundles::load(&state, &approver)?;
        for skipped in loaders.skipped() {
            eprintln!("opendot-ota-controller: {skipped}");
        }
        Some((approver, real::open(&state, &registry)?, loaders))
    } else {
        None
    };
    let mut service = Service::open(state, registry, key, settings)?;
    if let Some((approver, pairs, loaders)) = real {
        service = service
            .with_devices(&approver, pairs)?
            .with_loaders(loaders);
    }
    if let Some((remote, key, sequence)) = ssh {
        service = service.with_lab_install_ssh(remote, key, sequence)?;
    }
    if let Some(remote) = control {
        service = service.with_lab_control_ssh(remote)?;
    }
    let service = Arc::new(service);
    api::serve(&service, api::bind(socket)?);
    let workers = service.start();
    let ready = if simulation {
        "ready, simulated devices only"
    } else {
        "ready"
    };
    eprintln!("opendot-ota-controller: {ready}");
    let why = service.wait_for_stop();
    let mut panicked = false;
    for worker in workers {
        panicked |= worker.join().is_err();
    }
    let otherwise = if panicked {
        "a worker panicked"
    } else {
        "stopped"
    };
    Err(why.unwrap_or_else(|| otherwise.to_owned()).into())
}

fn enrol(args: &[&str]) -> Result<(), Box<dyn Error>> {
    let [state, id, host, port, host_key, device, out] = *args else {
        return Err(USAGE.into());
    };
    let state = Path::new(state);
    let key = read_key(&state.join("controller.key"))?;
    let device_key = unhex(device).ok_or("DEVICE_PUB_HEX is not 64 lower-case hex characters")?;
    let address = format!("ssh:{host}:{port}");
    let line = enrol::enrol(&enrol::Request {
        state,
        id,
        address: &address,
        host_key_file: Path::new(host_key),
        device_key,
        controller_key: key.verifying_key().to_bytes(),
        out: Path::new(out),
    })?;
    println!("{line}");
    Ok(())
}

fn observation_json(observation: &Observation) -> String {
    let seen = &observation.seen;
    let boot = seen.running.boot();
    let build = seen.running.build();
    let standing = match (seen.committed, seen.undecided) {
        (true, _) => "committed",
        (false, true) => "undecided",
        (false, false) => "other-slot",
    };
    let current = observation
        .current
        .as_ref()
        .map_or_else(|| "null".to_owned(), |record| record.seq.to_string());
    format!(
        "{{\"boot_id\":\"{}\",\"slot\":\"{}\",\"reason\":\"{}\",\"fail_count\":{},\"boot_seq\":{},\"current_seq\":{current},\"standing\":\"{standing}\",\"build\":{{\"fit_sha256\":\"{}\",\"system_bytes\":{},\"system_sha256\":\"{}\"}}}}",
        hex(seen.running.boot_id()),
        boot.slot,
        boot.reason.name(),
        boot.fail_count,
        boot.record_seq,
        hex(&build.fit_sha256),
        build.system.bytes,
        hex(&build.system.sha256),
    )
}

fn endpoint(key: &str, port: &str) -> Result<(DeviceKey, u16), Box<dyn Error>> {
    let device: DeviceKey = unhex(key)
        .filter(|raw| VerifyingKey::from_bytes(raw).is_ok())
        .ok_or("PUBLIC_KEY_HEX is not an ed25519 public key in lowercase hex")?;
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|number| *number != 0 && number.to_string() == port)
        .ok_or("PORT is not a TCP port")?;
    Ok((device, port))
}

fn verify_slot(args: &[&str]) -> Result<(), Box<dyn Error>> {
    let [dir, user, host, port, slot, pin, seq, version, path] = *args else {
        return Err(USAGE.into());
    };
    let slot = bootctl::Slot::from_letter(slot).ok_or(USAGE)?;
    let (key, port) = endpoint(pin, port)?;
    let approver = VerifyingKey::from_bytes(&key).map_err(|_| USAGE)?;
    if !otactl::approved::is_name(version) || seq.parse::<u64>().is_err() {
        return Err(USAGE.into());
    }
    let list = otactl::approved::carried(Path::new(path))?.ok_or("missing approval list")?;
    let mut request = format!("{seq} {version}\n").into_bytes();
    request.extend(list);
    let result = boot_ssh::Endpoint::verify_slot(
        PathBuf::from(dir),
        user,
        host,
        port,
        slot,
        &approver,
        &request,
    )?;
    io::stdout().write_all(result.as_bytes())?;
    Ok(())
}

fn install_ssh(args: &[&str]) -> Result<(), Box<dyn Error>> {
    let [
        dir,
        user,
        host,
        port,
        slot,
        pin,
        seq,
        version,
        path,
        builds,
        boot_id,
        record,
    ] = *args
    else {
        return Err(USAGE.into());
    };
    let slot = bootctl::Slot::from_letter(slot).ok_or(USAGE)?;
    let (key, port) = endpoint(pin, port)?;
    let approver = VerifyingKey::from_bytes(&key).map_err(|_| USAGE)?;
    let approval_sequence = seq.parse::<u64>()?;
    let record_sequence = record.parse::<u32>()?;
    if !otactl::approved::is_name(version)
        || approval_sequence.to_string() != seq
        || record_sequence.to_string() != record
    {
        return Err(USAGE.into());
    }
    let list = otactl::approved::carried(Path::new(path))?.ok_or("missing approval list")?;
    let approved = otactl::approved::Approved::open(&approver, &list)?;
    if approved.sequence != approval_sequence {
        return Err("unexpected approval sequence".into());
    }
    let request = bootctl::install::Install {
        boot_id: unhex(boot_id).ok_or(USAGE)?,
        slot,
        seq: record_sequence,
        approval_sequence: approved.sequence,
        package: approved
            .builds
            .version(version)
            .ok_or("version absent from approval")?
            .package,
    };
    let prepared = otactl::install_stream::Prepared::open(&request, Path::new(builds))?;
    let remote = boot_ssh::Endpoint::address(PathBuf::from(dir), user, host, port)?;
    let installed = remote.install(prepared)?;
    io::stdout().write_all(request.receipt(installed).as_bytes())?;
    Ok(())
}

fn probe(device: &DeviceKey, port: u16) -> Result<String, Box<dyn Error>> {
    let socket = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), CONNECT_TIMEOUT)?;
    let observation =
        remote::probe(socket, device).map_err(|e| format!("observation failed: {e:?}"))?;
    Ok(observation_json(&observation))
}

fn observe_boot(key: &str, port: &str) -> Result<(), Box<dyn Error>> {
    let (device, port) = endpoint(key, port)?;
    println!("{}", probe(&device, port)?);
    Ok(())
}

enum Transport {
    Local(u16),
    Ssh(boot_ssh::Endpoint),
}

fn serve_sample(
    stream: &mut UnixStream,
    device: &DeviceKey,
    transport: &Transport,
) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(250)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    let mut request = [0; 8];
    stream.read_exact(&mut request)?;
    if &request != b"observe\n" {
        return stream.write_all(b"{\"ok\":false,\"error\":\"malformed\"}\n");
    }
    let result = match transport {
        Transport::Local(port) => probe(device, *port).ok(),
        Transport::Ssh(ssh) => remote::probe_via(device, |query| ssh.exchange(device, query))
            .ok()
            .map(|sample| observation_json(&sample)),
    };
    match result {
        Some(sample) => writeln!(
            stream,
            "{{\"ok\":true,\"device\":\"{}\",\"observation\":{sample}}}",
            hex(device)
        ),
        None => stream.write_all(b"{\"ok\":false,\"error\":\"unavailable\"}\n"),
    }
}

fn serve_boot(
    path: &Path,
    key: &str,
    port: &str,
    ssh: Option<(&str, &str, &str)>,
) -> Result<(), Box<dyn Error>> {
    let (device, port) = endpoint(key, port)?;
    let transport = match ssh {
        Some((dir, user, host)) => Transport::Ssh(boot_ssh::Endpoint::new(
            dir.into(),
            user,
            host,
            port,
            &device,
        )?),
        None => Transport::Local(port),
    };
    let listener = api::bind(path)?;
    writeln!(io::stdout(), "ready")?;
    io::stdout().flush()?;
    let active = Arc::new(transport);
    for stream in listener.incoming() {
        let mut stream = stream?;
        if Arc::strong_count(&active) > 1 {
            continue;
        }
        let busy = Arc::clone(&active);
        std::thread::Builder::new().spawn(move || {
            let _ = serve_sample(&mut stream, &device, &busy);
            drop(busy);
            drop(stream);
        })?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let fields: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match fields[..] {
        ["init-boot-key", dir] => init_boot_key(Path::new(dir)),
        ["init", state] => init(Path::new(state)),
        ["enrol", ref rest @ ..] => enrol(rest),
        ["first-record", system, manifest, out] => {
            first_record::write(Path::new(system), Path::new(manifest), Path::new(out))
                .map(|system| println!("slot a sequence 1 system {}", hex(&system.sha256)))
        }
        ["serve", state, socket, ..] => {
            serve(&PathBuf::from(state), &PathBuf::from(socket), &args[3..])
        }
        ["serve-boot", socket, key, port] => serve_boot(Path::new(socket), key, port, None),
        ["serve-boot-ssh", socket, key, dir, user, host, port] => {
            serve_boot(Path::new(socket), key, port, Some((dir, user, host)))
        }
        ["install-ssh", ref rest @ ..] => install_ssh(rest),
        ["verify-slot-ssh", ref rest @ ..] => verify_slot(rest),
        ["observe-boot", key, port] => observe_boot(key, port),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("opendot-ota-controller: {e}");
            ExitCode::FAILURE
        }
    }
}

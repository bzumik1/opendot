#![cfg(not(test))]
#![allow(dead_code)]

#[macro_use]
mod log;
mod boot;
mod common;
pub mod corpus;
pub mod heap;
pub mod mutate;
mod ota;
mod scratch;
pub mod source;

macro_rules! mount {
    ($($name:ident: $source:literal $(+ $probe:ident)?;)*) => {
        $(
            mod $name {
                include!($source);
                $(pub mod $probe;)?
            }
        )*
    };
}

mount! {
    alsa_identity: "../../agent/src/alsa_identity.rs" + probe;
    announce: "../../agent/src/announce.rs";
    api: "../../agent/src/api.rs" + probe;
    console: "../../agent/src/console.rs" + probe;
    diagnostics: "../../agent/src/diagnostics.rs";
    dl2: "../../agent/src/dl2.rs" + probe;
    history: "../../agent/src/history.rs" + probe;
    http_source: "../../agent/src/http_source.rs" + probe;
    https_source: "../../agent/src/https_source.rs" + probe;
    mdns: "../../agent/src/mdns.rs" + probe;
    name_file: "../../agent/src/name_file.rs" + probe;
    noise: "../../agent/src/noise.rs" + probe;
    output: "../../agent/src/output.rs" + probe;
    pcm: "../../agent/src/pcm.rs";
    proto: "../../agent/src/proto.rs" + probe;
    sensors: "../../agent/src/sensors.rs";
    session_time: "../../agent/src/session_time.rs" + probe;
    speech: "../../agent/src/speech.rs";
    voice: "../../agent/src/voice.rs" + probe;
    wav: "../../agent/src/wav.rs" + probe;
    way: "../../agent/src/way.rs" + probe;
    boot_ssh: "../../ota/src/boot_ssh.rs" + probe;
    journal: "../../ota/src/journal.rs" + probe;
    link: "../../ota/src/link.rs" + probe;
}

#[path = "../../agent/src"]
mod mounted {
    pub mod ambient;
    pub mod chime;
    pub mod presence;
    pub mod telemetry;
    pub mod timer_state;
    pub mod timers;
}

mod control;
mod flasher;
mod improv;
mod mic;
mod peripherals;
mod speaker_engine;
mod speaker_profile;
mod timer_input;
mod ubi;
mod uboot;
mod ultrasound;
mod wake_word_model;

use bootctl_ubi::UbiError;
use mounted::{ambient, chime, presence, telemetry, timer_state, timers};
use otactl::{approved, files, install_stream, measure, registry};

type Console = Box<dyn FnOnce(&mut dyn std::io::BufRead) + Send>;

fn require_lab() -> Result<(), UbiError> {
    Err(UbiError::NotTheLab)
}

fn uptime_secs(input: &str) -> Option<u64> {
    let seconds = input.split_whitespace().next()?;
    seconds.split_once('.')?.0.parse().ok()
}

fn require_platform() -> Result<(), UbiError> {
    require_lab()
}

pub struct Target {
    pub name: &'static str,
    pub run: fn(&[u8]),
    pub heap: usize,
    pub longest: usize,
}

const KIB: usize = 1024;

const fn target(name: &'static str, run: fn(&[u8]), heap: usize, longest: usize) -> Target {
    Target {
        name,
        run,
        heap,
        longest,
    }
}

pub const TARGETS: &[Target] = &[
    target("proto_frame", proto::probe::frame, 256 * KIB, 20 * KIB),
    target("proto_fields", proto::probe::fields, 256 * KIB, 20 * KIB),
    target(
        "proto_round_trip",
        proto::probe::round_trip,
        256 * KIB,
        4 * KIB,
    ),
    target("proto_varint", proto::probe::varint, 256 * KIB, 16),
    target("noise_split", noise::probe::split, 256 * KIB, 4 * KIB),
    target("noise_key_file", noise::probe::key_file, 256 * KIB, KIB),
    target(
        "noise_unauthenticated",
        noise::probe::unauthenticated,
        256 * KIB,
        KIB,
    ),
    target("noise_transport", noise::probe::transport, 256 * KIB, KIB),
    target("noise_initiator", noise::probe::initiator, 256 * KIB, KIB),
    target("mdns_packet", mdns::probe::packet, 256 * KIB, 9000),
    target("mdns_questions", mdns::probe::questions, 256 * KIB, KIB),
    target(
        "http_response",
        http_source::probe::response,
        256 * KIB,
        12 * KIB,
    ),
    target(
        "http_shaped",
        http_source::probe::shaped,
        256 * KIB,
        4 * KIB,
    ),
    target("http_url", http_source::probe::url, 256 * KIB, KIB),
    target("https_dates", https_source::probe::dates, 256 * KIB, 64),
    target("https_der", https_source::probe::der, 256 * KIB, 4 * KIB),
    target("https_pem", https_source::probe::pem, 256 * KIB, 4 * KIB),
    target("https_site", https_source::probe::site, 256 * KIB, KIB),
    target("wav_stream", wav::probe::stream, 512 * KIB, 16 * KIB),
    target("wav_chunks", wav::probe::chunks, 512 * KIB, 16 * KIB),
    target("pcm_whole", dl2::probe::whole, 512 * KIB, KIB),
    target("pcm_orders", dl2::probe::orders, 512 * KIB, KIB),
    target("time_payload", session_time::probe::payload, 256 * KIB, KIB),
    target("time_clock", session_time::probe::clock, 256 * KIB, KIB),
    target("ring_history", history::probe::record, 256 * KIB, 512),
    target("output_raw", output::probe::raw, 256 * KIB, KIB),
    target("output_commands", output::probe::commands, 256 * KIB, KIB),
    target("voice_messages", voice::probe::messages, 256 * KIB, KIB),
    target("voice_machine", voice::probe::machine, 256 * KIB, KIB),
    target("way_named", way::probe::named_addresses, 256 * KIB, 4 * KIB),
    target("api_raw", api::probe::raw, 256 * KIB, 2 * KIB),
    target("api_messages", api::probe::messages, 256 * KIB, 2 * KIB),
    target("api_deaf", api::probe::deaf, 64 * KIB, KIB),
    target("api_slow", api::probe::slow, 64 * KIB, 256),
    target("api_identity", api::probe::identity, 256 * KIB, 64),
    target("ota_link", link::probe::answers, 256 * KIB, 2 * KIB),
    target("ota_replies", boot_ssh::probe::replies, 256 * KIB, 6 * KIB),
    target("ota_journal", journal::probe::text, 256 * KIB, 2 * KIB),
    target("ota_entries", journal::probe::entries, 256 * KIB, 2 * KIB),
    target("ota_registry", ota::registry, 256 * KIB, 2 * KIB),
    target("ota_receipt", ota::receipt, 256 * KIB, KIB),
    target("boot_record", boot::record, 64 * KIB, 256),
    target("boot_decisions", boot::decisions, 64 * KIB, 64),
    target("boot_machine", boot::machine, 512 * KIB, KIB),
    target("boot_manifest", boot::manifest, 64 * KIB, KIB),
    target("boot_chosen", boot::chosen, 64 * KIB, KIB),
    target("boot_approved", boot::approved, 256 * KIB, KIB),
    target("boot_slot_check", boot::slot_check, 256 * KIB, KIB),
    target("boot_install", boot::install, 64 * KIB, KIB),
    target("boot_supervisor", boot::supervisor, 64 * KIB, KIB),
    target("boot_ledger", boot::ledger, 256 * KIB, KIB),
    target("boot_statement", boot::statement, 64 * KIB, 256),
    target("ubi_schedule", ubi::schedule, 64 * KIB, 256),
    target("ubi_identity", ubi::identity, 64 * KIB, KIB),
    target("ubi_pair", ubi::pair, 64 * KIB, 64),
    target("uboot_fdt", uboot::fdt::raw, 512 * KIB, 4 * KIB),
    target("uboot_fdt_tree", uboot::fdt::tree, 8192 * KIB, 2 * KIB),
    target("uboot_fit", uboot::fit::run, 12 * 1024 * KIB, 512),
    target("uboot_bundle", uboot::bundle::run, 512 * KIB, 2560),
    target("uboot_bl2", uboot::bl2::run, 512 * KIB, 64),
    target("uboot_status", uboot::status::run, 512 * KIB, 2 * KIB),
    target("uboot_wire", uboot::wire::run, 1024 * KIB, 6 * KIB),
    target("control_keys", control::keys::run, 1024 * KIB, KIB),
    target("control_listfile", control::listfile::run, 1024 * KIB, KIB),
    target("control_relay", control::relay::run, 1024 * KIB, 6 * KIB),
    target("control_serve", control::serve::run, 1024 * KIB, 4 * KIB),
    target("control_daemon", control::daemon::run, 8192 * KIB, 2 * KIB),
    target("control_loader", control::loader::run, 32 * 1024 * KIB, 64),
    target("uboot_receive", uboot::receive::run, 32 * 1024 * KIB, 16),
    target("console_lines", console::probe::lines, 256 * KIB, 2 * KIB),
    target("name_file", name_file::probe::contents, 64 * KIB, 256),
    target(
        "alsa_cards",
        alsa_identity::probe::listing,
        256 * KIB,
        6 * KIB,
    ),
    target("timer_events", timer_input::events, 256 * KIB, 2 * KIB),
    target("timer_state", timer_input::state, 512 * KIB, 4 * KIB),
    target(
        "speaker_profile",
        speaker_profile::contents,
        256 * KIB,
        2 * KIB,
    ),
    target("mic_frames", mic::frames, 64 * KIB, KIB),
    target("wake_model", wake_word_model::shaped, 32 * KIB * KIB, 512),
    target(
        "wake_bytes",
        wake_word_model::bytes,
        32 * KIB * KIB,
        8 * KIB,
    ),
    target("input_keys", peripherals::keys, 256 * KIB, KIB),
    target("input_bitmap", peripherals::bitmap, 256 * KIB, KIB),
    target("sysfs_attributes", peripherals::attributes, 256 * KIB, 512),
    target("improv_settings", improv::settings, 64 * KIB, 512),
    target("improv_frames", improv::frames, 64 * KIB, KIB),
    target("improv_requests", improv::requests, 64 * KIB, 600),
    target("improv_evidence", improv::evidence, 256 * KIB, KIB),
    target("improv_listing", improv::listing, 256 * KIB, 2 * KIB),
    target("improv_selection", improv::selection, 64 * KIB, 256),
    target("improv_gestures", improv::gestures, 64 * KIB, KIB),
    target("improv_server", improv::server, 64 * KIB, 2 * KIB),
    target("improv_store", improv::store, 64 * KIB, 512),
    target("flasher_fdt", flasher::images::fdt, 12288 * KIB, 4096),
    target("flasher_record", flasher::images::record, 256 * KIB, 8192),
    target("flasher_report", flasher::texts::report, 256 * KIB, 2048),
    target("flasher_package", flasher::texts::package, 512 * KIB, 4096),
    target("flasher_keys", flasher::texts::keys, 256 * KIB, 2048),
    target("flasher_action", flasher::messages::action, 256 * KIB, 2048),
    target("flasher_request", flasher::server::request, 256 * KIB, 2048),
    target("flasher_http", flasher::server::http, 1024 * KIB, 4096),
    target("flasher_od1", flasher::device::od1, 1024 * KIB, 2048),
    target(
        "flasher_fastboot",
        flasher::links::fastboot,
        256 * KIB,
        1024,
    ),
    target("flasher_improv", flasher::links::improv, 256 * KIB, 1024),
    target(
        "flasher_manifest",
        flasher::files::manifest,
        512 * KIB,
        1024,
    ),
    target("flasher_journal", flasher::files::journal, 512 * KIB, 1024),
    target("flasher_ubi", flasher::blocks::ubi, 2048 * KIB, 1024),
    target("flasher_ws", flasher::frames::socket, 8192 * KIB, 4096),
    target("speaker_engine", speaker_engine::calls, 1024 * KIB, 512),
    target("ultrasound_config", ultrasound::config, 64 * KIB, 128),
    target("ultrasound_session", ultrasound::session, 4096 * KIB, 512),
    target("wake_memory", wake_word_model::budget, 32 * KIB * KIB, 256),
];

impl Target {
    pub fn check(&self, data: &[u8]) {
        let data = &data[..data.len().min(self.longest)];
        let used = heap::peak(|| (self.run)(data));
        assert!(
            used <= self.heap,
            "{} used {used} bytes of heap, the limit is {}",
            self.name,
            self.heap
        );
    }
}

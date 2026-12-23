# Microphone processing over a socket

`echo-micd` cancels the Echo's own playback and combines the three microphones into one channel. It is GPL-2.0-only code from echo64, so it runs as a separate program and never inside the agent ([why](audio-dsp-aec.md#licence)). `mic-ipc/` is the client: a Rust library without dependencies, `MIT OR Apache-2.0`, not published. This page is the contract between the two; neither side uses a file of the other.

Both are options for v1.1. No image contains `echo-micd` by default, the agent does not depend on `mic-ipc`, and nothing here has run on an Echo.

## Protocol

One Unix stream socket, on file descriptor 0 of `echo-micd`. The client creates a new pair for every start, so there is no path in the file system to protect. All numbers are little endian. A frame is a header of 24 bytes and a payload:

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | magic `ODMI` |
| 4 | 1 | version, 1 |
| 5 | 1 | type |
| 6 | 2 | reserved, 0 |
| 8 | 4 | payload length in bytes |
| 12 | 8 | sequence number |
| 20 | 4 | CRC-32 (IEEE) of the first 20 bytes of the header and the payload |

| Type | To `echo-micd` | Answer | Payload |
|---|---|---|---|
| 1 `AUDIO_PCM` | yes | `AUDIO_PCM` | request: 1920 frames of 3 microphones, 32-bit signed, 96 kHz, interleaved (23 040 bytes); answer: 320 samples, 16-bit signed, 16 kHz (640 bytes) |
| 2 `REF_PCM` | yes | none | 1920 frames of 2 playback channels, 32-bit signed, 96 kHz, interleaved (15 360 bytes) |
| 3 `MUTE_RESET` | yes | `MUTE_RESET` | none |
| 4 `PING` | yes | `PONG` | none |
| 5 `PONG` | no | | none |

- Every type has exactly one length in each direction. The receiver checks the whole header before it reads a payload, so no length from the socket ever sizes a buffer.
- The first request has sequence number 1, and each further frame, `REF_PCM` included, one more. An answer repeats the number of its request. A new process starts at 1 again.
- One request is under way at a time. `REF_PCM` belongs to the `AUDIO_PCM` that must follow it directly; without it the block is processed without echo cancellation.
- The client's first request is `PING`. It checks the version before any audio is sent.
- Any deviation ends the connection. `echo-micd` exits without an answer; the client kills it. Neither side tries to find the next frame.
- A change to any of this needs a new version number. There is no negotiation: both parts come from the same image.

Example: `PING` with sequence 1 is `4f444d49 01 04 0000 00000000 0100000000000000 be00ba7f`.

## `echo-micd`

It takes no arguments and is started only by the client. It opens no sound device, input device or file, has no configuration and loads no wake word model.

Before it reads anything it checks and restricts itself:
- It refuses to run with user or group 0 (real, effective or saved), with group 0 among the additional groups, or with any capability.
- It closes every descriptor from 3 up and lowers its descriptor limit to 1, so it cannot open a file, device or socket later, and tries that once.
- It cannot gain privileges, writes no core dump and cannot be traced by its own user.
- A request that is not complete and answered 10 s after its first byte ends it. It waits for the first byte without a limit.

| Exit status | Meaning |
|---|---|
| 0 | the client closed the socket |
| 64 | arguments, or no Unix socket on descriptor 0 |
| 65 | invalid frame or order |
| 70 | internal error |
| 74 | socket error |
| 77 | refused: root identity, group or capability |

On `MUTE_RESET` it starts the engine again and wipes its buffers before it answers ([what that proves](audio-dsp-aec.md#mute)).

## Client

```rust
let mut config = Config::new("/usr/bin/echo-micd");
config.identity = Identity::new(760, 760);
let mut client = Client::start(config)?;

client.gate_opened();
match client.process(&mics, Some(&reference), &mut clean) {
    Output::Clean => {}
    Output::Silence => {}
    Output::Bypass => {}
}
client.gate_closed();
```

`process` always fills `clean`: with the answer for `Clean`, with zeros otherwise.

| Result | When | What the caller may do |
|---|---|---|
| `Clean` | the gate is open and the answer was valid and in time | use `clean` |
| `Silence` | the gate is closed, a reset is not confirmed yet, or the client's thread was changing its state at that moment (one block) | send silence; never the raw microphone |
| `Bypass` | the gate is open but there is no working `echo-micd` | use its own single released microphone, or silence |

The gate starts closed. `Bypass` never means that the gate may be ignored: it is about processing, not about permission.

**Mute.** `gate_closed()` wipes the client's buffers, sends `MUTE_RESET` and returns without waiting. A thread of the client waits for the answer. Without a valid one before the deadline it kills and reaps the process, also when the agent never calls the client again. No audio is accepted before the answer or a new process.

`gate_closed()` and `process()` need the same `&mut Client`, so they cannot overlap. If the gate closes on another thread while `process()` runs, the caller must check its gate after `process()` returns, throw the block away if it closed, and then call `gate_closed()`.

**Faults.** A crash, a closed socket, a missed deadline, a wrong version or an invalid frame has the same effect: the socket is closed, the process is killed, the block is `Bypass` with zeros in `clean`, and the thread starts a new process after a delay that doubles from `retry_min` to `retry_max`. There is at most one process, and a dead one is reaped before the next start. Dropping the client ends the process at once, or, during a start or a reset, by the limit of that step at the latest; a client created meanwhile starts a second process. `status()` has the last fault, the last exit status, counters and the process id. Exit status 77 there means a wrong `identity`, which no retry will fix.

| Limit | Default | Covers |
|---|---|---|
| `block_deadline` | 15 ms | one block, from the first byte sent to the last received; blocks arrive every 20 ms |
| `reset_deadline` | 500 ms | from `gate_closed()` to the answer |
| `start_deadline` | 2 s | start and `PING` |
| `retry_min`, `retry_max` | 250 ms, 30 s | delay between starts |

These are first values, not measurements. One block took about 0.7 ms on the build host and about 10 ms in the emulator, which says little about the Echo. Measure the time per block there, with the agent under load, before choosing `block_deadline`. A read or write can end one scheduler tick after the deadline.

**Identity.** With `identity` set, the client starts the program with that user and group and without additional groups, for which the agent must be root. `Identity::new` refuses 0. Without it the program inherits the agent's identity and refuses to run if that is root. The package creates the user `echo-micd` (760). The program gets an empty environment, `/` as its directory, and `/dev/null` for its output.

## Tests

`tools/test-echo-mic-ipc.sh`; `STEPS` and the variables are those of [audio-dsp-aec.md](audio-dsp-aec.md#tests).

| Step | What it proves |
|---|---|
| `separation` | `mic-ipc/` has no dependency, no native code and no name from echo64's headers; no Rust file of the repository refers to the GPL sources; the package is GPL-2.0-only and off by default |
| `reset-host`, `reset-qemu` | after the reset the engine gives bit for bit the output of a new one, whatever is left on the stack, while echo64's own queue reset leaks audible samples |
| `host` | the 31 tests of `mic-ipc` with `echo-micd`, once with address and undefined behaviour sanitizers and once as an optimised build |
| `identity` | as root in a Docker container: the client starts `echo-micd` as 760 without additional groups or capabilities, and without `identity` it refuses |
| `qemu` | the same 31 tests with client and `echo-micd` built for aarch64 |

The 31 tests cover the frame format against bytes computed with Python's `zlib` (5 tests), the client against a peer that breaks each rule at start, during audio and during a reset (15), and the client and raw requests against the real `echo-micd` (11). The last group cancels a synthetic echo while another sound stays, shows that audio from before a reset never reaches an output and does without one, kills the process between blocks, stops it before a block and before a reset, sends 21 invalid requests, leaves requests unfinished, and checks the refusal as root and with capabilities in a user namespace.

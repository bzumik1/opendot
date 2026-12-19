# Updates from Home Assistant (simulated devices only)

Home Assistant starts an update or a rollback and shows its state. A separate controller process decides, using the `Controller` of `bootctl` ([bootctl.md](bootctl.md)). Part of roadmap issue #21.

**Scope of this stage.** Every device is a simulator over regular files. There is no transport to an Echo, no image writer and no UBI backend, and the controller refuses to start without `--simulation`. Nothing here has run on an Echo, and no result below is a hardware test of #21.

## Parts

| Part | What it does |
|---|---|
| `custom_components/opendot_ota/` | Home Assistant integration: per registered device one update entity and the diagnostic sensor "Last request", and three services. It holds no update state of its own, only the reports of requests that did not arrive or whose result is unknown |
| `ota/` (`opendot-ota-controller`) | The controller process: registry, journal of requests, local socket. Attempts, confirmations and blocked builds stay in `bootctl`'s `Controller` and `Ledger` |
| `ota-sim/` (`opendot-ota-sim`) | Test devices: `bootctl`'s transactions, `Confirmer` and model of U-Boot over `FileStore`, with faults |
| `tools/ha-ota-check.sh`, `.py` | The test with real Home Assistant Core |

## Decision: update entity plus services

- **Install** is the standard `update.install` on an `UpdateEntity`, with progress and the optional `version`. The normal update dialog works, and no new concept has to be learnt.
- **Rollback** is a separate service, `opendot_ota.rollback`. Home Assistant has no rollback for update entities. Installing an older version would hide the intent, and a button entity could be pressed by assistants and automations that know nothing of updates.
- **`opendot_ota.allow_retry`** (with `version`) and **`opendot_ota.abandon`** are the operator's decisions that `bootctl` requires after a failed build and for a device that stays silent in a trial.
- There is no auto-update and no confirm or commit action.

The entity offers the registry's version whenever it differs from the running one, so it also shows an update after a rollback. `skip` in the dialog hides it.

## What Home Assistant can choose

A registered device (the entity) and a version listed for it in the controller's registry. Hashes, keys, addresses and paths come from the registry file, which Home Assistant cannot change. The socket path is fixed, `opendot_ota/control.sock` in the configuration directory; the config flow has no fields.

```
opendot-ota-registry 1
build VERSION FIT_SHA256 SYSTEM_BYTES SYSTEM_SHA256
device ID PUBLIC_KEY simulation:/SOCKET OFFER VERSION[,VERSION...]
```

The socket has mode 0600. A request is one line and the answer one line of JSON: `status`, `result R`, `install R DEVICE VERSION`, `rollback R DEVICE`, `abandon R DEVICE JOB`, `allow-retry R DEVICE VERSION`. `R` is a request id of 32 lowercase hexadecimal digits. Repeating a request with the same id never starts it twice; the integration resends with the same id when an answer is lost.

## Approval is not evidence

| Question | Who answers |
|---|---|
| May this start? | The operator's call in Home Assistant. It only opens a request |
| Is the device healthy? | The device (`LocalHealth`), in its own boot |
| Does it answer? | `reachable` in the state. Shown, used for nothing else |
| Did the ordered build boot in the ordered trial? | The device's signed statement, checked by `bootctl`'s `Controller`, which then signs the confirmation |
| Commit | The device's `commit_trial`, only with health and that confirmation |

No request on the socket can confirm or commit. A healthy and reachable trial whose confirmation does not arrive falls back. In the simulator health is a constant of the test build, and the status always says `evidence: simulated`.

## No voice

An install, rollback, retry or abandon is refused unless all of this holds:
- the call carries a user, and Home Assistant finds that user to be an administrator;
- it does not run in a conversation session;
- it does not run inside a script, an automation or a template or intent script. The developer tools run an action as a script with an id `websocket_api.…`, which is allowed;
- the entity is not exposed to Assist, Alexa or Google Assistant. This is a second barrier: an exposed entity refuses everything until it is hidden.

The price is that an automation cannot update a device, even one written by an administrator. A call to the HTTP or WebSocket API with an administrator's long-lived token looks the same as a click and is accepted, so a voice bridge outside Home Assistant that holds such a token is not stopped.

## When the controller does not answer

The update entity is then `unavailable`, as Home Assistant expects of an entity that cannot be reached. A request ends in one of two errors, which are never mixed up:

| Error | Meaning | What the operator does |
|---|---|---|
| `request_not_sent` | The request never left Home Assistant, or the controller answers again and does not know it. Nothing was started | Repeats it when the device is available, if it is still wanted. Nothing is repeated by itself |
| `outcome_unknown` | The request was sent, or accepted, and the controller then stopped answering (30 s after acceptance). It may have been carried out | Does not repeat it. When the controller answers, the integration asks for the result of the same request id |

Both are raised to the caller, shown as a warning in Repairs, and shown by the sensor `Last request` (`ok`, `request_not_sent`, `outcome_unknown`), which stays available while the controller is down. The reports survive a restart of Home Assistant. Those of `request_not_sent` are closed in Repairs or by the next request for the device that the controller answers; there is one per device, for the latest request. Those of `outcome_unknown` disappear when the controller knows the request; when it still does not 10 s after the report, it becomes `request_not_sent`. Looking up a result only reads, so it cannot start a second trial.

**`update.install` on an unavailable entity still reports success.** Home Assistant Core drops unavailable entities from a service call before any code of the integration runs (`homeassistant/helpers/service.py`), writes a line in its log and returns success. The integration does not patch this. It listens for the call and reports the skipped install in Repairs and in the sensor. The services of the integration itself do raise `request_not_sent`, because it resolves their targets first.

The report is made only for a direct call of an administrator. An install from an automation, a script or an assistant is refused anyway ("No voice"), so when Home Assistant skips it, only its log says so.

## States and errors

The attributes show `job`, `job_version`, `job_phase` (`preparing`, `trial`), `rollback_version`, `blocked_versions`, `last_operation`, `last_version`, `last_error`, `reachable`, `reverted`, the slot, the boot reason and whether the running system is committed.

| Situation | Result |
|---|---|
| Second request while one is open, also from another client | `busy`; nothing starts |
| The running version is requested again | `already_running` |
| Trial failed (unhealthy, crash, no confirmation) | `trial_failed`; the device falls back and the build is blocked on all devices (`build_failed`) until `allow_retry` |
| Device silent before the trial | `device_silent` after the preparation limit; the build is not blocked |
| Device silent in the trial | The job stays open without a limit. The device ends it when it returns, or the operator with `abandon`, which counts as a failure |
| Answer lost between any two parts | The same request is asked again; one trial only |
| Controller does not answer | `request_not_sent` or `outcome_unknown`, see above |
| Controller killed or restarted | The entity is unavailable, the journal and ledger resume the same job. A waiting call goes on if the controller is back within 30 s |
| Home Assistant restarted | The job goes on in the controller and is shown again. The waiting call is lost, its result is in `last_error` |
| Request longer than 15 minutes | The call ends with `still_open`, the job goes on |
| Committed build falls back later | `reverted`, and the build is blocked |
| Controller cannot write its state | It stops; after a restart it resumes from the last durable state |

**Rollback** starts a normal trial of the build from before the last successful update, which is still in the other slot, with the same evidence. After a rollback the two swap, so a second rollback returns to the newer build. An install clears the target before it writes, so from that moment, and after a failed install, there is nothing to roll back to. The committed system keeps running.

## Reproduction

Rust checks, no device and no network once the crates are cached:

```
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Test with Home Assistant Core 2026.12.2. The two binaries must be static, because they run inside the Home Assistant image. The image is taken only from the local store, by the ID written in the script, and the container has no network, no capabilities and a read-only root:

```
RUSTFLAGS=-Ctarget-feature=+crt-static cargo build --locked --release \
  --target x86_64-unknown-linux-gnu -p opendot-ota-controller -p opendot-ota-sim
bin=$PWD/target/x86_64-unknown-linux-gnu/release
tools/ha-ota-check.sh $bin/opendot-ota-controller $bin/opendot-ota-sim all
```

The last argument is `checks` (states and errors), `outages` (only the part about a controller that does not answer), `rounds` (the 50 updates) or `all`. Keys and state are created for each run in the container's tmpfs and disappear with it.

By hand, with the binaries above on the `PATH` (a new empty `lab`; `HA` is the configuration directory of a test Home Assistant with the integration copied to `HA/custom_components/`):

```
mkdir -m 700 state lab
mkdir -p "$HA/opendot_ota"
key=$(opendot-ota-controller init state)
opendot-ota-sim create lab "$key" 1.1 one 1.0:good 1.1:good 1.2:unhealthy > state/registry
opendot-ota-sim run lab one 60000 &
opendot-ota-controller serve state "$HA/opendot_ota/control.sock" --simulation
```

Then add the integration "OpenDot OTA" in Home Assistant. Keep the path of `lab` short: the absolute path of a device's socket must stay under 108 bytes, or the device is reported as silent.

## Results

One full run (`all`) on 2026-12-19, on one core at nice 19, with real Home Assistant Core 2026.12.2 (image ID in the script):

- 211 checks passed before the restart of Home Assistant and 19 after it. They cover the refusals above (a user without administrator rights, no user, a conversation session, a script, an automation, an exposed entity), the install button over the WebSocket API, concurrent and repeated requests, lost requests and answers on both links, an unhealthy and a crashing build, a missing confirmation, a silent device, `abandon`, a killed controller, and a restart of Home Assistant with an open job.
- They also cover a controller that does not answer: down before the call, with and without Home Assistant having noticed; gone and back during the call; a request whose answer is lost and one that never arrives; silence after acceptance; a start of Home Assistant without the controller. Each time the error, Repairs and the sensor are compared, and the ledger shows one attempt or none. Nothing starts by itself after a recovery, and a rollback works afterwards.
- The same check fails on the integration as it was in `f51b5de`: `update.install` reports success and nothing is shown, and the integration's own service `abandon` ends without an error.
- 50 updates and 25 rollbacks, all called in Home Assistant, a rollback after every second update: 75 trials, all confirmed and committed, the slots alternating, in 38 s.

These rounds move small files between simulated slots. They say nothing about NAND, U-Boot, Wi-Fi or power cuts, and **do not count towards the hardware tests of #21**.

Home Assistant's own `analytics` and `marketplace` log errors in this container because it has no network. Its warnings about blocking calls come from the test script.

## Remaining limitations

- **No real device.** The transport, the image writer and `/dev/ubi*` are missing (see "Open dependencies" in [bootctl.md](bootctl.md)). `opendot,fit-sha256` from U-Boot is implemented in commit `63a902e` (branch `claude/fit-boot-selection`) but not merged here and not deployed on any device. Without it no real trial can be confirmed, by design. The simulator "installs" a build by writing its identity, so no image is transferred.
- **Enrolment and keys.** The registry is written by hand or by the simulator. There is no pairing, no signed release manifest and no replacement of a key.
- **Recovery.** `confirm_recovery` and `adopt_running` are not reachable from Home Assistant. A device that runs its fallback refuses updates with `device_not_committed`.
- **Place.** The controller must run on the same machine as Home Assistant, as the same user and with a shared configuration directory. It is not packaged as an add-on or a service, and where it finally runs is not decided.
- **Unavailable entity.** `update.install` while the controller is down reports success to its caller, and only Repairs, the sensor and Home Assistant's log say that nothing was sent (see "When the controller does not answer"). A client that looks only at the answer of the call is misled.
- **Controller down when Home Assistant starts.** The integration is not loaded until the controller answers, so the sensor is unavailable too. Repairs and the errors of the services work.
- **Home Assistant killed while it sends.** A request cut off in those seconds leaves no report. The controller still has it if it arrived, and the entity shows the job.
- **Targets.** Home Assistant leaves update entities out of a device or area target, available or not, so such an install does nothing and is not reported. An entity, a label or `all` works.
- **Language.** The texts are only in English.
- **CI** runs the Rust tests but not the Home Assistant test, which needs the image.

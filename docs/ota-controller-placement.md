# Where the OTA controller runs

`opendot-ota-controller serve` is a long-running process. Home Assistant (HA) talks to it only through a Unix socket, `opendot_ota/control.sock` inside the HA config directory (the custom component reads that path). The controller needs three things:

- the `/usr/bin/ssh` client, because it reaches every Echo by running `ssh` with a pinned host key;
- a private state directory (mode 0700) with the controller key, the ledger and journal, the registry, `approved`, `approver.pub` and one `devices/<ID>/{install,control}` directory pair per Echo;
- TCP access to port 22 of each Echo (a LAN address, never published beyond the home network).

## Options

**(a) A small container beside HA Container, sharing the config directory.** The image in `ota/container/` holds the controller binary and `openssh-client` only. It runs read-only, as a numeric non-root user, with no capabilities and `no-new-privileges`. Only two things are mounted: the state volume and the `opendot_ota` subdirectory of the HA config directory (not the whole config, so the controller cannot read HA secrets). Host networking is not needed; the default bridge reaches the LAN. It updates and restarts independently of HA, and a compromise of the controller does not reach HA's files.

**(b) An HA OS add-on.** Same image idea, but HA OS add-ons need a supervisor manifest, mount the config through the supervisor, and are tied to HA OS. It fits users on HA OS only, and it adds a packaging and release path this project does not have.

**(c) A host service.** Simplest to start, but it runs outside any sandbox with the user's SSH client and files, and it needs a unit file, a service account and a path that HA can reach. A host service cannot be tested the same way as an image.

**Recommendation: (a).** It has the smallest mounted surface and the same files work for every HA Container user. Users on HA OS cannot use it without a way to share the socket; for them (b) would be the route, and nobody has built it.

## The socket mode and the user id

`api::bind` creates the socket and sets it to mode 0600, so only its owner can connect, apart from root. The controller therefore does not need to run as the same uid as HA when HA runs as root, as in the official HA container: root passes the permission check (it has `CAP_DAC_OVERRIDE`, which Docker grants by default). Check that HA keeps this capability. If HA runs as another uid, or has dropped `CAP_DAC_OVERRIDE`, set `OPENDOT_OTA_UID` to that uid, rebuild the image and give it ownership of the state volume and of the `opendot_ota` directory. The `opendot_ota` directory must be writable by the controller's uid, because the controller creates the socket there. Do not change only `user:`: OpenSSH refuses to run for a uid without a passwd entry, and every Echo would then read as `device_silent`. As for the directory, with the default uid 10001 that means `chown 10001:10001` on the host directory (or a named volume).

## Starting it

1. Build the release binary and copy it with `ota/container/Containerfile` into one directory; that directory is the build context (`OPENDOT_OTA_CONTEXT`).
2. Fill the state volume as the container user: `init`, then `enrol` for each Echo (it prints the registry line), the registry, `approved` and `approver.pub`. `enrol` writes the public keys to an OUT_DIR you then install on the Echo.
3. `HA_CONFIG=/path/to/ha/config OPENDOT_OTA_CONTEXT=/path/to/context docker compose -f ota/container/compose.yaml up -d`.

Do not stop or update the container while a job is open. A stop during a transfer ends the job with `transfer_unknown`. To withdraw a build that an open job uses, abandon the job first. The controller refuses to start with an open job whose build is missing from the registry or the approval list.

The image was built with rootless Docker and `serve` on an empty registry printed `ready` and created a 0600 socket owned by the container user (2026-12-21). It was not tried against a real Echo or an HA container.

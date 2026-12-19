# Home Assistant HTTPS in the ARM64 image

## Choosing a build

The default agent has no media transport. Set `OPENDOT_AGENT_HTTPS=1` for the optional static agent with `announce-https`. Both build scripts reject values other than 0 and 1, including an explicit empty value. Use separate output directories because the filenames are identical. These examples exclude local settings.

```sh
OPENDOT_LOCAL_DIR=/nonexistent OPENDOT_OUT="$PWD/out-default" tools/build-image.sh
OPENDOT_LOCAL_DIR=/nonexistent OPENDOT_OUT="$PWD/out-https" OPENDOT_AGENT_HTTPS=1 tools/build-image.sh
```

The feature uses Buildroot's target compiler, archiver and sysroot for ring. It provides [software playback](announcements.md). The supervisor passes no playback, microphone or CA options. The API key still controls network exposure. Importing a CA alone enables no service. The Image workflow defaults to the regular build. A manual run can select `agent_https` for a build without image or log artifact uploads. The workflow was checked locally only. Both profiles include [agent notices](agent-notices.md). Keep them with the executable.

## Trust across slots

The system image contains neither the Home Assistant API key nor the CA bundle. Stage 1 reads the optional `opendot/ha-ca.pem` from the same read-only userdata volume in either slot. It accepts a nonempty regular file up to 65,536 bytes. Neither the file nor its immediate directory may be a symlink or writable by group or others. A failed permission check skips the import. The copy has a hard size limit, uses a temporary file and is renamed into the ephemeral overlay at `/etc/opendot/ha-ca.pem` with mode 0600. A missing or rejected bundle does not prevent boot or change the API key.

Use only public PEM CA certificates, up to 16. The shell checks file properties. The agent parses the bundle when explicitly given `--announce-ca` with an HTTPS source. A trusted provisioning process must control the owner and contents of userdata. Stage 1 does not authenticate the owner or bind the CA to the signed image. Both slots see the same provisioned trust, so a system rollback cannot undo a CA change. To withdraw trust, omit the bundle from the next provisioned userdata set and any explicit CA option. The overlay is rebuilt on boot. No on-device provisioning or rotation was tested.

## Local verification at 19ff73b

Buildroot 2026.02.3 rebuilt the agent, stage 1 and bound kernel offline using a populated build tree and vendored crates. These are incremental build sizes. The default agent and SquashFS after switching back matched the baseline at 6162c52 byte for byte. The kernel changed because it contains the new initramfs.

| Bytes | Default | HTTPS |
|---|---:|---:|
| Static ARM64 agent | 584488 | 1390680 |
| SquashFS | 6647808 | 7127040 |
| Kernel Image | 11251720 | 11251720 |
| Signed test FIT | 11295818 | 11295818 |

- The build option test passed 47 checks. The host binding and stage 1 suite passed 650 checks each with umask 022 and 002. ShellCheck 0.11 passed at warning level on the affected scripts. The supervisor and init suites passed 53 and 51. The extracted startup scripts matched the sources in both variants.
- Each kernel accepted its own SquashFS and rejected the opposite variant and the stock-loader policy in the binding checker. Each FIT passed signature verification for all 15 configurations with a disposable RSA-4096 key in tmpfs. The boot limit is 12,697,600 bytes. This exercises packaging and verification only.
- An isolated ARM64 QEMU guest used the extracted stage 1 import functions, applet links, BusyBox and musl with a lab kernel and synthetic files. It accepted 1, 65,535 and 65,536 bytes, refused 65,537, rejected a link and writable file and directory modes, and checked copied bytes and mode. Directory mode 1755 passed and 1777 failed. Removing the find applet prevented import and restoring it allowed import again. The extracted HTTPS agent rejected a noncertificate and reached the address check with a test certificate. This guest did not boot the board kernel or mount UBI.
- The [HA Core HTTPS scenario](assist-https.md) passed 159 checks with the agent extracted from the HTTPS SquashFS under user-mode ARM64 QEMU. The isolated fixture supplied its own CA directly. It covered media, Assist speech, rejection with a different CA and recovery. No blocking-call warnings appeared. The extracted default agent reported ARM64 and refused `--announce-ca`.

No production key, physical device, real audio, home instance, slot write or hardware rollback was involved.

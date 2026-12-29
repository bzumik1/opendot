# Quality of the Home Assistant integrations

The repository has two custom integrations: `opendot_ota` ([updates](ota-home-assistant.md)) and `opendot_boot` ([read-only boot sensor](bootctl.md#home-assistant-boot-sensor)). This page compares them with Home Assistant's [integration quality scale](https://developers.home-assistant.io/docs/core/integration-quality-scale/), says how they are tested, and lists what is open.

**Status.** Both meet every rule from Bronze to Platinum that applies to them, except `brands`, which needs an icon and a logo, and in `opendot_ota` also `test-before-setup`, because a permanent refusal of the controller is not reported at setup. Both are Bronze rules, so strictly neither integration has reached a level yet. This is a self-assessment: Home Assistant gives levels only to integrations in Core, and its own checker, `hassfest`, does not read `quality_scale.yaml` of a custom integration.

The status of each rule is kept in [`opendot_ota/quality_scale.yaml`](../custom_components/opendot_ota/quality_scale.yaml) and [`opendot_boot/quality_scale.yaml`](../custom_components/opendot_boot/quality_scale.yaml). A test compares their rules with a list of the 54 rules of Home Assistant 2026.12.2.

## Checklist

"Exempt" means that the rule does not apply; the reason is under the table or in the file.

| Level | Rules | `opendot_ota` | `opendot_boot` |
|---|---|---|---|
| Bronze | 20 | 15 done, 3 exempt, 2 open | 13 done, 6 exempt, 1 open |
| Silver | 10 | 8 done, 2 exempt | 7 done, 3 exempt |
| Gold | 21 | 18 done, 3 exempt | 15 done, 6 exempt |
| Platinum | 3 | 1 done, 2 exempt | 1 done, 2 exempt |

### Bronze

| Rule | `opendot_ota` | `opendot_boot` |
|---|---|---|
| `action-setup` | done | exempt |
| `appropriate-polling` | done | done |
| `brands` | **open** | **open** |
| `common-modules` | done | done |
| `config-flow` | done | done |
| `config-flow-test-coverage` | done | done |
| `dependency-transparency` | exempt | exempt |
| `docs-actions` | done | exempt |
| `docs-conditions` | exempt | exempt |
| `docs-high-level-description` | done | done |
| `docs-installation-instructions` | done | done |
| `docs-removal-instructions` | done | done |
| `docs-triggers` | exempt | exempt |
| `entity-event-setup` | done | exempt |
| `entity-unique-id` | done | done |
| `has-entity-name` | done | done |
| `runtime-data` | done | done |
| `test-before-configure` | done | done |
| `test-before-setup` | **open** | done |
| `unique-config-entry` | done | done |

### Silver

| Rule | `opendot_ota` | `opendot_boot` |
|---|---|---|
| `action-exceptions` | done | exempt |
| `config-entry-unloading` | done | done |
| `docs-configuration-parameters` | exempt | exempt |
| `docs-installation-parameters` | done | done |
| `entity-unavailable` | done | done |
| `integration-owner` | done | done |
| `log-when-unavailable` | done | done |
| `parallel-updates` | done | done |
| `reauthentication-flow` | exempt | exempt |
| `test-coverage` | done | done |

### Gold

| Rule | `opendot_ota` | `opendot_boot` |
|---|---|---|
| `devices` | done | done |
| `diagnostics` | done | done |
| `discovery` | exempt | exempt |
| `discovery-update-info` | exempt | exempt |
| `docs-data-update` | done | done |
| `docs-examples` | done | done |
| `docs-known-limitations` | done | done |
| `docs-supported-devices` | done | done |
| `docs-supported-functions` | done | done |
| `docs-troubleshooting` | done | done |
| `docs-use-cases` | done | done |
| `dynamic-devices` | done | exempt |
| `entity-category` | done | done |
| `entity-device-class` | done | done |
| `entity-disabled-by-default` | exempt | exempt |
| `entity-translations` | done | done |
| `exception-translations` | done | done |
| `icon-translations` | done | done |
| `reconfiguration-flow` | done | done |
| `repair-issues` | done | exempt |
| `stale-devices` | done | exempt |

### Platinum

| Rule | `opendot_ota` | `opendot_boot` |
|---|---|---|
| `async-dependency` | exempt | exempt |
| `inject-websession` | exempt | exempt |
| `strict-typing` | done | done |

Reasons that are not obvious:

- **`reauthentication-flow`.** The OTA controller has no login; its socket has mode 0600, so the user it runs as is the access control. In the boot sensor the pinned public key is the identity of the device, not a credential that can expire.
- **`test-before-setup`.** `opendot_ota` loads also while its controller does not answer. A failed setup is retried by Home Assistant with a growing pause of up to 10 minutes, so the entities stayed away long after the controller was back. Loaded, the integration asks every 10 seconds, shows the known entities as unavailable meanwhile and writes one line to the log. The integration page shows no error. If polling is switched off for the entry, a failed setup is still retried by Home Assistant. The rule allows this for a temporary failure. No controller in the history of the repository answers the status request with a permanent refusal, so none is told apart and reported at setup, and a refusal is polled past like an outage. The rule stays open.
- **`discovery`.** The OTA controller listens on a fixed path. The boot sensor must not accept a device by itself: the operator pins its key independently of the connection.
- **`entity-disabled-by-default`.** The sensor "Last request" tells that a request got lost, so it must not be hidden.

## Open items

- **Brand images.** An icon and a logo have to be drawn and approved. Home Assistant reads them from `brand/icon.png` and `brand/logo.png` inside the directory of a custom integration. The HACS check asks for the icon as well. After that, set `brands` to `done` in both files.
- **HACS for `opendot_ota`.** See below.
- **Own versions of upstream checks.** The tests check the manifests, `hacs.json` and the translations offline. The original `hassfest` and the HACS validation were run by hand ([results](#results)) and are not part of CI.

## HACS

`hacs.json` describes the repository. HACS installs exactly one integration from a repository: the first directory in `custom_components/`, which is `opendot_boot`. `opendot_ota` is copied by hand. To offer it through HACS as well, either move it to a repository of its own or merge both integrations into one. This is a decision for a release, not for this page. HACS also needs a public repository with a description, topics and issues enabled, and offers versions only from GitHub releases.

## Running the checks

```sh
tools/ha-quality-check.sh install
tools/ha-quality-check.sh check
python3 -IB tools/ota_client_test.py
```

`install` downloads the packages pinned in `tests/requirements.txt` into the ignored `out/ha-test-deps` (`HA_TEST_DEPS` changes the place). It accepts only versions at least three days old and only ready-made wheels, and it refuses a directory that already exists; delete it to install again. `check` runs without a network and with the repository mounted read-only, in the Home Assistant image that `tools/ha-ota-check.sh` uses: `ruff check`, `ruff format --check`, `mypy --strict` and `pytest` with line and branch coverage, which must be at least 95 %. Arguments after `check` go to `pytest`; for a part of the suite add `--no-cov`. [`ha-quality.yml`](../.github/workflows/ha-quality.yml) runs the same commands in CI.

The tests use the real Core of that image and fake only the other end of the Unix socket. `tools/ha-ota-check.sh` remains the check against the real controller and simulators.

## Notes for a change of Home Assistant

- **Version.** The image is pinned by digest in `tools/ha-ota-check.sh` and `tools/ha-quality-check.sh`, and as a version in the latter, in `hacs.json` and in `tests/requirements.txt`. Change them together; a test compares them.
- **Imports.** The integrations import nothing whose name starts with an underscore. `opendot_ota/services.py` reads two public names that Home Assistant does not describe for integrations: `helpers.chat_session.current_session` and `helpers.script.script_stack_cv`. They are the only way to tell that an action was called by a conversation, a script or an automation ([No voice](ota-home-assistant.md#no-voice)). If they disappear, the import fails and the integration does not load, so nothing is let through. The tests cover both refusals.
- **Python.** `ruff` targets 3.13, not the 3.14 of the image. With 3.14 it rewrites `except (A, B):` to a form that Python 3.12 on the CI host cannot read, and `tools/ota_client_test.py` runs there.
- **Translations.** A custom integration has only `translations/en.json`; `strings.json` is the source file of Core and is not read here. The release summary comes from `entity.update.release_notes_messages` in that file.

## Results

Run on 23 December 2026, with the U-Boot update entity of [Updating U-Boot over Wi-Fi](uboot-wifi-ota.md) merged, with Home Assistant 2026.12.2. Everything but `tools/ota_client_test.py` ran in containers without a network.

| Check | Result |
|---|---|
| `ruff check`, `ruff format --check` | clean |
| `mypy --strict` | 0 errors in 17 files |
| `pytest` | 750 passed; 100 % of 1018 statements and 224 branches |
| `tools/ota_client_test.py` | 36 passed |
| `hassfest` of Core 2026.12.2, by hand on 22 December, before the merge | 2 integrations, 0 invalid |
| HACS schemas, by hand on 22 December | `hacs.json` and both manifests accepted |
| `tools/ha-ota-check.sh … all` | passed: 447 checks in the main scenario, and 66 (`boot`), 56 (`fallback`) and 49 (`guard`) before it |

The Core check runs the real controller with simulated devices. It says nothing about an Echo. On a very busy host it can fail, because the integration reports `outcome_unknown` after 30 s without an answer from the controller; one run failed like this while the disks were overloaded, and the same scenario passed twice on a calm host.

The workflow has not run on GitHub yet.

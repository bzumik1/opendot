# Repository checks

`tools/check-repo.py` checks the rules of [CLAUDE.md](../CLAUDE.md) that a script can check. It needs only Git and Python 3, reads the tracked and the new untracked files, opens no network connection and changes nothing.

```sh
python3 -IB tools/check-repo.py
python3 -IB tools/check-repo.py --shell
python3 -IB tools/check-repo.py --shell --rust
python3 -IB tools/test-check-repo.py
```

Run the first command before every commit. It takes a few seconds, prints one line per problem and exits with 1 when there is one. For a private value it prints the file, the line and the kind, never the value itself, so its output can go into a public log. The workflow [hygiene.yml](../.github/workflows/hygiene.yml) runs the tests and the `--shell` form on every pull request and on `main`.

## What it checks

| Check | Rule |
|---|---|
| Files | No binary content, non-UTF-8 text, CRLF, symbolic link, merge marker, file over 1 MiB, or file type of an image, archive, key, model or recording |
| `.gitignore` | Backups, `local/`, `out/`, images, dumps and keys stay ignored |
| Private values | No private key, access token, MAC address, private IPv4 address, Echo serial number or home directory path |
| Links | Every relative link and heading anchor in Markdown exists |
| Comments | No comment in Rust, C, device tree, Python, shell, YAML, TOML and Buildroot files |
| Licences | Every SPDX identifier in a file and every `license` in a `Cargo.toml` has its text in [LICENSES/](../LICENSES) |
| Workflows | Every action is pinned to a commit, every runner image to a version, and `permissions` and `concurrency` are set |
| `--shell` | `sh -n` or `bash -n`, BusyBox `ash -n` when BusyBox is installed, and `shellcheck -S warning` |
| `--rust` | `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` in the root workspace and `tools/micprobe` |

`--rust` is left out of the workflow, because `ci.yml` and `micprobe.yml` already run those commands.

Allowed on purpose:

- MAC addresses `aa:bb:cc:dd:ee:ff`, `00:11:22:33:44:55` and `:66`, all zeros, all ones, `01:00:00:00:00:01` and everything under `02:00:00`. Use `02:00:00:…` in new tests.
- The network addresses `10.0.0.0`, `172.16.0.0`, `192.168.0.0` and `100.64.0.0`. Use `192.0.2.0/24`, `198.51.100.0/24` or `203.0.113.0/24` in new tests and examples.
- SPDX lines, shebangs, `shellcheck` directives, `# CONFIG_… is not set`, and `#` lines inside a heredoc.
- Comments and links in `buildroot/board/cannoli/echo64/`, which is echo64's own code, and comments in patches.

The check cannot see a Wi-Fi name or password, a person's name, a public address or a claim that is wrong. Read the diff for those.

## Known shellcheck warnings

[tools/check-repo-shellcheck.txt](../tools/check-repo-shellcheck.txt) lists the accepted warnings as `path code`. An entry that no longer applies is not an error, so removing a warning needs no second change; delete the entry when you see it. Do not add an entry for a new script: fix the script.

| Entries | Why they are accepted |
|---|---|
| `SC2154` in `bootctl-ubi/lab/` | The variables come from the sourced `net-out.sh` |
| `SC2034` in `tools/test-agent-*.sh` and `tools/stage1-qemu/lib.sh` | The variables are used by `eval` or by the script that sources the file |
| `SC2128` in `tools/amp-probe/check-workqueue-test.sh` | False positive |
| `SC3013` in `buildroot/board/cannoli/post-image.sh` | Only shellcheck 0.9 reports it; BusyBox and dash have the operator |
| `SC2337` in `tools/micprobe/uml/run.sh` | The [recorded result](../tools/micprobe/uml/README.md) covers a hash of this script; change it with the next recorded run |
| The rest | Open. [opensource-audit.md](opensource-audit.md#shell-and-python) describes the ones that matter |

## Workflow rules

- `permissions: contents: read` at the top, `persist-credentials: false` on every checkout, a timeout on every job. No workflow reads a secret.
- `push` runs on `main` only. A branch is checked through its pull request, or by hand with `workflow_dispatch`.
- A new push to a pull request cancels the run it replaces. Runs on `main` are never cancelled.
- Actions are pinned to a commit, because a tag can be moved. To update one, read its release notes, take the commit with `git ls-remote --tags https://github.com/actions/checkout`, change every workflow and this table together.

| Action | Commit | Release |
|---|---|---|
| `actions/checkout` | `d23441a48e516b6c34aea4fa41551a30e30af803` | v6.1.0 |
| `actions/setup-python` | `ece7cb06caefa5fff74198d8649806c4678c61a1` | v6.3.0 |
| `actions/cache` | `0057852bfaa89a56745cba8c7296529d2fc39830` | v4.3.0 |
| `actions/upload-artifact` | `cf430e030ddbb5b0abf93d22962f4752f3646cd9` | v7.0.2 |

[actionlint](https://github.com/rhysd/actionlint) 1.7.12 does not know the `ubuntu-26.04` image yet: run it with `-ignore 'label "ubuntu-26.04" is unknown'`.

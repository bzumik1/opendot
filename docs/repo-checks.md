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
| Private values | No private key (PEM, OpenSSH, PGP, or 32 bytes in Base64), access token, MAC address, private IPv4 or local IPv6 address, Echo serial number or home directory path |
| Links | Every relative link and heading anchor in Markdown exists |
| Comments | No comment in Rust, C, device tree, Python, shell, YAML, TOML and Buildroot files, and no docstring in Python |
| Licences | Every SPDX identifier in a file and every `license` in a `Cargo.toml` has its text in [LICENSES/](../LICENSES); every package has a `license`; [REUSE.toml](../REUSE.toml) parses, has a default and names only paths that exist |
| Actions | Every action is pinned to a commit, and the table [below](#workflow-rules) lists exactly the actions and commits in use |
| Workflows | Runner images have a version; the only permission is `contents: read`; `concurrency` and a timeout on every job; no `pull_request_target`, `workflow_run` or secret; `persist-credentials: false` on every checkout |
| Rust in CI | Every job that uses `cargo` or `rustup` selects the version of `buildroot/Containerfile` with `rustup default` |
| Uploads | Only paths that end in `.log`, `.config`, `.manifest` or `SHA256SUMS`: a binary in a public artifact would be a [distribution](licensing.md#before-publishing-an-image) |
| `--shell` | `sh -n` or `bash -n`, BusyBox `ash -n` when BusyBox is installed, and `shellcheck -S warning` |
| `--rust` | `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` in the root workspace, `tools/accel`, `tools/micprobe` and `tools/room-temp` |

`--rust` is left out of the workflow, because `ci.yml`, `micprobe.yml` and `sensor-tools.yml` already run those commands.

Allowed on purpose:

- MAC addresses `aa:bb:cc:dd:ee:ff`, `00:11:22:33:44:55` and `:66`, all zeros, all ones, `01:00:00:00:00:01` and everything under `02:00:00`. Use `02:00:00:…` in new tests.
- The network addresses `10.0.0.0`, `172.16.0.0`, `192.168.0.0` and `100.64.0.0`. Use `192.0.2.0/24`, `198.51.100.0/24` or `203.0.113.0/24` in new tests and examples.
- A short list of invented private addresses, only in the files about `--media-source`, which accepts nothing but private addresses. The list is `MEDIA_SOURCE_EXAMPLES` in the script.
- 32-byte keys in Base64 whose bytes are all below 32, such as the counting key of the ESPHome examples. Make a new test key at run time instead.
- SPDX lines, shebangs, `shellcheck` directives, `# CONFIG_… is not set`, and `#` lines inside a heredoc.
- Comments and links in `buildroot/board/cannoli/echo64/`, which is echo64's own code, and comments in patches.

The check cannot see a Wi-Fi name or password, a person's name, a public address or a claim that is wrong. It reads line by line with simple patterns, so these also pass:

- a `#` comment behind code in shell, YAML, TOML and Buildroot files, and any comment in `.S`, `.its`, `.ld` and `.conf` files
- a MAC address without separators, and a key split over several lines or in hexadecimal
- a small binary file that is valid UTF-8 and has an unknown suffix
- a Markdown link in reference style, and a link in echo64's files
- a runner image from a matrix or an expression, and a container image without a digest
- an upload path that comes from an expression and ends like an allowed one

Read the diff for those.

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
- `image.yml` runs on pull requests and by hand only, so there is no image build of `main` itself. Workflows with a path filter must not be required checks: a pull request that does not touch their paths would wait for them forever. Read their result by hand.
- Rust is pinned in the workflows only. There is no `rust-toolchain.toml`, because it would also reach the image's build container.
- No workflow uploads a kernel, an image, a boot loader or an agent.
- A new push to a pull request cancels the run it replaces. Runs on `main` are never cancelled.
- Actions are pinned to a commit, because a tag can be moved. To update one, read its release notes, take the commit with `git ls-remote --tags https://github.com/actions/checkout`, change every workflow and this table together. [Dependabot](../.github/dependabot.yml) proposes updates once a month in one pull request; it does not know this table, so its pull request fails the check until somebody adds the new commits here.

| Action | Commit | Release |
|---|---|---|
| `actions/checkout` | `d23441a48e516b6c34aea4fa41551a30e30af803` | v6.1.0 |
| `actions/setup-node` | `249970729cb0ef3589644e2896645e5dc5ba9c38` | v6.5.0 |
| `actions/setup-python` | `ece7cb06caefa5fff74198d8649806c4678c61a1` | v6.3.0 |
| `actions/cache` | `0057852bfaa89a56745cba8c7296529d2fc39830` | v4.3.0 |
| `actions/upload-artifact` | `cf430e030ddbb5b0abf93d22962f4752f3646cd9` | v7.0.2 |

[actionlint](https://github.com/rhysd/actionlint) 1.7.12 does not know the `ubuntu-26.04` image yet: run it with `-ignore 'label "ubuntu-26.04" is unknown'`.

## Protecting `main`

The checks enforce nothing until GitHub requires them. Only the owner can set this, under Settings → Rules → Rulesets, one ruleset for the default branch:

| Setting | Value |
|---|---|
| Bypass list | empty, so it also binds the owner's account, which the agents use |
| Restrict deletions, block force pushes | on |
| Require a pull request | on, with 0 approvals: one person cannot approve their own |
| Required checks | exactly `Repository hygiene` and `CI result` |
| Require branches to be up to date | off |

`CI result` is the last job of [ci.yml](../.github/workflows/ci.yml). It runs always and passes only when every other job of that workflow succeeded, so a new job goes into its `needs` list and the ruleset stays the same. Turn the ruleset on after both checks have passed once on `main`. "Require actions to be pinned to a full-length commit SHA" is a separate setting under Actions → General; turn it on when no open branch has an unpinned action. For [SECURITY.md](../SECURITY.md#reporting-a-problem), turn on Settings → Code security → Private vulnerability reporting.

## What must not be pushed

T3 Code keeps its checkpoints as `refs/t3/*` in the local repository. They contain files that were never committed. Push single branches by name; never use `git push --mirror` or push `refs/t3/*`.

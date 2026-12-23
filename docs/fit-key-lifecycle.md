# FIT key lifecycle: proposed release policy

This **proposal** covers handling of the FIT signing key for the production checklist (#21). It has no commands, records no evidence and grants no operational authority. Items [6](release-readiness.md#6-fit-required-conf-and-private-key-handling) and [8](release-readiness.md#8-safe-u-boot-updates) of the release evidence checklist stay open. Other keys appear only where they affect FIT handling; their protection is decided separately ([section 8](#8-open-decisions)).

## 1. Current state

- No production key existed on 18 December 2026 ([status](fit-signatures.md)) and none has been recorded since, so whether one exists now is unknown. No fingerprint or custody evidence is recorded ([keys](fit-signatures.md#4-keys)).
- A production loader would trust exactly one FIT key (RSA-4096, `required = "conf"`) and has no revocation ([deployment](fit-signatures.md#5-deployment-is-out-of-scope)). None is deployed: no Echo has run a signed U-Boot or FIT. The development loader has no key and boots any FIT whose hashes match; it is never a substitute.
- Once a production loader runs, older valid images signed with that key can still satisfy its signature policy, because no revocation or FIT version floor is documented. That does not guarantee that every signed image boots: slot policy, system binding and the other checks can still refuse it. A lost key blocks signing; a compromised one stays trusted.
- Planned, not evidenced: an encrypted key outside repositories, an offline copy, a paper passphrase, and signing after the owner compares the SHA-256 of CI's unsigned FIT and system ([release flow](fit-signatures.md#33-release-flow)).
- The approver key cannot be replaced or revoked on a device ([limitations](ota-home-assistant.md#remaining-limitations)). BL2's choice between loader copies (Q5) and which seal or signature it checks (Q2b) are open ([open questions](mainline-uboot.md#8-open-questions), [offline model](recovery-limits.md#loader-update-interruptions)).
- The owner disconnected the bench's USB wiring on 19 December 2026, so no USB recovery path exists ([bench access](recovery-limits.md#current-bench-access)).

## 2. Roles and separation

Six separate roles: FIT signing key; [approver key](ota-home-assistant.md#a-new-build-for-a-device-that-is-set-up); [controller key](bootctl.md#remote-confirmation); device trial statement key; [read-only observation key](bootctl.md#provisioning-an-observation-key-for-one-session); SSH transport identity. A signature in one role is no evidence for another ([approval is not evidence](ota-home-assistant.md#approval-is-not-evidence)).

- Each role needs its own material, custody record and fingerprint entry; approver and controller must differ. This page sets policy for the FIT key only. Passphrases and custody records of the other five are decided separately, and on-device keys are not assumed passphrase-protected or on separate hosts.
- A compromise is not assumed to stay in one role; shared custody (host, medium, passphrase) can expose several.
- **Root on a unit.** The development USB console grants root without a password, and writable unsigned `userdata` can change SSH authorization ([migration notes](recovery-limits.md#before-any-migration)). A root holder can change that unit's pinned approver key, put back an older signed list and add SSH keys ([limitations](ota-home-assistant.md#remaining-limitations)). A unit's approver pin, approved list or authorized keys is therefore no evidence of who may approve builds, and approver custody protects only units whose files stay out of reach. A pinned SSH host key identifies a host; it says nothing about who holds its root credentials or authorized keys.

## 3. Public fingerprint record

- The fingerprint in [FIT signatures](fit-signatures.md#4-keys) is a published reference, not an independent source, and none is recorded yet. An independent trusted copy is required outside the repository, CI, package, certificate location and signing machine.
- Public documents carry only the public FIT fingerprint, no device identifiers. The owner enters it only after comparing it with the tool's output on the custodian's side, never from the artifact it verifies.
- Status changes are appended; entries are never edited or removed.
- Both records are compared before every signing and approval ([section 4](#4-custody-and-approvals)). A mismatch halts releases ([section 6](#6-suspected-compromise)).

## 4. Custody and approvals

**Custody**

- An unrehearsed backup is not yet trusted. It counts after the owner restores it on a machine without an original copy and shows it decrypts, matches its certificate and recorded fingerprint, and leaves no decrypted key on disk.
- Key and passphrase never share a medium or location. Two rehearsed encrypted copies in two locations; none on GitHub, CI, unit backups or logs.
- The proposal forbids `PASS_FILE` for release keys, at creation and at signing. The owner types the passphrase at the tool's prompt, and neither passphrase nor decrypted key goes to a file, argument, environment or log ([decrypted key](fit-signatures.md#32-the-decrypted-key)). `tools/sign-fit.sh`, `tools/fit-key.sh` and `tools/make-ota-package.sh` ask when `PASS_FILE` is not set; the last one hands the typed passphrase to its container through a pipe, so the Docker daemon carries it. `tools/test-make-ota-package.sh` types it on a pseudo-terminal with a throwaway key. The prompt was not tried in the intended signing environment.
- Swap and hibernation of the signing machine, and the swap, memory dumps and snapshots of any virtual-machine host under a container, are unresolved ([decrypted key](fit-signatures.md#32-the-decrypted-key)). This proposal approves no signing environment.
- The approver key is not proposed for release while its tool takes only an unencrypted file.

**Release steps.** Written owner approval precedes each key creation, custody change, signing, approval list, replacement step and unit operation ([before any migration](recovery-limits.md#before-any-migration)). The two comparisons below are separate.

1. **Before signing.** The owner compares the SHA-256 of CI's unsigned FIT and system with the files to be signed, and compares the certificate with both fingerprint records ([release flow](fit-signatures.md#33-release-flow)). The signature says who released an image, not what CI built.
2. **Approval list.** A separate step by the holder of the approver key ([sequence](ota-home-assistant.md#before-a-build-is-approved), [list](ota-home-assistant.md#a-new-build-for-a-device-that-is-set-up)). Before it, the operator compares the expected SHA-256 of the signed FIT (which differs from the unsigned one) from the signing step and of the system from the CI run with the files that are the actual inputs to `tools/approve-package.sh`. The tool computes the hashes itself and takes none as input. Its inputs include the package directory, the certificate and the approver key, plus, from records outside the package, the trusted modulus SHA-256, the expected approver public key that devices have pinned, and the sequence. The tool cannot check that the sequence is next or that no build still in use is missing; the operator does.
3. **Unit operations.** Loader writes and unit operations are outside this page; the `anti-rollback-version` stays 2.

## 5. Lost keys and copies

- **Unrehearsed backup:** not lost, not trusted. Stop signing and rehearse it; a failed rehearsal invalidates that copy only. Normal signing resumes only once two rehearsed copies exist.
- **Medium lost or unaccounted for, even if a rehearsed copy remains:** always a [suspected compromise](#6-suspected-compromise); no written exception exists. Signing stays halted until section 6 ends the halt.
- **Copy accounted for but failing rehearsal:** an unusable copy, not a lost medium; the failure invalidates that copy only. Stop signing. Normal signing resumes only once two rehearsed copies in two locations exist again ([section 4](#4-custody-and-approvals)).
- **No usable copy:** nothing new can be signed; existing signatures still verify. Other roles' keys are unaffected by FIT key loss alone, but verify custody records. Only [replacement](#7-replacement) helps; it is blocked.

## 6. Suspected compromise

Triggers include possible exposure of a key, copy or passphrase, a lost or unaccounted-for medium, a fingerprint mismatch or an unexplained signature. Anyone who suspects it halts all releases immediately, without waiting for the owner, and informs them; only the owner ends the halt, in writing.

- **Halt:** no signing, approval list, publication or push to a unit. Key copies stay in sealed custody, untouched.
- **Sealed custody is not investigation.** Opening or restoring a copy, including a rehearsal, needs the owner's written authorization for that action, on a machine without an original copy. It does not end the halt.
- **Scope:** the suspect key, every role sharing custody with it, and every unit that trusts it, whatever delivery records show or local pins and lists claim ([section 2](#2-roles-and-separation)). Artifacts since the earliest possible exposure are marked untrusted and kept.
- **No revocation:** retiring the FIT or approver key revokes nothing; none is claimed for the controller, statement or SSH keys. Only the observation key has a documented retire-and-enrol procedure.
- **Verified false alarm:** evidence recorded, checks of [section 3](#3-public-fingerprint-record) and [4](#4-custody-and-approvals) pass, an owner-authorized rehearsal repeated, risk accepted in writing. Releases may resume on written approval.
- **Confirmed or not excludable:** no release is signed during the incident, and no suspect trust (the compromised key, its copies or anything its exposed custody could influence) is used to authorize or carry out recovery. Releases stay halted until a replacement completes; that replacement is blocked today ([section 7](#7-replacement)), and nothing here implies one can be deployed. A replacement must not be signed, approved or recorded using the compromised key or anything its exposed custody could influence.

## 7. Replacement

**Blocked:** no replacement, planned or emergency, may start ([deployment](fit-signatures.md#5-deployment-is-out-of-scope)), and the signature policy is never relaxed. The requirements below cover the FIT key only. Replacing the approver key or any other service key is a separate problem with no design.

- **Never a development loader or any loader without the FIT key.** With no key to check against, it boots any FIT whose hashes match, so using one even briefly drops the signature policy. Accepting any FIT follows from having no FIT key, not from the loader image being unsigned; whether the loader image is signed is a separate, open question (Q2b).
- **Planned transition,** where the old key stays acceptable: a loader holding both keys is only an idea in [deployment](fit-signatures.md#5-deployment-is-out-of-scope), unreviewed. Replacing the single key by itself would invalidate the FITs in both slots at once.
- **Compromise,** where old trust is unacceptable: a loader that still trusts the old key keeps trusting the exposed one, so the design must end that trust. How the new loader is delivered must not depend on anything the old key or its custody could influence. No such design exists.

Before a replacement may begin (none met today):
1. Q5 and Q2b answered with evidence, and a reviewed loader update design covering every offline counterexample.
2. Independently trusted recovery proven on hardware, including when neither slot verifies. USB recovery retested after every loader change; the bench has had no USB wiring since 19 December.
3. Safe rollback proven for both loader copies and both slots, in either order, at every interruption.
4. Written per-unit owner approval and a reviewed approver plan.

Before releases resume after a replacement (dated evidence, no secrets):
- New key fingerprint in the published record and the independently trusted record, copies rehearsed.
- Each FIT matches its slot's system; unsigned FIT and system hashes match CI.
- Hardware evidence that both slots boot trusted images, the incident record, and the owner's written approval.

## 8. Open decisions

- Independent copy location and comparer, custodians, rehearsal interval, signing environment (including swap and virtual-machine host), and whether one person may both sign FITs and approve builds.
- Passphrases, custody records and protection of each service key (approver, controller, statement, observation, SSH), each decided separately; no tool changes here.

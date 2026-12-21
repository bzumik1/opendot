# Host-only boot series check

Run `cargo test --locked --offline -p opendot-bootctl --test boot_series` on an isolated Linux host. The integration test uses disposable in-memory keys and channels, the production observation challenge and signature verifier, and an in-process lab signer. It opens no device endpoint, controls no power and requires no hardware, credentials or elevated privileges. There is no shipping target or live adapter.

The checker consumes one complete session. Pin the device verification key independently before the baseline. A trusted external witness must supply every event in order on one monotonic clock, including any earlier failure, reset, retry or timeout as Failed. Stamp reports on receipt. Never filter attempts or restart the checker to salvage a suffix. The source must forward each challenge once, without retry, and supply exactly one signed response. The checker requires the following sequence.

1. Supply report 0 for the fresh baseline challenge.
2. For each index 1 through 20, supply Off and On carrying that index, then the response for that index to the newly issued challenge. The minimum witnessed off interval is ten seconds, following [T9](mainline-uboot.md). Every timestamp must increase. This harness allows 120 seconds per event and bounds the challenge exchange by the same limit.
3. Send End, then close the stream. Any extra event or incomplete stream fails the session.

Success means only that the signed observations and witness sequence are consistent. The checker compares the complete parsed record and FIT and system identities, and requires a distinct boot ID at every step. The device signature does not authenticate the external witness, prove power removal or rule out omitted events. A faulty or dishonest source can hide failures. Only aggregate test outcomes are reported. Do not retain or print inputs.

The fixture uses synthetic witness times. It provides no physical evidence for #21. Any future live work needs separate authorization for the specific test unit, observation access and independently witnessed power operations. This test grants none.

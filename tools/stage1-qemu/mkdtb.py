import argparse
import re

REASONS = ("none", "normal", "trial", "trial-failed", "trial-load-failed", "fallback")

FLASH_NODE = """\tflash@4000000 {
\t\tbank-width = <0x04>;
\t\treg = <0x00 0x4000000 0x00 0x4000000>;
\t\tcompatible = "cfi-flash";
\t\t#address-cells = <0x01>;
\t\t#size-cells = <0x01>;

\t\tpartitions {
\t\t\tcompatible = "fixed-partitions";
\t\t\t#address-cells = <0x01>;
\t\t\t#size-cells = <0x01>;

\t\t\tpartition@0 {
\t\t\t\tlabel = "reserve_0";
\t\t\t\treg = <0x00 0x340000>;
\t\t\t\tread-only;
\t\t\t};

\t\t\tpartition@340000 {
\t\t\t\tlabel = "ubi0";
\t\t\t\treg = <0x340000 0x3cc0000>;
%s\t\t\t};
\t\t};
\t};
"""


def patch(text, slot, trial, reason, ubi_rw):
    flash = FLASH_NODE % ("" if ubi_rw else "\t\t\t\tread-only;\n")
    text, count = re.subn(r"\tflash@0 \{.*?\n\t\};\n", lambda _: flash, text, count=1, flags=re.S)
    if count != 1:
        raise SystemExit("mkdtb: flash node not found in the base device tree")
    if slot != "none" or reason != "none":
        chosen = ""
        if slot != "none":
            chosen += f'\t\topendot,slot = "{slot}";\n\t\topendot,trial = <0x{int(trial):02x}>;\n'
        if reason != "none":
            chosen += f'\t\topendot,boot-reason = "{reason}";\n'
        text, count = re.subn(r"(\tchosen \{\n)", lambda match: match.group(1) + chosen, text, count=1)
        if count != 1:
            raise SystemExit("mkdtb: chosen node not found in the base device tree")
    return text


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("base")
    parser.add_argument("slot", choices=("a", "b", "none"))
    parser.add_argument("trial", choices=("0", "1"))
    parser.add_argument("reason", choices=REASONS)
    parser.add_argument("out")
    parser.add_argument("--ubi-rw", action="store_true")
    args = parser.parse_args()
    with open(args.base) as handle:
        text = handle.read()
    with open(args.out, "w") as handle:
        handle.write(patch(text, args.slot, args.trial, args.reason, args.ubi_rw))


if __name__ == "__main__":
    main()

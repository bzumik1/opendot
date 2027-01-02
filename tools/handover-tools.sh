TOOLS_COMMIT=f7c120681478f2a81e6c095506c5a3aa771b9096
FIT_IMAGE=sha256:03a8af9bcbe26a4166b0777768bc81da1ab9b64d069d4abee28f33c1788837e2
UBOOT_SUMS="3387ed8d3411b5a37c16f56e100ce75c80ba2022f6df8b1279828bd6d2b34dd6  fit_check_sign
764af1c6f34bc55b90b71a10ba9fe5da1840225bf729d90c75a2e38416af9785  fdt_add_pubkey
6be2b4e5dfda5a8b943ace45ac36153a6b8f1c7dd3d00ee0862ad7afad07529a  mkimage"

fail() {
	echo "${0##*/}: $*" >&2
	exit 1
}

hex40() {
	case $1 in
	*[!0-9a-f]*) return 1 ;;
	esac
	[ ${#1} -eq 40 ]
}

if [ -n "${OPENDOT_TOOLS_COMMIT+x}" ]; then
	hex40 "$OPENDOT_TOOLS_COMMIT" || fail "OPENDOT_TOOLS_COMMIT is not 40 lower-case hex digits"
	TOOLS_COMMIT=$OPENDOT_TOOLS_COMMIT
	echo "${0##*/}: OPENDOT_TOOLS_COMMIT replaces the pinned tools commit with $TOOLS_COMMIT" >&2
fi

handover_tools() {
	mkdir -p "$3/uboot"
	git -C "$1" archive --format=tar "$TOOLS_COMMIT" \
		tools/check-cannoli-fit.sh tools/check-system-binding.py tools/fit-key.sh \
		tools/sign-fit.sh tools/sign-with-key.py >"$3/tools.tar" ||
		fail "$1 does not hold the commit $TOOLS_COMMIT"
	tar -x -C "$3" -f "$3/tools.tar"
	rm "$3/tools.tar"
	cp "${repo:?}/tools/check-system-binding.py" "$3/check-system-binding.py"
	for tool in fit_check_sign fdt_add_pubkey mkimage; do
		cp "$2/$tool" "$3/uboot/$tool" || fail "$2/$tool is missing"
	done
	(cd "$3/uboot" && echo "$UBOOT_SUMS" | sha256sum -c --quiet -) ||
		fail "the U-Boot tools are not the known ones"
	[ "$(docker image inspect --format '{{.Id}}' "$FIT_IMAGE" 2>/dev/null)" = "$FIT_IMAGE" ] ||
		fail "the image with the FIT tools is not here under its verified ID"
}

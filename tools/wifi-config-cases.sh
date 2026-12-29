#!/bin/sh
set -eu
umask 022
dir=$1
mkdir -p "$dir"
tab=$(printf '\t')

expect() {
	name=$1
	shift
	{
		echo ctrl_interface=DIR=/run/ctrl
		cat
	} > "$dir/$name.conf"
	refused=0
	[ "$1" != refused ] || { refused=1; shift; }
	case "${1:-}" in
	differ | unreadable) compared=$1; shift ;;
	*) if [ "$refused" = 1 ]; then compared=unreadable; else compared=match; fi ;;
	esac
	echo "$compared" > "$dir/$name.compared"
	[ "$refused" = 0 ] || return 0
	row=0
	: > "$dir/$name.list"
	for network; do
		flags=
		case "$network" in -*) flags="[DISABLED]" ;; esac
		[ "$network" != -2 ] || flags="[DISABLED][P2P-PERSISTENT]"
		[ "$network" != -2 ] || network=-
		printf '%s\n' "$row$tab${network#?}${tab}any$tab$flags" >> "$dir/$name.list"
		row=$((row + 1))
	done
}

block() {
	name=$1
	shift
	printf 'network={\n%s\nkey_mgmt=NONE\n}\n' "$(cat)" | expect "$name" "$@"
}

expect closing-lines +a +b +c -d << 'EOF'
network={
ssid="a"
key_mgmt=NONE
} # end of network
network={ # second
ssid="b"
key_mgmt=NONE
}# "end"
	network={
	ssid="c"
	key_mgmt=NONE
	}	 # disabled=1
network={
	disabled=1
	ssid="d"
	key_mgmt=NONE
}
EOF
expect commented-lines +a << 'EOF'
# network={
#ssid="b"
# }
network={
# disabled=1
	#ssid="b"
	#}

ssid="a"
key_mgmt=NONE
}
EOF
block hash-in-name '+a#b' << 'EOF'
ssid="a#b"
EOF
block hash-in-and-after-name '+a#b' << 'EOF'
ssid="a#b" # "c#d"
EOF
block hash-after-a-pair-of-quotes +a << 'EOF'
ssid="a"#b"
EOF
block comment-after-value +a << 'EOF'
ssid="a"#name
EOF
block comment-after-flag -a << 'EOF'
ssid="a"
disabled=1 # off
EOF
block quotes-in-name '+a\"b\"' << 'EOF'
ssid="a"b""
EOF
block backslash-in-name '+a\\b\\n' << 'EOF'
ssid="a\b\n"
EOF
block spaces-in-name '+  a  ' << 'EOF'
  ssid="  a  "  
EOF
block tab-in-name '+a\tb' << EOF
ssid="a${tab}b"
EOF
block braces-in-name '+} # network={' << 'EOF'
ssid="} # network={"
EOF
block bytes-in-name '+caf\xc3\xa9' << EOF
ssid="$(printf 'caf\303\251')"
EOF
block hex-name '+lab\"\\\xc3\xa9\x00\e\n\r\t\x01\x7f~ ' << 'EOF'
ssid=6C6162225cC3a9001B0a0D09017f7e20
EOF
block printf-name '+a\"\\\n\r\t\e\xc3\xa9\x07A8\x00q\x0fg' << 'EOF'
ssid=P"a\"\\\n\r\t\e\xc3\xA9\7\1018\0\q\x\x\xfg"
EOF
block longest-name '+\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff' << 'EOF'
ssid=ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff
EOF
block no-name + << 'EOF'
scan_ssid=0
EOF
block empty-name + << 'EOF'
ssid=""
EOF
block empty-value + << 'EOF'
ssid=
EOF
block unset-name differ + << 'EOF'
ssid="a"
ssid=NULL
EOF
block last-value-counts differ +b << 'EOF'
ssid="a"
disabled=1
ssid="b"
disabled=0
EOF
for value in 1 01 001 0x1 0X01 +1 ' 1' "${tab}1"; do
	number=$((${number:-0} + 1))
	printf 'ssid="a"\ndisabled=%s\n' "$value" | block "disabled-$number" -a
done
for value in 0 00 0x0 -0 '' ' 0'; do
	number=$((number + 1))
	printf 'ssid="a"\ndisabled=%s\n' "$value" | block "enabled-$number" +a
done
block persistent-group -2 << 'EOF'
mode=0
disabled=2
EOF
block wep-key -a << 'EOF'
ssid="a"
wep_key0="abcde"
EOF
block flag-after-wep-key +a << 'EOF'
ssid="a"
wep_tx_keyidx=0
disabled=0
EOF
expect other-blocks unreadable +a << 'EOF'
cred={
	realm="network={"
	username="ssid"
} # end
blob-base64-example={
YWJj
}
network={
ssid="a"
key_mgmt=NONE
}
EOF
expect carriage-returns +a -b << EOF
$(printf 'network={\r\n\tssid="a"\r\n\tkey_mgmt=NONE\r\n}\r\nnetwork={\r\n\tssid="b"\r\n\tdisabled=1 \r\n\tkey_mgmt=NONE\r\n} \r\n#')
EOF
filler=$(printf '%2100s' '')
block cut-line +a << EOF
ssid="a"${filler}b
EOF
block cut-comment +a << EOF
ssid="a" #${filler}"
EOF
printf 'network={\nssid="a"\nkey_mgmt=NONE\n}' | expect no-last-newline +a

expect space-before-the-brace refused << 'EOF'
network = {
ssid="a"
key_mgmt=NONE
}
EOF
expect not-closed refused << 'EOF'
network={
ssid="a"
key_mgmt=NONE
EOF
expect text-after-the-brace refused << 'EOF'
network={
ssid="a"
key_mgmt=NONE
} end
EOF
expect brace-too-many refused << 'EOF'
network={
ssid="a"
key_mgmt=NONE
}
}
EOF
expect name-outside refused differ << 'EOF'
network={
ssid="a"
key_mgmt=NONE
}
ssid="b"
EOF
expect cred-not-closed refused << 'EOF'
network={
ssid="a"
key_mgmt=NONE
}
cred={
realm="b"
EOF
expect cred-around-a-network refused differ << 'EOF'
network={
ssid="a"
key_mgmt=NONE
}
cred={
network={
ssid="b"
key_mgmt=NONE
}
EOF
block block-in-a-block refused << 'EOF'
network={
ssid="a"
EOF
block space-before-the-value refused << 'EOF'
ssid = "a"
EOF
block no-equals-sign refused << 'EOF'
ssid "a"
EOF
block open-quote refused << 'EOF'
ssid="a
EOF
block open-quote-elsewhere refused << 'EOF'
ssid="a"
id_str="b
EOF
block text-after-the-name refused << 'EOF'
ssid="a" b
EOF
block short-passphrase refused << 'EOF'
ssid="a"
psk="1234567"
EOF
block short-key refused << 'EOF'
ssid="a"
psk=0123456789abcdef
EOF
block unknown-field refused << 'EOF'
ssid="a"
psc="12345678"
EOF
block unknown-value refused << 'EOF'
ssid="a"
proto=RS
EOF
block unlisted-field unreadable +a << 'EOF'
ssid="a"
id_str="b"
EOF
block listed-fields +a -b << 'EOF'
scan_ssid=1
ssid="a"
psk="a "quoted" passphrase"
key_mgmt=WPA-PSK SAE
sae_password="p"
proto=RSN WPA
pairwise=CCMP TKIP
group=TKIP
ieee80211w=1
priority=-1
mode=0
}
network={
ssid="b"
psk=000102030405060708090a0b0c0d0e0f101112131415161718191A1B1C1D1E1F
disabled=1
EOF
block odd-hex refused << 'EOF'
ssid=616
EOF
block not-hex refused << 'EOF'
ssid=lab1
EOF
block name-too-long refused << 'EOF'
ssid="123456789012345678901234567890123"
EOF
block cut-name refused << EOF
ssid="a${filler}"
EOF
for value in 3 -1 08 0x 1x '"1"' + 1.0; do
	number=$((number + 1))
	printf 'ssid="a"\ndisabled=%s\n' "$value" | block "wrong-flag-$number" refused
done

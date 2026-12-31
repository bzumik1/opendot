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
	unreadable) compared=$1; shift ;;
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

expect closing-lines unreadable +a +b +c -d << 'EOF'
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
block hash-in-and-after-name unreadable '+a#b' << 'EOF'
ssid="a#b" # "c#d"
EOF
block hash-after-a-pair-of-quotes unreadable +a << 'EOF'
ssid="a"#b"
EOF
block comment-after-value unreadable +a << 'EOF'
ssid="a"#name
EOF
block comment-after-flag unreadable -a << 'EOF'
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
block spaces-after-a-value unreadable +a << EOF
ssid="a"$(printf '  ')
EOF
block quote-and-hash-in-name unreadable +a << 'EOF'
ssid="a"#b"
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
block printf-name unreadable '+a\"\\\n\r\t\e\xc3\xa9\x07A8\x00q\x0fg' << 'EOF'
ssid=P"a\"\\\n\r\t\e\xc3\xA9\7\1018\0\q\x\x\xfg"
EOF
block longest-name '+\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff' << 'EOF'
ssid=ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff
EOF
block no-name unreadable + << 'EOF'
scan_ssid=0
EOF
block empty-name unreadable + << 'EOF'
ssid=""
EOF
block empty-value unreadable + << 'EOF'
ssid=
EOF
block unset-name unreadable + << 'EOF'
ssid="a"
ssid=NULL
EOF
block last-value-counts unreadable +b << 'EOF'
ssid="a"
disabled=1
ssid="b"
disabled=0
EOF
printf 'ssid="a"\ndisabled=1\n' | block disabled -a
printf 'ssid="a"\ndisabled=0\n' | block enabled +a
number=0
for value in 01 001 0x1 0X01 +1 ' 1' "${tab}1"; do
	number=$((number + 1))
	printf 'ssid="a"\ndisabled=%s\n' "$value" | block "disabled-$number" unreadable -a
done
for value in 00 0x0 -0 '' ' 0'; do
	number=$((number + 1))
	printf 'ssid="a"\ndisabled=%s\n' "$value" | block "enabled-$number" unreadable +a
done
for value in 0 1 -1 10 -99999999 -100000000 2147483647 -2147483648; do
	number=$((number + 1))
	printf 'ssid="a"\npriority=%s\n' "$value" | block "priority-$number" +a
done
for value in 010 00 -01 -0 +1 0x1 ' 1'; do
	number=$((number + 1))
	printf 'ssid="a"\npriority=%s\n' "$value" | block "other-priority-$number" unreadable +a
done
for value in 08 1.0 1x; do
	number=$((number + 1))
	printf 'ssid="a"\npriority=%s\n' "$value" | block "wrong-priority-$number" refused
done
printf 'ssid="a" # note\npriority=08\n' | block comment-and-wrong-number refused
for line in 'ssid="a"' 'psk="12345678"' key_mgmt=NONE proto=RSN pairwise=CCMP group=CCMP scan_ssid=1 \
	disabled=0 mode=0 ieee80211w=1 priority=1 max_oper_chwidth=1; do
	number=$((number + 1))
	fields='ssid="a"\n'
	[ "$line" != 'ssid="a"' ] || fields=
	printf 'network={\n%b%s\n%s\n}\n' "$fields" "$line" "$line" | expect "repeated-$number" unreadable +a
done
printf 'network={\nssid="a"\n\000}\n}\n' | expect nul-before-a-brace refused
printf 'network={\nssid="a"\000\n}\n' | expect nul-after-a-name unreadable +a
printf 'network={\n#\000\nssid="a"\n}\n' | expect nul-in-a-comment unreadable +a
printf 'network={\nssid="a" # note\n#\000%1997sssid="b"\n}\n' '' | expect nul-in-a-cut-line unreadable +b
printf 'network={\n#%600s\nssid="a"\n}\n' '' | expect long-comment unreadable +a
expect fire-os-style +a +b << 'EOF'
network={
	ssid="a"
	psk="example-passphrase"
	key_mgmt=WPA-PSK
	priority=1
	max_oper_chwidth=1
}
network={
	ssid="b"
	key_mgmt=NONE
	priority=-1
}
EOF
for value in 0 1 2 3; do
	printf 'ssid="a"\nmax_oper_chwidth=%s\n' "$value" | block "width-$value" +a
done
for value in 01 ' 1' +1; do
	number=$((number + 1))
	printf 'ssid="a"\nmax_oper_chwidth=%s\n' "$value" | block "other-width-$number" unreadable +a
done
for value in 4 -1 1x; do
	number=$((number + 1))
	printf 'ssid="a"\nmax_oper_chwidth=%s\n' "$value" | block "wrong-width-$number" refused
done
expect unlisted-field-beside-a-flag unreadable +a -b << 'EOF'
network={
ssid="a"
id_str="main"
key_mgmt=NONE
}
network={
ssid="b"
disabled=1
key_mgmt=NONE
}
EOF
for line in update_config=0 country=CZ ctrl_interface=DIR=/run/ctrl; do
	number=$((number + 1))
	printf '%s\n%s\nnetwork={\nssid="a"\n}\n' "$line" "$line" | expect "repeated-outside-$number" unreadable +a
done
block persistent-group unreadable -2 << 'EOF'
mode=0
disabled=2
EOF
block wep-key unreadable -a << 'EOF'
ssid="a"
wep_key0="abcde"
EOF
block flag-after-wep-key unreadable +a << 'EOF'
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
expect carriage-returns unreadable +a -b << EOF
$(printf 'network={\r\n\tssid="a"\r\n\tkey_mgmt=NONE\r\n}\r\nnetwork={\r\n\tssid="b"\r\n\tdisabled=1 \r\n\tkey_mgmt=NONE\r\n} \r\n#')
EOF
filler=$(printf '%2100s' '')
block cut-line unreadable +a << EOF
ssid="a"${filler}b
EOF
block cut-comment unreadable +a << EOF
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
expect name-outside refused << 'EOF'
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
expect cred-around-a-network refused << 'EOF'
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
proto=RSN WPA
pairwise=CCMP TKIP
group=TKIP
ieee80211w=1
priority=-1
mode=0
max_oper_chwidth=1
}
network={
ssid="b"
psk=000102030405060708090a0b0c0d0e0f101112131415161718191A1B1C1D1E1F
disabled=1
EOF
block sae-password unreadable +a << 'EOF'
ssid="a"
sae_password="p"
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

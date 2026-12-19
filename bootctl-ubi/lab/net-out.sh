repo=$(cd "$(dirname "$0")/../.." && pwd)
base=$repo/out/ubi-lab
work=${LAB_NET_OUT:-$repo/out/ubi-lab-net}
case $(realpath -m "$work") in
"$base" | "$base"/*)
	echo "the pair profile never writes into $base" >&2
	exit 1
	;;
esac

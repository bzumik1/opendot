set -eu
sudo apt-get update -qq
sudo apt-get install -yq --no-install-recommends flite ffmpeg nginx caddy haproxy apache2 ethtool iproute2 iptables >/dev/null
sudo systemctl stop nginx caddy haproxy apache2 2>/dev/null || true
python3 -m venv venv
venv/bin/pip install -q aiohttp
mkdir -p /tmp/journeys/out /tmp/journeys/media
cp agents/* /tmp/journeys/
chmod +x /tmp/journeys/*
(docker pull -q "$SETUPS_IMAGE" >/tmp/pull.log) &
flite -voice slt -t "what time is it" -o /tmp/speech.wav
ffmpeg -loglevel error -i /tmp/speech.wav -f s16le -ar 16000 -ac 1 /tmp/journeys/speech.pcm
ffmpeg -loglevel error -i /tmp/speech.wav -ar 24000 -ac 1 -b:a 48k /tmp/journeys/speech.mp3
cd /tmp/journeys/media
tone() { ffmpeg -loglevel error -f lavfi -i "aevalsrc='0.5*sin(2*PI*($1))':s=44100:d=$2" -ac 2 -b:a 128k "$3"; }
tone "400*t+0.5*t*t" 1800 chirp.mp3
tone "3000*t" 2 tone3.mp3
tone "3000*t" 300 long3.mp3
tone "2600*t" 60 other.mp3
tone "400*t+0.5*t*t" 45 short.mp3
[ "${1:-}" != hls ] || for n in 6.016 10; do
	d=hls${n/./}; mkdir "$d"
	ffmpeg -loglevel error -i chirp.mp3 -ar 48000 -c:a aac -b:a 96k -f segment -segment_time "$n" -segment_format mpegts "$d/%d.ts"
done
wait
cat /tmp/pull.log; nproc; uname -r; nginx -v; haproxy -v | head -1

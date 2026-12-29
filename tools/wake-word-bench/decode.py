import io
from datetime import datetime

import av
import numpy as np

from freeze import sha as digest

RATE = 16000
FORMATS = {".webm": "matroska", ".ogg": "ogg", ".mp4": "mov"}


def timestamp(value):
    if not value:
        return None
    try:
        dt = datetime.fromisoformat(value)
        if dt.tzinfo and dt.year >= 2020:
            return int(dt.timestamp())
    except (ValueError, OverflowError):
        pass
    return None


def metadata(container, stream):
    context = stream.codec_context
    tags = {k.lower(): v for src in (container, stream) for k, v in src.metadata.items()}
    return dict(
        codec=context.name,
        rate=context.sample_rate,
        channels=context.channels,
        layout=context.layout.name,
        start=stream.start_time,
        timebase=str(stream.time_base),
        extradata=digest(context.extradata or b""),
        encoder=digest(tags.get("encoder", "").encode()),
        created=timestamp(tags.get("creation_time")),
        keys=sorted(tags),
        brand=tags.get("major_brand", "")[:8],
    )


def decode(data, ext, seconds=30):
    if not 0 < seconds <= 60:
        raise ValueError("limit")
    if not 0 < len(data) <= (2 << 20):
        raise ValueError("size")
    with av.open(io.BytesIO(data), format=FORMATS[ext], options={"protocol_whitelist": ""}) as src:
        if len(src.streams) != 1 or len(src.streams.audio) != 1:
            raise ValueError("streams")
        stream = src.streams.audio[0]
        if stream.codec_context.name not in ("aac", "opus", "vorbis"):
            raise ValueError("codec")
        info = metadata(src, stream)
        if not (8000 <= info["rate"] <= 96000 and 1 <= info["channels"] <= 2):
            raise ValueError("format")
        stream.codec_context.thread_count = 1
        resampler = av.AudioResampler(format="s16", layout="mono", rate=RATE)
        chunks = []
        length = 0
        for frame in src.decode(stream):
            for block in resampler.resample(frame):
                length += block.samples
                if length > RATE * seconds:
                    raise ValueError("duration")
                chunks.append(block.to_ndarray().ravel())
        chunks.extend(b.to_ndarray().ravel() for b in resampler.resample(None))
        if not chunks:
            raise ValueError("empty")
        if sum(map(len, chunks)) > RATE * seconds:
            raise ValueError("duration")
        raw = np.concatenate(chunks).astype("<i2")
        return raw, info


def center(raw):
    return np.clip(raw.astype(np.int32) - round(float(raw.mean())), -32768, 32767).astype("<i2")

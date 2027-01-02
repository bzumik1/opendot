import array
import asyncio
import functools
import io
import math
import pathlib
import re
import struct
import wave

from homeassistant.components.tts import TextToSpeechEntity, TTSAudioResponse


def samples(rate, seconds, pitch=3000):
    return array.array(
        "h", (round(6000 * math.sin(2 * math.pi * pitch * n / rate)) for n in range(round(rate * seconds)))
    ).tobytes()


def file(rate, body):
    buffer = io.BytesIO()
    with wave.open(buffer, "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(rate)
        out.writeframes(body)
    return buffer.getvalue()


def open_header(rate):
    return struct.pack(
        "<4sI4s4sIHHIIHH4sI", b"RIFF", 0xFFFFFFFF, b"WAVE", b"fmt ", 16, 1, 1, rate, rate * 2, 2, 16, b"data", 0xFFFFFFFF
    )


PCM = samples(22050, 1)
WHOLE = file(22050, PCM)


@functools.cache
def tone(seconds, pitch=3000):
    return file(22050, samples(22050, seconds, pitch))


def pitch(message):
    found = re.search(r"hz(\d+)", message)
    return int(found[1]) if found else 3000


class Whole(TextToSpeechEntity):
    _attr_name = "OpenDot test TTS"
    _attr_unique_id = "opendot_test_tts"
    _attr_default_language = "en"
    _attr_supported_languages = ["en"]

    async def async_get_tts_audio(self, message, language, options):
        plan = self.hass.data.get("journey_tts", {})
        await asyncio.sleep(plan.get("delay", 0))
        self.hass.data["journey_note"]("tts-ready")
        if plan.get("kind") == "mp3":
            path = pathlib.Path(self.hass.config.path("speech.mp3"))
            return "mp3", await self.hass.async_add_executor_job(path.read_bytes)
        return "wav", await self.hass.async_add_executor_job(tone, plan.get("seconds", 1), pitch(message))


class Stream(Whole):
    _attr_name = "OpenDot test stream TTS"
    _attr_unique_id = "opendot_test_stream_tts"

    async def async_stream_tts_audio(self, request):
        plan = self.hass.data.get("journey_tts", {})

        async def body():
            await asyncio.sleep(plan.get("delay", 0))
            self.hass.data["journey_note"]("tts-ready")
            yield open_header(22050) + PCM[:4410]
            for start in range(4410, len(PCM), 4410):
                yield PCM[start : start + 4410]
            for _ in range(plan.get("more", 0)):
                await asyncio.sleep(plan.get("gap", 0))
                yield PCM

        return TTSAudioResponse("wav", body())


async def async_setup_entry(hass, entry, async_add_entities):
    async_add_entities([Whole(), Stream()])

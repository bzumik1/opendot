import array
import asyncio
import io
import math
import wave

from homeassistant.components.tts import TextToSpeechEntity
from homeassistant.exceptions import HomeAssistantError


def recording(rate, samples):
    buffer = io.BytesIO()
    with wave.open(buffer, "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(rate)
        file.writeframes(samples)
    return buffer.getvalue()


def speech(message):
    words = message.split()
    if words[0] != "tone":
        return recording(16000, bytes(3200))
    frequency, seconds = int(words[1]), float(words[2])
    return recording(
        48000,
        array.array(
            "h",
            (round(6000 * math.sin(2 * math.pi * frequency * index / 48000)) for index in range(round(48000 * seconds))),
        ).tobytes(),
    )


class TestTextToSpeech(TextToSpeechEntity):
    _attr_name = "OpenDot test TTS"
    _attr_unique_id = "opendot_test_tts"
    _attr_default_language = "en"
    _attr_supported_languages = ["en"]

    async def async_get_tts_audio(self, message, language, options):
        replies = self.hass.data.get("opendot_test_replies")
        if replies is not None:
            if message not in replies:
                raise HomeAssistantError("unexpected light response")
            return "wav", recording(48000, replies[message])
        answer = self.hass.data.get("opendot_test_answer")
        if answer and not message.startswith("tone "):
            message, delay = answer
            await asyncio.sleep(delay)
        if message == "broken":
            raise HomeAssistantError("the test engine fails")
        return "wav", speech(message)


async def async_setup_entry(hass, entry, async_add_entities):
    async_add_entities([TestTextToSpeech()])

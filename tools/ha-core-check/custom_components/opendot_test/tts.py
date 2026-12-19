import io
import wave

from homeassistant.components.tts import TextToSpeechEntity


def silence():
    buffer = io.BytesIO()
    with wave.open(buffer, "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(16000)
        file.writeframes(bytes(3200))
    return buffer.getvalue()


class TestTextToSpeech(TextToSpeechEntity):
    _attr_name = "OpenDot test TTS"
    _attr_unique_id = "opendot_test_tts"
    _attr_default_language = "en"
    _attr_supported_languages = ["en"]

    async def async_get_tts_audio(self, message, language, options):
        return "wav", silence()


async def async_setup_entry(hass, entry, async_add_entities):
    async_add_entities([TestTextToSpeech()])

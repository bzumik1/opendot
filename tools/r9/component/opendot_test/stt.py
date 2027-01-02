import asyncio
import time
from dataclasses import dataclass, field

from homeassistant.components.stt import (
    AudioBitRates,
    AudioChannels,
    AudioCodecs,
    AudioFormats,
    AudioSampleRates,
    SpeechMetadata,
    SpeechResult,
    SpeechResultState,
    SpeechToTextEntity,
)

TRANSCRIPT = "what time is it"


@dataclass
class Call:
    metadata: SpeechMetadata
    audio: bytearray = field(default_factory=bytearray)
    arrivals: list = field(default_factory=list)
    outcome: str = "listening"
    worker: str = "idle"


class TestSpeechToText(SpeechToTextEntity):
    _attr_name = "OpenDot test STT"
    _attr_unique_id = "opendot_test_stt"
    supported_languages = ["en"]
    supported_formats = [AudioFormats.WAV]
    supported_codecs = [AudioCodecs.PCM]
    supported_bit_rates = [AudioBitRates.BITRATE_16]
    supported_sample_rates = [AudioSampleRates.SAMPLERATE_16000]
    supported_channels = [AudioChannels.CHANNEL_MONO]

    async def async_process_audio_stream(self, metadata, stream):
        call = Call(metadata)
        self.hass.data["opendot_test"].append(call)
        recognize = self.hass.data.get("opendot_test_recognize")
        try:
            async for chunk in stream:
                call.audio += chunk
                call.arrivals.append((time.monotonic(), len(call.audio)))
                if recognize and len(call.audio) >= 64000:
                    break
            await asyncio.sleep(self.hass.data.get("opendot_test_delay", 0))
        except BaseException as error:
            call.outcome = type(error).__name__
            raise
        call.outcome = "finished"
        text = TRANSCRIPT
        if recognize:
            call.worker = "waiting"
            try:
                text = await asyncio.to_thread(recognize, bytes(call.audio))
            except BaseException as error:
                call.worker = type(error).__name__
                raise
            call.worker = "returned"
        return SpeechResult(text, SpeechResultState.SUCCESS if text else SpeechResultState.ERROR)


async def async_setup_entry(hass, entry, async_add_entities):
    async_add_entities([TestSpeechToText()])

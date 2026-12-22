#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Variant {
    Known,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mute {
    Unmuted,
    Muted,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Capture {
    Healthy,
    Fault,
    #[default]
    Absent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Speaker {
    Idle,
    Busy,
    #[default]
    Fault,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Conditions {
    pub opt_in: bool,
    pub playback_enabled: bool,
    pub playback_disabled: bool,
    pub variant: Variant,
    pub mute: Mute,
    pub capture: Capture,
    pub speaker: Speaker,
    pub safe_mode: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    PlaybackDisabled,
    PlaybackNotEnabled,
    UnknownBoard,
    Muted,
    MuteUnknown,
    CaptureAbsent,
    CaptureFault,
    SpeakerFault,
    SafeModeOff,
    Stale,
    OptedOut,
    SpeakerBusy,
}

impl Block {
    pub const ALL: [Self; 12] = [
        Self::PlaybackDisabled,
        Self::PlaybackNotEnabled,
        Self::UnknownBoard,
        Self::Muted,
        Self::MuteUnknown,
        Self::CaptureAbsent,
        Self::CaptureFault,
        Self::SpeakerFault,
        Self::SafeModeOff,
        Self::Stale,
        Self::OptedOut,
        Self::SpeakerBusy,
    ];

    pub fn gentle(self) -> bool {
        matches!(self, Self::OptedOut | Self::SpeakerBusy)
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::PlaybackDisabled => "Playback is disabled",
            Self::PlaybackNotEnabled => "The speaker is not enabled on this system",
            Self::UnknownBoard => "Unknown hardware variant",
            Self::Muted => "The microphones are muted",
            Self::MuteUnknown => "The state of the mute switch is unknown",
            Self::CaptureAbsent => "The microphone input is not available",
            Self::CaptureFault => "The microphone input failed",
            Self::SpeakerFault => "The speaker reports a fault",
            Self::SafeModeOff => "The safe mode of the speaker is off",
            Self::Stale => "The safety checks stopped",
            Self::OptedOut => "Turned off",
            Self::SpeakerBusy => "The speaker is playing",
        }
    }
}

pub fn check(conditions: &Conditions) -> Option<Block> {
    if conditions.playback_disabled {
        return Some(Block::PlaybackDisabled);
    }
    if !conditions.playback_enabled {
        return Some(Block::PlaybackNotEnabled);
    }
    if conditions.variant != Variant::Known {
        return Some(Block::UnknownBoard);
    }
    match conditions.mute {
        Mute::Unmuted => {}
        Mute::Muted => return Some(Block::Muted),
        Mute::Unknown => return Some(Block::MuteUnknown),
    }
    match conditions.capture {
        Capture::Healthy => {}
        Capture::Absent => return Some(Block::CaptureAbsent),
        Capture::Fault => return Some(Block::CaptureFault),
    }
    if conditions.speaker == Speaker::Fault {
        return Some(Block::SpeakerFault);
    }
    if !conditions.safe_mode {
        return Some(Block::SafeModeOff);
    }
    if !conditions.opt_in {
        return Some(Block::OptedOut);
    }
    (conditions.speaker == Speaker::Busy).then_some(Block::SpeakerBusy)
}

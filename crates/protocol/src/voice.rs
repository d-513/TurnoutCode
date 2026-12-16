//! Voice input: dictation into prompts. The Hub holds one cloud provider for every device
//! (Settings → Voice); its key is sealed on the Hub and audio is sent through the Hub
//! (`POST /voice/transcribe`), so keys never reach a device. Devices may instead transcribe
//! locally (a Whisper model in the page, `apps/web/src/features/voice/`).
//!
//! Provider APIs (checked 2026-12):
//! * OpenAI: `POST https://api.openai.com/v1/audio/transcriptions`, multipart `file`, `model`, `language`.
//! * xAI (Grok Voice Transcribe): `POST https://api.x.ai/v1/stt`, multipart `model`, `language`, `file` (last).
//! * OpenRouter: `POST https://openrouter.ai/api/v1/audio/transcriptions`, OpenAI-compatible multipart.
//!
//! All three answer JSON with the transcript in `text`.

use serde::{Deserialize, Serialize};

/// The largest recording the Hub accepts (OpenAI's and OpenRouter's upload limit).
pub const MAX_AUDIO_BYTES: usize = 25 * 1024 * 1024;

/// Longest `prompt` (the text before a segment of live dictation) the Hub forwards: the end of it is kept.
/// OpenAI's prompt is at most 224 tokens, which is about this many characters.
pub const MAX_PROMPT_CHARS: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum VoiceProvider {
    Openai,
    Xai,
    Openrouter,
}

impl VoiceProvider {
    pub const ALL: [VoiceProvider; 3] = [Self::Openai, Self::Xai, Self::Openrouter];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Xai => "xai",
            Self::Openrouter => "openrouter",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Openai => "OpenAI",
            Self::Xai => "xAI Grok",
            Self::Openrouter => "OpenRouter",
        }
    }

    /// Where the API lives; [`Self::path`] is appended.
    pub fn base_url(self) -> &'static str {
        match self {
            Self::Openai => "https://api.openai.com/v1",
            Self::Xai => "https://api.x.ai/v1",
            Self::Openrouter => "https://openrouter.ai/api/v1",
        }
    }

    pub fn path(self) -> &'static str {
        match self {
            Self::Xai => "/stt",
            Self::Openai | Self::Openrouter => "/audio/transcriptions",
        }
    }

    /// Models offered in Settings, the default first. Any other name may be typed.
    pub fn models(self) -> &'static [&'static str] {
        match self {
            Self::Openai => &["gpt-4o-mini-transcribe", "gpt-4o-transcribe", "whisper-1"],
            Self::Xai => &["grok-voice-transcribe-2.0"],
            Self::Openrouter => &[
                "openai/gpt-4o-mini-transcribe",
                "openai/gpt-4o-transcribe",
                "openai/whisper-large-v3",
                "x-ai/grok-stt-1.0",
            ],
        }
    }

    pub fn default_model(self) -> &'static str {
        self.models()[0]
    }

    /// Whether the provider's transcription API takes a `prompt` (the text before this recording, to keep spelling and
    /// style): OpenAI's does. xAI's and OpenRouter's are not known to, and a strict API may refuse a field it doesn't
    /// know, so they never get one.
    pub fn takes_prompt(self) -> bool {
        matches!(self, Self::Openai)
    }

    /// Where the user gets a key.
    pub fn keys_url(self) -> &'static str {
        match self {
            Self::Openai => "https://platform.openai.com/api-keys",
            Self::Xai => "https://console.x.ai",
            Self::Openrouter => "https://openrouter.ai/settings/keys",
        }
    }
}

impl std::str::FromStr for VoiceProvider {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|p| p.as_str() == s)
            .ok_or_else(|| format!("unknown voice provider {s:?}"))
    }
}

/// One provider as Settings shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct VoiceProviderInfo {
    pub provider: VoiceProvider,
    pub label: String,
    pub models: Vec<String>,
    pub keys_url: String,
}

impl From<VoiceProvider> for VoiceProviderInfo {
    fn from(p: VoiceProvider) -> Self {
        Self {
            provider: p,
            label: p.label().into(),
            models: p.models().iter().map(|m| (*m).into()).collect(),
            keys_url: p.keys_url().into(),
        }
    }
}

/// `GET|PUT /voice`: the Hub's cloud transcription. Never carries the key, only whether it is set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct VoiceSettings {
    /// None: no cloud provider, devices transcribe locally.
    pub provider: Option<VoiceProvider>,
    pub model: String,
    /// ISO-639-1 (`en`); None: the provider detects it.
    pub language: Option<String>,
    pub key_set: bool,
    /// `provider` is set and has a key: devices can use the cloud.
    pub ready: bool,
    pub providers: Vec<VoiceProviderInfo>,
}

/// `PUT /voice`. `provider: null` turns cloud transcription off and forgets the key.
/// `key`: a new key; missing keeps the stored one (only while the provider stays the same).
/// An empty `model` takes the provider's default.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SaveVoiceSettingsRequest {
    pub provider: Option<VoiceProvider>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
}

/// `POST /voice/transcribe?language=&prompt=` with the recording as the body (WAV, WebM, Ogg, MP3, FLAC, M4A).
/// `prompt`: what was said just before (live dictation sends one segment at a time); forwarded only to providers that
/// take one ([`VoiceProvider::takes_prompt`]), cut to its last [`MAX_PROMPT_CHARS`] characters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct TranscribeResponse {
    pub text: String,
    pub provider: VoiceProvider,
    pub model: String,
}

/// A language code as the providers take it: 2–3 lowercase letters, optionally a region (`en`, `pt-br`).
pub fn valid_language(s: &str) -> bool {
    let mut parts = s.split('-');
    let main = parts.next().unwrap_or_default();
    (2..=3).contains(&main.len())
        && main.chars().all(|c| c.is_ascii_lowercase())
        && parts.all(|p| (2..=4).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_round_trip() {
        for p in VoiceProvider::ALL {
            assert_eq!(p.as_str().parse::<VoiceProvider>().unwrap(), p);
            assert!(!p.default_model().is_empty());
        }
    }

    #[test]
    fn only_openai_takes_a_prompt() {
        assert!(VoiceProvider::Openai.takes_prompt());
        assert!(!VoiceProvider::Xai.takes_prompt());
        assert!(!VoiceProvider::Openrouter.takes_prompt());
    }

    #[test]
    fn languages() {
        for ok in ["en", "de", "pt-br", "yue"] {
            assert!(valid_language(ok), "{ok}");
        }
        for bad in ["", "e", "EN", "english", "en_US", "en-"] {
            assert!(!valid_language(bad), "{bad}");
        }
    }
}

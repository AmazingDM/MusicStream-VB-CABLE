use crate::i18n::{tr, Msg};
use windows::core::GUID;
use windows::Win32::Media::Audio::{WAVEFORMATEX, WAVEFORMATEXTENSIBLE};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(from = "u32", into = "u32")]
pub enum MixRate {
    #[default]
    Standard = 48000,
    High = 96000,
}
impl From<u32> for MixRate {
    fn from(rate: u32) -> Self {
        if rate == 96000 {
            Self::High
        } else {
            Self::Standard
        }
    }
}
impl From<MixRate> for u32 {
    fn from(rate: MixRate) -> Self {
        rate as u32
    }
}
impl MixRate {
    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "48 kHz",
            Self::High => "96 kHz",
        }
    }
}

pub const CHANNELS: u16 = 2;
pub const FRAME_SAMPLES: usize = CHANNELS as usize;

const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);
const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);

const SPEAKER_FRONT_LEFT: u32 = 0x1;
const SPEAKER_FRONT_RIGHT: u32 = 0x2;

pub fn wfx_f32(rate: u32, channels: u16) -> WAVEFORMATEXTENSIBLE {
    let block_align = channels * 4;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: 0xFFFE,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 32,
        },
        dwChannelMask: if channels == 2 {
            SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT
        } else {
            0
        },
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

pub fn wfx_pcm16(rate: u32, channels: u16) -> WAVEFORMATEXTENSIBLE {
    let block_align = channels * 2;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: 0xFFFE,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: 16,
            cbSize: 22,
        },
        Samples: windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 16,
        },
        dwChannelMask: 0,
        SubFormat: KSDATAFORMAT_SUBTYPE_PCM,
    }
}

/// Decode the native capture format to stereo f32 without changing its clock.
pub struct Converter {
    pub in_rate: u32,
    pub in_channels: u16,
    pub in_float: bool,
    in_bits: u16,
    pub valid_bits: u16,
}

impl Converter {
    /// # Safety
    /// The pointer must reference the complete format returned by IAudioClient::GetMixFormat.
    pub(crate) unsafe fn new(wfx: *const WAVEFORMATEX) -> windows::core::Result<Self> {
        let hdr = std::ptr::read_unaligned(wfx);
        let format = match hdr.wFormatTag {
            1 => KSDATAFORMAT_SUBTYPE_PCM,
            3 => KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
            0xfffe if hdr.cbSize >= 22 => std::ptr::read_unaligned(std::ptr::addr_of!(
                (*wfx.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat
            )),
            _ => GUID::zeroed(),
        };
        let float = format == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
        let bits = hdr.wBitsPerSample;
        let supported = (float && bits == 32)
            || (format == KSDATAFORMAT_SUBTYPE_PCM && matches!(bits, 8 | 16 | 24 | 32));
        // GetBuffer is sized in nBlockAlign bytes, not necessarily channels * bits/8.
        if !supported
            || hdr.nSamplesPerSec == 0
            || hdr.nChannels == 0
            || u32::from(hdr.nBlockAlign) != u32::from(hdr.nChannels) * u32::from(bits / 8)
        {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_INVALIDARG,
                tr(Msg::UnsupportedMic),
            ));
        }
        let mut decoder = Self::params(hdr.nSamplesPerSec, hdr.nChannels, float, bits);
        // PCM may have e.g. 24 valid bits left-aligned in a 32-bit container.
        // Use the container width for byte offsets and the precision for display.
        if !float && hdr.wFormatTag == 0xfffe {
            let valid = std::ptr::read_unaligned(std::ptr::addr_of!(
                (*wfx.cast::<WAVEFORMATEXTENSIBLE>())
                    .Samples
                    .wValidBitsPerSample
            ));
            if (1..=bits).contains(&valid) {
                decoder.valid_bits = valid;
            }
        }
        Ok(decoder)
    }
    pub fn params(rate: u32, channels: u16, float: bool, bits: u16) -> Self {
        let (in_rate, in_channels, in_bits) = (rate.max(1), channels.max(1), bits.max(8));
        Converter {
            in_rate,
            in_channels,
            in_float: float,
            in_bits,
            valid_bits: in_bits,
        }
    }

    /// Bytes one input frame occupies in the captured buffer.
    pub fn frame_bytes(&self) -> usize {
        self.in_channels as usize * (self.in_bits as usize / 8)
    }

    pub fn silence(&mut self, frames: usize, out: &mut Vec<f32>) {
        out.resize(out.len() + frames * 2, 0.);
    }
    fn sample(&self, data: &[u8], frame: usize, ch: usize) -> f32 {
        let idx = frame * self.in_channels as usize + ch.min(self.in_channels as usize - 1);
        if self.in_float && self.in_bits == 32 {
            let off = idx * 4;
            f32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
        } else if self.in_bits == 24 {
            let i = idx * 3;
            i32::from_le_bytes([0, data[i], data[i + 1], data[i + 2]]) as f32 / 2147483648.
        } else if self.in_bits == 8 {
            (data[idx] as f32 - 128.) / 128.
        } else if self.in_bits == 16 {
            let off = idx * 2;
            (i16::from_le_bytes([data[off], data[off + 1]]) as f32) / 32768.0
        } else if self.in_bits == 32 {
            let off = idx * 4;
            (i32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]) as f32)
                / 2147483648.0
        } else {
            0.0
        }
    }

    pub fn push(&mut self, data: &[u8], frames: usize, out: &mut Vec<f32>) {
        let bytes_per_frame = self.in_channels as usize * (self.in_bits as usize / 8);
        if frames == 0 || bytes_per_frame == 0 || data.len() < frames * bytes_per_frame {
            return;
        }

        for i in 0..frames {
            out.extend([self.sample(data, i, 0), self.sample(data, i, 1)]);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_malformed_capture_layout() {
        let mut f = wfx_f32(48000, 2);
        assert!(unsafe { Converter::new(&raw const f.Format) }.is_ok());
        f.Format.nBlockAlign = 4;
        assert!(unsafe { Converter::new(&raw const f.Format) }.is_err());
        f.Format.nBlockAlign = 8;
        f.SubFormat = GUID::zeroed();
        assert!(unsafe { Converter::new(&raw const f.Format) }.is_err());
    }
    #[test]
    fn pcm_precision_does_not_change_frame_stride() {
        let mut f = wfx_f32(48000, 2);
        f.SubFormat = KSDATAFORMAT_SUBTYPE_PCM;
        f.Samples.wValidBitsPerSample = 24;
        let mut c = unsafe { Converter::new(&raw const f.Format) }.unwrap();
        assert_eq!(c.valid_bits, 24);
        assert_eq!(c.frame_bytes(), 8);
        let mut out = Vec::new();
        c.push(&[0, 0, 0, 64, 0, 0, 0, 128], 1, &mut out);
        assert_eq!(out, [0.5, -1.]);
    }
    #[test]
    fn mono_pcm24_and_silent_rate() {
        let mut c = Converter::params(48000, 1, false, 24);
        let mut out = Vec::new();
        c.push(&[0, 0, 64, 0, 0, 128], 2, &mut out);
        assert_eq!(out, [0.5, 0.5, -1., -1.]);
        out.clear();
        let mut c = Converter::params(44100, 1, false, 16);
        c.silence(441, &mut out);
        assert_eq!(out.len(), 882);
    }
}

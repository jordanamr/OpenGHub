//! G522 ten-band parametric EQ. The playback and LogiVoice features use the
//! same codec. The feature instance and active EQ slot are distinct from the
//! headset's onboard iProfile slot. An EQ update changes the live DSP.

use crate::centurion::Handle;
use crate::hidpp::{Error, Result};
use serde::{Deserialize, Serialize};

const BAND_COUNT: usize = 10;
const BAND_BYTES: usize = 5;
const TABLE_BYTES: usize = BAND_COUNT * BAND_BYTES;
const INSTANCE: u8 = 0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EqTarget {
    Playback,
    Microphone,
}

impl EqTarget {
    fn feature(self) -> u16 {
        match self {
            Self::Playback => 0x020d,
            Self::Microphone => 0x0908,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub frequency: u16,
    pub gain_db: f32,
    pub q: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Equalizer {
    /// Signed whole-dB headroom preceding the band table. Missing values in
    /// older saved profiles preserve the current hardware setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preamp_db: Option<i8>,
    pub bands: [EqBand; BAND_COUNT],
}

impl Equalizer {
    pub(crate) fn validate(&self) -> Result<()> {
        encode_bands(self).map(|_| ())
    }

    /// G HUB's parametric editor calculates headroom for the active curve.
    /// The CLASSIC format evaluates at one log-spaced frequency per graph
    /// pixel, tracking the largest positive response after each band.
    pub fn update_headroom(&mut self, target: EqTarget, viewport_width: u32) -> Result<()> {
        self.validate()?;
        if self.bands.iter().all(|band| band.q == 0.0) {
            // The graphical editor retains the preamp in its card.
            return Ok(());
        }
        let min_hz: f64 = match target {
            EqTarget::Playback => 18.0,
            EqTarget::Microphone => 54.0,
        };
        let width = f64::from(viewport_width.saturating_sub(525).clamp(1, 16_384));
        let pixels_per_decade = width / (48_000_f64.log10() - min_hz.log10());
        let filters: Vec<_> = self
            .bands
            .iter()
            .filter(|b| b.gain_db != 0.0)
            .map(|b| {
                // Audio EQ Cookbook peaking filter. G HUB uses Q=1 for the
                // response of a graphic band when evaluating a mixed curve.
                let omega = std::f64::consts::TAU * f64::from(b.frequency) / 48_000.0;
                let q = if b.q == 0.0 { 1.0 } else { f64::from(b.q) };
                let a = 10_f64.powf(f64::from(b.gain_db) / 40.0);
                let alpha = omega.sin() / (2.0 * q);
                let mid = -2.0 * omega.cos();
                (
                    [1.0 + alpha * a, mid, 1.0 - alpha * a],
                    [1.0 + alpha / a, mid, 1.0 - alpha / a],
                )
            })
            .collect();
        let mut peak = 0.0_f64;
        for pixel in 0..width as u32 {
            let hz = min_hz * 10_f64.powf(f64::from(pixel) / pixels_per_decade);
            if hz > 22_000.0 {
                break;
            }
            let phase = -std::f64::consts::TAU * hz / 48_000.0;
            let (s1, c1) = phase.sin_cos();
            let (s2, c2) = (2.0 * phase).sin_cos();
            let power = |[a, b, c]: [f64; 3]| {
                let real = a + b * c1 + c * c2;
                let imag = b * s1 + c * s2;
                real * real + imag * imag
            };
            let mut response = 0.0;
            for &(num, den) in &filters {
                response += 10.0 * (power(num) / power(den)).log10();
                peak = peak.max(response);
            }
        }
        // The global adjustment is a signed whole-dB byte, truncated toward
        // zero by G HUB's card-to-device encoder.
        self.preamp_db = Some((6.0 - peak).min(0.0) as i8);
        Ok(())
    }
}

fn encode_bands(equalizer: &Equalizer) -> Result<[u8; TABLE_BYTES]> {
    if equalizer.preamp_db.is_some_and(|db| db > 0) {
        return Err(Error::other(
            "EQ headroom must be zero or a negative dB value",
        ));
    }
    let mut table = [0; TABLE_BYTES];
    for (band, bytes) in equalizer
        .bands
        .iter()
        .zip(table.chunks_exact_mut(BAND_BYTES))
    {
        if !(20..=20_000).contains(&band.frequency) {
            return Err(Error::other("EQ frequency must be between 20 and 20000 Hz"));
        }
        if !(-6.0..=6.0).contains(&band.gain_db) {
            return Err(Error::other("EQ gain must be between -6 and +6 dB"));
        }
        // G HUB graphical curves use Q=0. Parametric bandwidth uses
        // quantized Q in steps of 1/32.
        if band.q != 0.0 && !(1.0 / 32.0..=255.0 / 32.0).contains(&band.q) {
            return Err(Error::other(
                "EQ Q must be zero or between 0.03125 and 7.96875",
            ));
        }
        let gain = (120.0 + band.gain_db * 20.0).round() as u16;
        bytes[..2].copy_from_slice(&band.frequency.to_be_bytes());
        bytes[2] = (band.q * 32.0).round() as u8;
        bytes[3..].copy_from_slice(&gain.to_be_bytes());
    }
    Ok(table)
}

fn decode_eq(raw: &[u8]) -> Result<Equalizer> {
    // getCustomEQ returns one signed preamp byte followed by ten bands.
    // Fail on a different layout rather than dropping fields on the next edit.
    if raw.len() != 1 + TABLE_BYTES {
        return Err(Error::Malformed);
    }
    let mut bands = [EqBand {
        frequency: 0,
        gain_db: 0.0,
        q: 0.0,
    }; BAND_COUNT];
    for (band, bytes) in bands.iter_mut().zip(raw[1..].chunks_exact(BAND_BYTES)) {
        let frequency = u16::from_be_bytes([bytes[0], bytes[1]]);
        let gain = u16::from_be_bytes([bytes[3], bytes[4]]);
        if !(20..=20_000).contains(&frequency) || gain > 240 {
            return Err(Error::Malformed);
        }
        *band = EqBand {
            frequency,
            gain_db: (gain as f32 - 120.0) / 20.0,
            q: bytes[2] as f32 / 32.0,
        };
    }
    Ok(Equalizer {
        bands,
        preamp_db: Some(raw[0] as i8),
    })
}

fn active_slot(handle: &mut Handle, target: EqTarget) -> Result<u8> {
    let (_, version) = handle.feature_info(target.feature())?;
    if version != 2 {
        return Err(Error::other(format!(
            "Unsupported G522 EQ feature version {version}"
        )));
    }
    let slot = handle.request(target.feature(), 3, &[INSTANCE])?;
    match slot.as_slice() {
        [slot] => Ok(*slot),
        _ => Err(Error::Malformed),
    }
}

pub fn read_eq(handle: &mut Handle, target: EqTarget) -> Result<Equalizer> {
    let slot = active_slot(handle, target)?;
    let raw = handle.request(target.feature(), 1, &[INSTANCE, slot])?;
    decode_eq(&raw)
}

pub fn write_eq(handle: &mut Handle, target: EqTarget, equalizer: &Equalizer) -> Result<Equalizer> {
    let table = encode_bands(equalizer)?;
    let slot = active_slot(handle, target)?;
    let raw = handle.request(target.feature(), 1, &[INSTANCE, slot])?;
    let current = decode_eq(&raw)?;
    let preamp = equalizer.preamp_db.map(|v| v as u8).unwrap_or(raw[0]);
    if raw[0] == preamp && raw[1..] == table {
        return Ok(current);
    }

    let mut params = vec![INSTANCE, slot, preamp];
    params.extend_from_slice(&table);
    handle.request(target.feature(), 2, &params)?;
    let readback = handle.request(target.feature(), 1, &[INSTANCE, slot])?;
    if readback != params[2..] {
        return Err(Error::other(
            "Headset EQ readback differs from the requested settings",
        ));
    }
    decode_eq(&readback)
}

#[cfg(test)]
mod tests {
    use super::*;

    // getCustomEQ response from the G522 LIGHTSPEED receiver (046d:0b18)
    // with G HUB's Bass Boost playback preset active.
    const BASS_BOOST: [u8; 51] = [
        0, 0, 20, 22, 0, 180, 0, 50, 22, 0, 170, 0, 125, 22, 0, 155, 0, 250, 32, 0, 140, 1, 244,
        22, 0, 120, 3, 232, 22, 0, 120, 9, 196, 22, 0, 120, 19, 136, 22, 0, 120, 39, 16, 22, 0,
        120, 78, 32, 22, 0, 120,
    ];

    #[test]
    fn round_trip_hardware_response() {
        let eq = decode_eq(&BASS_BOOST).unwrap();
        assert_eq!(eq.bands[0].frequency, 20);
        assert_eq!(eq.bands[0].gain_db, 3.0);
        assert_eq!(eq.bands[0].q, 0.6875);
        assert_eq!(eq.bands[3].q, 1.0);
        assert_eq!(eq.bands[9].frequency, 20_000);
        assert_eq!(encode_bands(&eq).unwrap(), BASS_BOOST[1..]);
    }

    #[test]
    fn validates_before_encoding() {
        let mut eq = decode_eq(&BASS_BOOST).unwrap();
        eq.bands[0].gain_db = -6.0;
        eq.bands[1].gain_db = 6.0;
        eq.bands[1].q = 255.0 / 32.0;
        let encoded = encode_bands(&eq).unwrap();
        assert_eq!(&encoded[3..5], &[0, 0]);
        assert_eq!(&encoded[7..10], &[255, 0, 240]);
        eq.bands[1].q = f32::NAN;
        assert!(encode_bands(&eq).is_err());
        eq.bands[1].q = 1.0;
        eq.bands[0].gain_db = 6.1;
        assert!(encode_bands(&eq).is_err());
        assert!(decode_eq(&BASS_BOOST[1..]).is_err());
    }

    #[test]
    fn decodes_graphic_band_and_signed_headroom() {
        let mut raw = BASS_BOOST;
        raw[0] = (-4_i8) as u8;
        raw[3] = 0;
        let curve = decode_eq(&raw).unwrap();
        assert_eq!(curve.preamp_db, Some(-4));
        assert_eq!(curve.bands[0].q, 0.0);
        assert_eq!(encode_bands(&curve).unwrap(), raw[1..]);
    }

    #[test]
    fn computes_the_same_headroom_as_the_g_hub_parametric_editor() {
        let mut eq = decode_eq(&BASS_BOOST).unwrap();
        for band in &mut eq.bands {
            band.gain_db = 0.0;
        }
        eq.update_headroom(EqTarget::Playback, 1250).unwrap();
        assert_eq!(eq.preamp_db, Some(0));
        eq.bands[0] = EqBand {
            frequency: 600,
            gain_db: 6.0,
            q: 7.96875,
        };
        eq.update_headroom(EqTarget::Playback, 1250).unwrap();
        assert_eq!(eq.preamp_db, Some(0));
        eq.bands[1] = EqBand {
            frequency: 605,
            gain_db: 6.0,
            q: 0.0,
        };
        eq.bands[2] = EqBand {
            frequency: 599,
            gain_db: -6.0,
            q: 1.2,
        };
        eq.bands[3] = EqBand {
            frequency: 600,
            gain_db: 1.0,
            q: 3.0,
        };
        // Compared with the editor at the same viewport widths. Its largest
        // intermediate peak occurs before the cut from band 3.
        eq.update_headroom(EqTarget::Playback, 560).unwrap();
        assert_eq!(eq.preamp_db, Some(-1));
        eq.update_headroom(EqTarget::Microphone, 560).unwrap();
        assert_eq!(eq.preamp_db, Some(-2));
        eq.update_headroom(EqTarget::Playback, 1250).unwrap();
        assert_eq!(eq.preamp_db, Some(-5));
        for band in &mut eq.bands {
            band.q = 0.0;
        }
        eq.preamp_db = Some(-3);
        eq.update_headroom(EqTarget::Playback, 1250).unwrap();
        assert_eq!(eq.preamp_db, Some(-3));
    }
}

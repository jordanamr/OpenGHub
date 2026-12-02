//! On-device G522 microphone processing. The master control (0x0900) and
//! its processing blocks have different function numbers for reading state.
//! Field bounds come from the connected headset's GetInfo response.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::centurion::Handle;
use crate::hidpp::{Error, Result};

const MASTER: u16 = 0x0900;
const MIC_GAIN: u16 = 0x0611;

#[derive(Debug, Serialize)]
pub struct VoiceModule {
    pub feature: u16,
    pub name: &'static str,
    pub enabled: bool,
    pub parameters: Vec<VoiceParameter>,
}

#[derive(Debug, Serialize)]
pub struct VoiceParameter {
    pub key: &'static str,
    pub label: &'static str,
    pub value: i32,
    pub min: i32,
    pub max: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VoicePreset {
    pub gain: Option<i32>,
    pub modules: BTreeMap<u16, ModulePreset>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModulePreset {
    pub enabled: Option<bool>,
    pub parameters: BTreeMap<String, i32>,
}

#[derive(Clone, Copy)]
enum WireType {
    SignedByte,
    Byte,
    Word,
}

impl WireType {
    fn width(self) -> usize {
        match self {
            Self::SignedByte | Self::Byte => 1,
            Self::Word => 2,
        }
    }

    fn decode(self, bytes: &[u8]) -> i32 {
        match self {
            Self::SignedByte => i32::from(bytes[0] as i8),
            Self::Byte => i32::from(bytes[0]),
            Self::Word => i32::from(u16::from_be_bytes([bytes[0], bytes[1]])),
        }
    }

    fn encode(self, value: i32, bytes: &mut [u8]) {
        match self {
            Self::SignedByte | Self::Byte => bytes[0] = value as u8,
            Self::Word => bytes.copy_from_slice(&(value as u16).to_be_bytes()),
        }
    }
}

type Field = (&'static str, &'static str, WireType);

use WireType::{Byte, SignedByte, Word};

const ATTACK: Field = ("attack", "Attack (ms)", Word);
const RELEASE: Field = ("release", "Release (ms)", Word);
const THRESHOLD: Field = ("threshold", "Threshold (dB)", SignedByte);
const ATTENUATION: Field = ("attenuation", "Attenuation (dB)", SignedByte);
const FREQUENCY: Field = ("frequency", "Frequency (Hz)", Word);
const DYNAMIC_EQ: &[Field] = &[
    THRESHOLD,
    FREQUENCY,
    ("widthQ", "Bandwidth (Q × 8)", Byte),
    ATTACK,
    RELEASE,
    ATTENUATION,
];

fn layout(feature: u16) -> Result<(&'static str, &'static [Field])> {
    Ok(match feature {
        MASTER => ("Blue VO!CE", &[]),
        0x0901 => (
            "Noise reduction",
            &[
                ("sensitivity", "Sensitivity", Byte),
                RELEASE,
                ("bias", "Bias", Byte),
                ATTENUATION,
            ],
        ),
        0x0902 => (
            "Noise gate",
            &[
                THRESHOLD,
                ATTENUATION,
                ATTACK,
                ("hold", "Hold (ms)", Word),
                RELEASE,
            ],
        ),
        0x0903 => (
            "Compressor",
            &[
                THRESHOLD,
                ATTACK,
                RELEASE,
                ("postGain", "Output gain (dB)", SignedByte),
                ("preGain", "Input gain (dB)", SignedByte),
                ("ratio", "Ratio", Byte),
            ],
        ),
        0x0904 => ("De-esser", DYNAMIC_EQ),
        0x0905 => ("De-popper", DYNAMIC_EQ),
        0x0907 => ("High-pass filter", &[FREQUENCY]),
        _ => return Err(Error::UnsupportedFeature(feature)),
    })
}

fn state(device: &mut Handle, feature: u16) -> Result<bool> {
    let get_state = if feature == MASTER { 0 } else { 1 };
    match device.request(feature, get_state, &[])?.first() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(Error::Malformed),
    }
}

fn parameters(fields: &[Field], raw: &[u8], bounds: &[u8]) -> Result<Vec<VoiceParameter>> {
    let width: usize = fields.iter().map(|field| field.2.width()).sum();
    if raw.len() != width || bounds.len() != 2 * width {
        return Err(Error::Malformed);
    }
    let mut offset = 0;
    let mut result = Vec::with_capacity(fields.len());
    for &(key, label, wire) in fields {
        let next = offset + wire.width();
        let value = wire.decode(&raw[offset..next]);
        let min = wire.decode(&bounds[2 * offset..]);
        let max = wire.decode(&bounds[2 * offset + wire.width()..]);
        if !(min..=max).contains(&value) {
            return Err(Error::Malformed);
        }
        result.push(VoiceParameter {
            key,
            label,
            value,
            min,
            max,
        });
        offset = next;
    }
    Ok(result)
}

pub fn read(device: &mut Handle) -> Result<Vec<VoiceModule>> {
    let mut modules = Vec::new();
    for feature in [MASTER, 0x0907, 0x0901, 0x0902, 0x0903, 0x0904, 0x0905] {
        match device.feature_info(feature) {
            Ok((_, 1)) => {}
            Ok(_) | Err(Error::UnsupportedFeature(_)) => continue,
            Err(error) => return Err(error),
        }
        let (name, fields) = layout(feature)?;
        let enabled = state(device, feature)?;
        let parameters = if fields.is_empty() {
            Vec::new()
        } else {
            let raw = device.request(feature, 3, &[])?;
            let bounds = device.request(feature, 4, &[])?;
            parameters(fields, &raw, &bounds)?
        };
        modules.push(VoiceModule {
            feature,
            name,
            enabled,
            parameters,
        });
    }
    Ok(modules)
}

fn check_version(device: &mut Handle, feature: u16) -> Result<()> {
    if device.feature_info(feature)?.1 != 1 {
        return Err(Error::other("Unsupported microphone feature version"));
    }
    Ok(())
}

pub fn read_gain(device: &mut Handle) -> Result<VoiceParameter> {
    check_version(device, MIC_GAIN)?;
    let bounds = device.request(MIC_GAIN, 0, &[])?;
    let raw = device.request(MIC_GAIN, 1, &[])?;
    let fields = &[("gain", "Microphone gain (dB)", SignedByte)];
    parameters(fields, &raw, &bounds)?
        .pop()
        .ok_or(Error::Malformed)
}

pub fn set_gain(device: &mut Handle, value: i32) -> Result<()> {
    let current = read_gain(device)?;
    if !(current.min..=current.max).contains(&value) {
        return Err(Error::other(format!(
            "Microphone gain must be in {}..={} dB",
            current.min, current.max
        )));
    }
    if current.value != value {
        device.request(MIC_GAIN, 2, &[value as u8])?;
        if device.request(MIC_GAIN, 1, &[])? != [value as u8] {
            return Err(Error::other(
                "The headset did not confirm the requested microphone gain",
            ));
        }
    }
    Ok(())
}

pub fn set_enabled(device: &mut Handle, feature: u16, enabled: bool) -> Result<()> {
    layout(feature)?;
    check_version(device, feature)?;
    if state(device, feature)? == enabled {
        return Ok(());
    }
    let set_state = if feature == MASTER { 1 } else { 0 };
    device.request(feature, set_state, &[u8::from(enabled)])?;
    if state(device, feature)? != enabled {
        return Err(Error::other(
            "The headset did not retain the microphone switch setting",
        ));
    }
    Ok(())
}

fn edit_parameter(
    fields: &[Field],
    raw: &mut [u8],
    bounds: &[u8],
    key: &str,
    value: i32,
) -> Result<()> {
    let current = parameters(fields, raw, bounds)?;
    let mut offset = 0;
    for (field, parameter) in fields.iter().zip(current) {
        let next = offset + field.2.width();
        if parameter.key == key {
            if !(parameter.min..=parameter.max).contains(&value) {
                return Err(Error::other(format!(
                    "{key} must be in {}..={}",
                    parameter.min, parameter.max
                )));
            }
            field.2.encode(value, &mut raw[offset..next]);
            return Ok(());
        }
        offset = next;
    }
    Err(Error::other("Unknown microphone parameter"))
}

pub fn set_parameter(device: &mut Handle, feature: u16, parameter: &str, value: i32) -> Result<()> {
    let (_, fields) = layout(feature)?;
    if fields.is_empty() {
        return Err(Error::other("The master switch has no filter parameters"));
    }
    check_version(device, feature)?;
    let mut raw = device.request(feature, 3, &[])?;
    let bounds = device.request(feature, 4, &[])?;
    let original = raw.clone();
    edit_parameter(fields, &mut raw, &bounds, parameter, value)?;
    if raw != original {
        device.request(feature, 2, &raw)?;
        if device.request(feature, 3, &[])? != raw {
            return Err(Error::other(
                "The headset did not confirm the requested microphone parameters",
            ));
        }
    }
    Ok(())
}

pub fn capture_preset(device: &mut Handle) -> Result<VoicePreset> {
    let gain = Some(read_gain(device)?.value);
    let modules = read(device)?
        .into_iter()
        .map(|module| {
            let parameters = module
                .parameters
                .into_iter()
                .map(|parameter| (parameter.key.to_string(), parameter.value))
                .collect();
            (
                module.feature,
                ModulePreset {
                    enabled: Some(module.enabled),
                    parameters,
                },
            )
        })
        .collect();
    Ok(VoicePreset { gain, modules })
}

pub fn apply_preset(device: &mut Handle, preset: &VoicePreset) -> Result<()> {
    // Validate all requested blocks and construct single-block read/modify/writes
    // before issuing any setters. Partial imports leave unspecified fields alone.
    let mut changes = Vec::new();
    for (&feature, module) in &preset.modules {
        let (_, fields) = layout(feature)?;
        check_version(device, feature)?;
        if module.enabled.is_some() {
            state(device, feature)?;
        }
        if module.parameters.is_empty() {
            continue;
        }
        if fields.is_empty() {
            return Err(Error::other("The master switch has no filter parameters"));
        }
        let original = device.request(feature, 3, &[])?;
        let bounds = device.request(feature, 4, &[])?;
        let mut raw = original.clone();
        for (key, &value) in &module.parameters {
            edit_parameter(fields, &mut raw, &bounds, key, value)?;
        }
        if raw != original {
            changes.push((feature, raw));
        }
    }
    if let Some(value) = preset.gain {
        set_gain(device, value)?;
    }
    for (feature, raw) in changes {
        device.request(feature, 2, &raw)?;
        if device.request(feature, 3, &[])? != raw {
            return Err(Error::other(format!(
                "Microphone feature {feature:#06x} did not confirm its settings"
            )));
        }
    }
    // Apply each processing block's state before switching the whole chain.
    for (&feature, module) in preset.modules.iter().rev() {
        if let Some(enabled) = module.enabled {
            set_enabled(device, feature, enabled)?;
        }
    }
    Ok(())
}

/// Parse the two G HUB profile slots independently, so either order works.
/// Optional protobuf fields absent from a saved card leave the device intact.
pub fn import_card(preset: &mut Option<VoicePreset>, slot: &str, card: &Value) -> Result<()> {
    let mut out = preset.clone().unwrap_or_default();
    match slot {
        "microphone_settings" => {
            let settings = card
                .get("microphoneSettings")
                .and_then(Value::as_object)
                .ok_or(Error::Malformed)?;
            if let Some(value) = settings.get("logiVoiceEnabled") {
                out.modules.entry(MASTER).or_default().enabled =
                    Some(value.as_bool().ok_or(Error::Malformed)?);
            }
            if let Some(gain) = settings
                .get("microphoneGain")
                .and_then(|value| value.get("gain"))
            {
                let normalized = gain
                    .as_f64()
                    .filter(|v| (0.0..=1.0).contains(v))
                    .ok_or(Error::Malformed)?;
                // G HUB stores the G522 v1 -12..+15 dB input control as a 0..1 ratio.
                out.gain = Some((normalized * 27.0 - 12.0).round() as i32);
            }
        }
        "logivoice_preset" => {
            let settings = card
                .get("logivoicePreset")
                .and_then(Value::as_object)
                .ok_or(Error::Malformed)?;
            for (name, feature) in [
                ("noiseReduction", 0x0901),
                ("noiseGate", 0x0902),
                ("compressor", 0x0903),
                ("deesser", 0x0904),
                ("depopper", 0x0905),
                ("hpf", 0x0907),
            ] {
                let Some(block) = settings.get(name) else {
                    continue;
                };
                let object = block.as_object().ok_or(Error::Malformed)?;
                let module = out.modules.entry(feature).or_default();
                if let Some(value) = object.get("state") {
                    module.enabled = Some(match value.as_str() {
                        Some("ENABLED") => true,
                        Some("DISABLED") => false,
                        _ => return Err(Error::Malformed),
                    });
                }
                for &(key, _, _) in layout(feature)?.1 {
                    let Some(value) = object.get(key) else {
                        continue;
                    };
                    let scale = if key == "widthQ" { 8.0 } else { 1.0 };
                    let encoded = value.as_f64().ok_or(Error::Malformed)? * scale;
                    if encoded.fract() != 0.0
                        || !(i32::MIN as f64..=i32::MAX as f64).contains(&encoded)
                    {
                        return Err(Error::Malformed);
                    }
                    module.parameters.insert(key.to_string(), encoded as i32);
                }
            }
        }
        _ => return Err(Error::other("Unknown G522 microphone slot")),
    }
    *preset = Some(out);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // LogiVoice v1 replies read from a G522 with the stock flat mic preset.
    const DEESSER: [u8; 9] = [0xe5, 0x1f, 0x40, 32, 0, 1, 0, 250, 0xf4];
    const BOUNDS: [u8; 18] = [
        0xce, 0, 0x03, 0xe8, 0x27, 0x10, 2, 120, 0, 1, 0, 200, 0, 20, 3, 0xe8, 0xd8, 0,
    ];

    #[test]
    fn edits_one_parameter_with_device_bounds() {
        let fields = layout(0x0904).unwrap().1;
        let mut raw = DEESSER;
        let decoded = parameters(fields, &raw, &BOUNDS).unwrap();
        assert_eq!((decoded[0].min, decoded[0].value), (-50, -27));
        assert_eq!((decoded[1].value, decoded[1].max), (8000, 10000));
        edit_parameter(fields, &mut raw, &BOUNDS, "release", 512).unwrap();
        assert_eq!(raw, [0xe5, 0x1f, 0x40, 32, 0, 1, 2, 0, 0xf4]);
        edit_parameter(fields, &mut raw, &BOUNDS, "attenuation", -35).unwrap();
        assert_eq!(raw[8], 0xdd);
    }

    #[test]
    fn refuses_unknown_fields_and_malformed_or_out_of_range_data() {
        let fields = layout(0x0904).unwrap().1;
        let mut raw = DEESSER;
        assert!(edit_parameter(fields, &mut raw, &BOUNDS, "frequency", 20_000).is_err());
        assert!(edit_parameter(fields, &mut raw, &BOUNDS, "ratio", 2).is_err());
        assert!(edit_parameter(fields, &mut raw, &BOUNDS[..15], "frequency", 5000).is_err());
        assert_eq!(raw, DEESSER);
        assert!(layout(0x0634).is_err());
    }

    #[test]
    fn imports_partial_cards_in_either_order() {
        let mic = serde_json::json!({"microphoneSettings":{
            "logiVoiceEnabled":true,"microphoneGain":{"gain":0.740740716}
        }});
        let filters = serde_json::json!({"logivoicePreset":{
            "deesser":{"state":"ENABLED","widthQ":1.5,"threshold":-27}
        }});
        let mut a = None;
        let mut b = None;
        import_card(&mut a, "microphone_settings", &mic).unwrap();
        import_card(&mut a, "logivoice_preset", &filters).unwrap();
        import_card(&mut b, "logivoice_preset", &filters).unwrap();
        import_card(&mut b, "microphone_settings", &mic).unwrap();
        assert_eq!(a, b);
        let p = a.unwrap();
        assert_eq!(p.gain, Some(8));
        assert_eq!(p.modules[&MASTER].enabled, Some(true));
        assert_eq!(p.modules[&0x0904].parameters["widthQ"], 12);
        assert!(!p.modules[&0x0904].parameters.contains_key("release"));
        let before = b.clone();
        let invalid = serde_json::json!({"logivoicePreset":{"deesser":{"state":"ENABLED","frequency":"wrong"}}});
        assert!(import_card(&mut b, "logivoice_preset", &invalid).is_err());
        assert_eq!(b, before);
    }
}

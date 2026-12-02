use crate::centurion::Handle;
use crate::g522_audio::{self, EqTarget, Equalizer};
use crate::g522_voice::{self, VoiceModule, VoiceParameter};
use crate::hidpp::{Error, Result};
use crate::profiles::{Config, Store};
use crate::state::DeviceManager;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

async fn with_headset<T: Send + 'static>(
    app: AppHandle,
    device_id: String,
    operation: impl FnOnce(&mut Handle) -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<DeviceManager>()
            .with_g522(&device_id, operation)
    })
    .await
    .map_err(|e| Error::other(e.to_string()))?
}

#[tauri::command]
pub async fn get_g522_eq(app: AppHandle, device_id: String, target: EqTarget) -> Result<Equalizer> {
    with_headset(app, device_id, move |h| g522_audio::read_eq(h, target)).await
}

#[tauri::command]
pub async fn set_g522_eq(
    app: AppHandle,
    device_id: String,
    target: EqTarget,
    mut eq: Equalizer,
    viewport_width: u32,
) -> Result<Equalizer> {
    eq.update_headroom(target, viewport_width)?;
    with_headset(app, device_id, move |h| {
        g522_audio::write_eq(h, target, &eq)
    })
    .await
}

#[derive(Serialize)]
pub struct Voice {
    gain: VoiceParameter,
    modules: Vec<VoiceModule>,
}

#[tauri::command]
pub async fn get_g522_voice(app: AppHandle, device_id: String) -> Result<Voice> {
    with_headset(app, device_id, |h| {
        Ok(Voice {
            gain: g522_voice::read_gain(h)?,
            modules: g522_voice::read(h)?,
        })
    })
    .await
}

#[tauri::command]
pub async fn set_g522_voice_switch(
    app: AppHandle,
    device_id: String,
    feature: u16,
    enabled: bool,
) -> Result<()> {
    with_headset(app, device_id, move |h| {
        g522_voice::set_enabled(h, feature, enabled)
    })
    .await
}

#[tauri::command]
pub async fn set_g522_voice_parameter(
    app: AppHandle,
    device_id: String,
    feature: u16,
    parameter: String,
    value: i32,
) -> Result<()> {
    with_headset(app, device_id, move |h| {
        g522_voice::set_parameter(h, feature, &parameter, value)
    })
    .await
}

#[tauri::command]
pub async fn set_g522_gain(app: AppHandle, device_id: String, value: i32) -> Result<()> {
    with_headset(app, device_id, move |h| g522_voice::set_gain(h, value)).await
}

#[tauri::command]
pub async fn capture_g522_profile(
    app: AppHandle,
    device_id: String,
    profile_id: String,
) -> Result<Config> {
    let (playback, mic, voice) = with_headset(app.clone(), device_id.clone(), |h| {
        Ok((
            g522_audio::read_eq(h, EqTarget::Playback)?,
            g522_audio::read_eq(h, EqTarget::Microphone)?,
            g522_voice::capture_preset(h)?,
        ))
    })
    .await?;
    let store = app.state::<Store>();
    store.update(|cfg| -> Result<()> {
        let profile = cfg
            .profiles
            .iter_mut()
            .find(|p| p.id == profile_id)
            .ok_or_else(|| Error::other("The selected profile no longer exists"))?;
        let saved = profile.devices.entry(device_id).or_default();
        saved.g522_playback_eq = Some(playback);
        saved.g522_microphone_eq = Some(mic);
        saved.g522_voice = Some(voice);
        Ok(())
    })??;
    let cfg = store.get();
    let _ = app.emit(crate::commands::EVENT_CONFIG_CHANGED, &cfg);
    Ok(cfg)
}

#[tauri::command]
pub async fn apply_g522_profile(
    app: AppHandle,
    device_id: String,
    profile_id: String,
) -> Result<()> {
    let config = app.state::<Store>().get();
    let saved = config
        .profiles
        .iter()
        .find(|p| p.id == profile_id)
        .and_then(|p| p.devices.get(&device_id))
        .ok_or_else(|| Error::other("No G522 settings in this profile"))?;
    let playback = saved.g522_playback_eq.clone();
    let mic = saved.g522_microphone_eq.clone();
    let voice = saved.g522_voice.clone();
    if playback.is_none() && mic.is_none() && voice.is_none() {
        return Err(Error::other("No audio settings in this profile"));
    }
    for eq in playback.iter().chain(mic.iter()) {
        eq.validate()?;
    }
    with_headset(app, device_id, move |h| {
        // Keep the receiver lock from the initial reads through verification.
        // An imported profile can contain only a subset of the audio controls.
        let old_playback = playback
            .as_ref()
            .map(|_| g522_audio::read_eq(h, EqTarget::Playback))
            .transpose()?;
        let old_mic = mic
            .as_ref()
            .map(|_| g522_audio::read_eq(h, EqTarget::Microphone))
            .transpose()?;
        let old_voice = voice
            .as_ref()
            .map(|_| g522_voice::capture_preset(h))
            .transpose()?;
        let applied = (|| -> Result<()> {
            if let Some(eq) = &playback {
                g522_audio::write_eq(h, EqTarget::Playback, eq)?;
            }
            if let Some(eq) = &mic {
                g522_audio::write_eq(h, EqTarget::Microphone, eq)?;
            }
            if let Some(preset) = &voice {
                g522_voice::apply_preset(h, preset)?;
            }
            Ok(())
        })();
        if let Err(cause) = applied {
            let mut failed = Vec::new();
            if let Some(preset) = old_voice {
                if g522_voice::apply_preset(h, &preset).is_err() {
                    failed.push("voice processing");
                }
            }
            for (target, eq, label) in [
                (EqTarget::Microphone, old_mic, "microphone EQ"),
                (EqTarget::Playback, old_playback, "playback EQ"),
            ] {
                if let Some(eq) = eq {
                    if g522_audio::write_eq(h, target, &eq).is_err() {
                        failed.push(label);
                    }
                }
            }
            return Err(if failed.is_empty() {
                cause
            } else {
                Error::other(format!(
                    "{cause}. Reconnect and check {}. Restoration could not be verified.",
                    failed.join(", ")
                ))
            });
        }
        Ok(())
    })
    .await
}

/// iProfile v4 returns a profile count followed by the settings checksum,
/// also stored by G HUB in its IPROFILE_SETTINGS card.
#[derive(Serialize)]
pub struct HeadsetProfile {
    name: String,
    index: u8,
    count: u8,
    checksum: u32,
}

#[tauri::command]
pub async fn get_g522_profile(app: AppHandle, device_id: String) -> Result<HeadsetProfile> {
    with_headset(app, device_id, |h| {
        let feature = 0x0004;
        if h.feature_info(feature)?.1 != 4 {
            return Err(Error::other("Unsupported headset profile format"));
        }
        let info = h.request(feature, 0, &[])?;
        let [count, checksum @ ..] = info.as_slice() else {
            return Err(Error::Malformed);
        };
        let checksum = u32::from_be_bytes(checksum.try_into().map_err(|_| Error::Malformed)?);
        let active = h.request(feature, 1, &[])?;
        let [index] = active.as_slice() else {
            return Err(Error::Malformed);
        };
        if index >= count {
            return Err(Error::Malformed);
        }
        let reply = h.request(feature, 7, &[*index])?;
        let [len, bytes @ ..] = reply.as_slice() else {
            return Err(Error::Malformed);
        };
        if usize::from(*len) != bytes.len() {
            return Err(Error::Malformed);
        }
        let name = String::from_utf8_lossy(bytes).into_owned();
        Ok(HeadsetProfile {
            name,
            index: *index,
            count: *count,
            checksum,
        })
    })
    .await
}

use crate::audio::windows::active_win::{foreground_process_name, process_exe_name};
use crate::audio::windows::com_guard::CoTaskMemString;
use crate::audio::{
    AudioError, AudioSessionInfo, AudioTarget, VolumeState, apply_volume_delta, clamp_volume,
    process_names_match, strip_exe_suffix, volume_to_percent,
};
use std::collections::{BTreeMap, HashMap};
use std::ptr;
use windows::Win32::Foundation::S_OK;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2,
    IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
    eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::{Error as WinError, Interface};

struct AppSessionHandle {
    process_name: String,
    display_name: Option<String>,
    is_active: bool,
    volume_ctrl: ISimpleAudioVolume,
}

#[derive(Debug, Clone)]
enum ResolvedTarget {
    Master,
    Process {
        process_name: String,
        from_active_window: bool,
    },
}

fn map_win_err(context: &'static str, err: WinError) -> AudioError {
    AudioError::WindowsApi {
        context,
        code: err.code().0 as u32,
        message: err.message(),
    }
}

fn default_render_device() -> Result<IMMDevice, AudioError> {
    // SAFETY: COM MTA is initialized on this thread via `ComGuard`; `MMDeviceEnumerator`
    // is a documented in-proc/out-of-proc COM class returning `IMMDeviceEnumerator`.
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| map_win_err("CoCreateInstance(MMDeviceEnumerator)", e))?;

    // SAFETY: `enumerator` is a valid COM interface pointer.
    unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }
        .or_else(|_| {
            // SAFETY: `enumerator` remains a valid COM interface pointer for fallback lookup.
            unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        })
        .map_err(|e| {
            AudioError::NoDefaultDevice(format!("0x{:08X}: {}", e.code().0 as u32, e.message()))
        })
}

fn activate_endpoint_volume(device: &IMMDevice) -> Result<IAudioEndpointVolume, AudioError> {
    // SAFETY: `device` is a valid `IMMDevice` for the default render endpoint.
    unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }
        .map_err(|e| map_win_err("IMMDevice::Activate(IAudioEndpointVolume)", e))
}

fn read_master_state(endpoint: &IAudioEndpointVolume) -> Result<(f32, bool), AudioError> {
    // SAFETY: `endpoint` is a valid `IAudioEndpointVolume`.
    let vol = unsafe { endpoint.GetMasterVolumeLevelScalar() }
        .map_err(|e| map_win_err("IAudioEndpointVolume::GetMasterVolumeLevelScalar", e))?;
    // SAFETY: `endpoint` is a valid `IAudioEndpointVolume`.
    let muted = unsafe { endpoint.GetMute() }
        .map_err(|e| map_win_err("IAudioEndpointVolume::GetMute", e))?
        .as_bool();
    Ok((clamp_volume(vol), muted))
}

fn enumerate_app_sessions(device: &IMMDevice) -> Result<Vec<AppSessionHandle>, AudioError> {
    // SAFETY: `device` is a valid `IMMDevice`.
    let mgr: IAudioSessionManager2 =
        unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) }
            .map_err(|e| map_win_err("IMMDevice::Activate(IAudioSessionManager2)", e))?;

    // SAFETY: `mgr` is a valid `IAudioSessionManager2`.
    let enumerator = unsafe { mgr.GetSessionEnumerator() }
        .map_err(|e| map_win_err("IAudioSessionManager2::GetSessionEnumerator", e))?;

    // SAFETY: `enumerator` is a valid `IAudioSessionEnumerator`.
    let count = unsafe { enumerator.GetCount() }
        .map_err(|e| map_win_err("IAudioSessionEnumerator::GetCount", e))?;

    let mut pid_cache: HashMap<u32, Option<String>> = HashMap::new();
    let mut sessions = Vec::new();

    for idx in 0..count {
        // SAFETY: `idx` is within `0..count`.
        let Ok(ctrl) = (unsafe { enumerator.GetSession(idx) }) else {
            continue;
        };

        let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        let Ok(volume_ctrl) = ctrl.cast::<ISimpleAudioVolume>() else {
            continue;
        };

        // SAFETY: `ctrl2` is a valid `IAudioSessionControl2`.
        let state = match unsafe { ctrl2.GetState() } {
            Ok(s) => s,
            Err(_) => continue,
        };
        if state == AudioSessionStateExpired {
            continue;
        }

        // SAFETY: `ctrl2` is a valid `IAudioSessionControl2`.
        if unsafe { ctrl2.IsSystemSoundsSession() } == S_OK {
            continue;
        }

        // SAFETY: `ctrl2` is a valid `IAudioSessionControl2`.
        let pid = match unsafe { ctrl2.GetProcessId() } {
            Ok(p) if p != 0 => p,
            _ => continue,
        };

        let process_name = match pid_cache.get(&pid) {
            Some(cached) => cached.clone(),
            None => {
                let resolved = process_exe_name(pid);
                pid_cache.insert(pid, resolved.clone());
                resolved
            }
        };

        let Some(process_name) = process_name else {
            continue;
        };

        // SAFETY: `ctrl2` is a valid `IAudioSessionControl2`; `GetDisplayName` allocates a
        // COM task-memory UTF-16 string freed by `CoTaskMemString`.
        let display_name = unsafe { ctrl2.GetDisplayName() }
            .ok()
            .and_then(|pwstr| CoTaskMemString(pwstr).to_string_lossy())
            .filter(|name| !name.starts_with('@'));

        sessions.push(AppSessionHandle {
            process_name,
            display_name,
            is_active: state == AudioSessionStateActive,
            volume_ctrl,
        });
    }

    Ok(sessions)
}

fn read_session_volume(ctrl: &ISimpleAudioVolume) -> Result<(f32, bool), AudioError> {
    // SAFETY: `ctrl` is a valid `ISimpleAudioVolume`.
    let vol = unsafe { ctrl.GetMasterVolume() }
        .map_err(|e| map_win_err("ISimpleAudioVolume::GetMasterVolume", e))?;
    // SAFETY: `ctrl` is a valid `ISimpleAudioVolume`.
    let muted = unsafe { ctrl.GetMute() }
        .map_err(|e| map_win_err("ISimpleAudioVolume::GetMute", e))?
        .as_bool();
    Ok((clamp_volume(vol), muted))
}

fn resolve_target(target: &AudioTarget) -> Result<ResolvedTarget, AudioError> {
    match target {
        AudioTarget::Master => Ok(ResolvedTarget::Master),
        AudioTarget::ActiveWindow => {
            let exe = foreground_process_name().ok_or(AudioError::NoForegroundWindow)?;
            Ok(ResolvedTarget::Process {
                process_name: exe,
                from_active_window: true,
            })
        }
        AudioTarget::Process(name) => {
            if name.trim().is_empty() {
                return Err(AudioError::SessionNotFound(String::new()));
            }
            Ok(ResolvedTarget::Process {
                process_name: name.clone(),
                from_active_window: false,
            })
        }
    }
}

fn matching_sessions<'a>(
    all: &'a [AppSessionHandle],
    target_process: &str,
) -> Vec<&'a AppSessionHandle> {
    all.iter()
        .filter(|s| process_names_match(&s.process_name, target_process))
        .collect()
}

fn pick_primary_session<'a>(matches: &[&'a AppSessionHandle]) -> Option<&'a AppSessionHandle> {
    matches
        .iter()
        .copied()
        .find(|s| s.is_active)
        .or_else(|| matches.first().copied())
}

fn build_process_state(
    target_process: &str,
    from_active_window: bool,
    matches: &[&AppSessionHandle],
    volume: f32,
    muted: bool,
) -> VolumeState {
    let resolved_name = matches
        .first()
        .map(|s| s.process_name.clone())
        .unwrap_or_else(|| target_process.to_owned());

    let short = strip_exe_suffix(&resolved_name);
    let target_label = if from_active_window {
        format!("Active: {short}")
    } else {
        short.to_owned()
    };

    VolumeState {
        target_label,
        resolved_process: Some(resolved_name),
        volume: clamp_volume(volume),
        muted,
    }
}

pub fn get_state(target: &AudioTarget) -> Result<VolumeState, AudioError> {
    let resolved = resolve_target(target)?;
    let device = default_render_device()?;

    match resolved {
        ResolvedTarget::Master => {
            let endpoint = activate_endpoint_volume(&device)?;
            let (volume, muted) = read_master_state(&endpoint)?;
            Ok(VolumeState {
                target_label: "Master".to_owned(),
                resolved_process: None,
                volume,
                muted,
            })
        }
        ResolvedTarget::Process {
            process_name,
            from_active_window,
        } => {
            let sessions = enumerate_app_sessions(&device)?;
            let matches = matching_sessions(&sessions, &process_name);
            let primary = pick_primary_session(&matches)
                .ok_or_else(|| AudioError::SessionNotFound(process_name.clone()))?;
            let (volume, muted) = read_session_volume(&primary.volume_ctrl)?;
            Ok(build_process_state(
                &process_name,
                from_active_window,
                &matches,
                volume,
                muted,
            ))
        }
    }
}

pub fn adjust_volume(target: &AudioTarget, delta: f32) -> Result<VolumeState, AudioError> {
    let resolved = resolve_target(target)?;
    let device = default_render_device()?;

    match resolved {
        ResolvedTarget::Master => {
            let endpoint = activate_endpoint_volume(&device)?;
            let (current, muted) = read_master_state(&endpoint)?;
            let next = apply_volume_delta(current, delta);
            // SAFETY: `endpoint` is a valid `IAudioEndpointVolume`; event context GUID may be null.
            unsafe { endpoint.SetMasterVolumeLevelScalar(next, ptr::null()) }
                .map_err(|e| map_win_err("IAudioEndpointVolume::SetMasterVolumeLevelScalar", e))?;
            Ok(VolumeState {
                target_label: "Master".to_owned(),
                resolved_process: None,
                volume: next,
                muted,
            })
        }
        ResolvedTarget::Process {
            process_name,
            from_active_window,
        } => {
            let sessions = enumerate_app_sessions(&device)?;
            let matches = matching_sessions(&sessions, &process_name);
            let primary = pick_primary_session(&matches)
                .ok_or_else(|| AudioError::SessionNotFound(process_name.clone()))?;
            let (current, muted) = read_session_volume(&primary.volume_ctrl)?;
            let next = apply_volume_delta(current, delta);

            let mut applied = false;
            let mut last_err = None;
            for s in &matches {
                // SAFETY: `s.volume_ctrl` is a valid `ISimpleAudioVolume`; GUID may be null.
                match unsafe { s.volume_ctrl.SetMasterVolume(next, ptr::null()) } {
                    Ok(()) => applied = true,
                    Err(e) => {
                        last_err = Some(map_win_err("ISimpleAudioVolume::SetMasterVolume", e));
                    }
                }
            }
            if !applied {
                return Err(last_err
                    .unwrap_or_else(|| AudioError::SessionNotFound(process_name.clone())));
            }

            Ok(build_process_state(
                &process_name,
                from_active_window,
                &matches,
                next,
                muted,
            ))
        }
    }
}

pub fn set_volume(target: &AudioTarget, level: f32) -> Result<VolumeState, AudioError> {
    let resolved = resolve_target(target)?;
    let device = default_render_device()?;
    let target_level = clamp_volume(level);

    match resolved {
        ResolvedTarget::Master => {
            let endpoint = activate_endpoint_volume(&device)?;
            let (_, muted) = read_master_state(&endpoint)?;
            // SAFETY: `endpoint` is a valid `IAudioEndpointVolume`; event context GUID may be null.
            unsafe { endpoint.SetMasterVolumeLevelScalar(target_level, ptr::null()) }
                .map_err(|e| map_win_err("IAudioEndpointVolume::SetMasterVolumeLevelScalar", e))?;
            Ok(VolumeState {
                target_label: "Master".to_owned(),
                resolved_process: None,
                volume: target_level,
                muted,
            })
        }
        ResolvedTarget::Process {
            process_name,
            from_active_window,
        } => {
            let sessions = enumerate_app_sessions(&device)?;
            let matches = matching_sessions(&sessions, &process_name);
            let primary = pick_primary_session(&matches)
                .ok_or_else(|| AudioError::SessionNotFound(process_name.clone()))?;
            let (_, muted) = read_session_volume(&primary.volume_ctrl)?;

            let mut applied = false;
            let mut last_err = None;
            for s in &matches {
                // SAFETY: `s.volume_ctrl` is a valid `ISimpleAudioVolume`; GUID may be null.
                match unsafe { s.volume_ctrl.SetMasterVolume(target_level, ptr::null()) } {
                    Ok(()) => applied = true,
                    Err(e) => {
                        last_err = Some(map_win_err("ISimpleAudioVolume::SetMasterVolume", e));
                    }
                }
            }
            if !applied {
                return Err(last_err
                    .unwrap_or_else(|| AudioError::SessionNotFound(process_name.clone())));
            }

            Ok(build_process_state(
                &process_name,
                from_active_window,
                &matches,
                target_level,
                muted,
            ))
        }
    }
}

pub fn toggle_mute(target: &AudioTarget) -> Result<VolumeState, AudioError> {
    let resolved = resolve_target(target)?;
    let device = default_render_device()?;

    match resolved {
        ResolvedTarget::Master => {
            let endpoint = activate_endpoint_volume(&device)?;
            let (volume, current_muted) = read_master_state(&endpoint)?;
            let next_muted = !current_muted;
            // SAFETY: `endpoint` is a valid `IAudioEndpointVolume`; event context GUID may be null.
            unsafe { endpoint.SetMute(next_muted, ptr::null()) }
                .map_err(|e| map_win_err("IAudioEndpointVolume::SetMute", e))?;
            Ok(VolumeState {
                target_label: "Master".to_owned(),
                resolved_process: None,
                volume,
                muted: next_muted,
            })
        }
        ResolvedTarget::Process {
            process_name,
            from_active_window,
        } => {
            let sessions = enumerate_app_sessions(&device)?;
            let matches = matching_sessions(&sessions, &process_name);
            let primary = pick_primary_session(&matches)
                .ok_or_else(|| AudioError::SessionNotFound(process_name.clone()))?;
            let (volume, current_muted) = read_session_volume(&primary.volume_ctrl)?;
            let next_muted = !current_muted;

            let mut applied = false;
            let mut last_err = None;
            for s in &matches {
                // SAFETY: `s.volume_ctrl` is a valid `ISimpleAudioVolume`; GUID may be null.
                match unsafe { s.volume_ctrl.SetMute(next_muted, ptr::null()) } {
                    Ok(()) => applied = true,
                    Err(e) => {
                        last_err = Some(map_win_err("ISimpleAudioVolume::SetMute", e));
                    }
                }
            }
            if !applied {
                return Err(last_err
                    .unwrap_or_else(|| AudioError::SessionNotFound(process_name.clone())));
            }

            Ok(build_process_state(
                &process_name,
                from_active_window,
                &matches,
                volume,
                next_muted,
            ))
        }
    }
}

pub fn list_sessions() -> Result<Vec<AudioSessionInfo>, AudioError> {
    let device = default_render_device()?;
    let raw_sessions = enumerate_app_sessions(&device)?;

    struct Aggregate {
        display_name: Option<String>,
        session_count: usize,
        volume_percent: u8,
        muted: bool,
        is_active: bool,
        has_active_reading: bool,
    }

    let mut grouped: BTreeMap<String, Aggregate> = BTreeMap::new();
    for s in raw_sessions {
        let Ok((vol, muted)) = read_session_volume(&s.volume_ctrl) else {
            continue;
        };
        let pct = volume_to_percent(vol);
        let key = s.process_name.clone();

        grouped
            .entry(key)
            .and_modify(|agg| {
                agg.session_count += 1;
                if agg.display_name.is_none() {
                    agg.display_name = s.display_name.clone();
                }
                if s.is_active && !agg.has_active_reading {
                    agg.volume_percent = pct;
                    agg.muted = muted;
                    agg.has_active_reading = true;
                }
                agg.is_active |= s.is_active;
            })
            .or_insert(Aggregate {
                display_name: s.display_name,
                session_count: 1,
                volume_percent: pct,
                muted,
                is_active: s.is_active,
                has_active_reading: s.is_active,
            });
    }

    let mut result: Vec<AudioSessionInfo> = grouped
        .into_iter()
        .map(|(process_name, agg)| AudioSessionInfo {
            process_name,
            display_name: agg.display_name,
            session_count: agg.session_count,
            volume_percent: agg.volume_percent,
            muted: agg.muted,
            is_active: agg.is_active,
        })
        .collect();

    // Active audio streams first, then alphabetical by process name.
    result.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| a.process_name.cmp(&b.process_name))
    });

    Ok(result)
}

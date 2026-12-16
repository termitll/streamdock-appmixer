use crate::audio::{AudioError, AudioTarget, VolumeState};
use crate::media::{MediaError, MediaState, PlaybackStatus};
use crate::state::store::{ActionKind, MediaSettings, RenderedState};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;

const ARC_RADIUS: f32 = 38.0;
const FULL_CIRCUMFERENCE: f32 = 2.0 * std::f32::consts::PI * ARC_RADIUS;
const SWEEP_270_LENGTH: f32 = FULL_CIRCUMFERENCE * 0.75; // 270 deg = 179.07

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedbackStatus {
    Online {
        label: String,
        percent: u8,
        muted: bool,
        is_active_mode: bool,
    },
    Offline {
        label: String,
    },
}

impl FeedbackStatus {
    pub fn from_result(target: &AudioTarget, result: &Result<VolumeState, AudioError>) -> Self {
        match result {
            Ok(state) => Self::Online {
                label: state.target_label.clone(),
                percent: state.percent(),
                muted: state.muted,
                is_active_mode: matches!(target, AudioTarget::ActiveWindow),
            },
            Err(_) => {
                let label = match target {
                    AudioTarget::ActiveWindow => "Active: --".to_owned(),
                    _ => target.display_label(),
                };
                Self::Offline { label }
            }
        }
    }
}

pub struct RenderedFeedback {
    pub state: RenderedState,
    pub image_data_uri: String,
}

pub fn render_feedback(status: &FeedbackStatus) -> RenderedFeedback {
    let (title, hash_key, svg) = match status {
        FeedbackStatus::Online {
            label,
            percent,
            muted,
            is_active_mode,
        } => {
            let short_label = truncate_chars(label, 13);
            let title = if *muted {
                format!("{short_label}\nMUTE ({percent}%)")
            } else {
                format!("{short_label}\n{percent}%")
            };
            let hash_key = format!("on:{short_label}:{percent}:{muted}:{is_active_mode}");
            let badge = if *is_active_mode {
                truncate_chars(label.strip_prefix("Active: ").unwrap_or(label), 12)
            } else {
                truncate_chars(label, 12)
            };
            let svg = build_volume_svg(*percent, *muted, false, &badge);
            (title, hash_key, svg)
        }
        FeedbackStatus::Offline { label } => {
            let short_label = truncate_chars(label, 13);
            let title = format!("{short_label}\n--");
            let hash_key = format!("off:{short_label}");
            let svg = build_volume_svg(0, false, true, &truncate_chars(label, 12));
            (title, hash_key, svg)
        }
    };

    encode_svg_feedback(title, hash_key, &svg)
}

pub fn render_media_feedback(
    kind: ActionKind,
    settings: &MediaSettings,
    result: &Result<MediaState, MediaError>,
) -> RenderedFeedback {
    let state = match result {
        Ok(s) => s.clone(),
        Err(_) => MediaState::default(),
    };

    let progress_pct: Option<u8> = match (state.position_secs, state.duration_secs) {
        (Some(pos), Some(dur)) if dur > 0 => {
            Some(((pos.min(dur) as f64 / dur as f64) * 100.0).round() as u8)
        }
        _ => None,
    };

    let app_or_target = if state.session_found && !state.label.is_empty() {
        state.label.clone()
    } else if settings.target == "auto" {
        "Media".to_owned()
    } else {
        settings.target.clone()
    };

    let time_str = match (state.position_secs, state.duration_secs) {
        (Some(pos), Some(dur)) if dur > 0 => Some(format!("{}/{}", fmt_mmss(pos), fmt_mmss(dur))),
        (Some(pos), _) => Some(fmt_mmss(pos)),
        _ => None,
    };

    match kind {
        ActionKind::PlayPause => {
            let is_playing = state.status == PlaybackStatus::Playing;
            let track_label = state
                .title
                .as_deref()
                .filter(|t| !t.is_empty())
                .unwrap_or(&app_or_target);
            let badge = truncate_chars(track_label, 12);
            let title = match (&time_str, is_playing) {
                (Some(t), true) => format!("{}\n{t}", truncate_chars(track_label, 12)),
                (Some(t), false) => format!("Paused\n{t}"),
                (None, true) => format!("Playing\n{}", truncate_chars(&app_or_target, 12)),
                (None, false) => format!("Play\n{}", truncate_chars(&app_or_target, 12)),
            };
            let hash_key = format!(
                "pp:{}:{}:{}:{:?}",
                is_playing,
                progress_pct.unwrap_or(255),
                badge,
                time_str
            );
            let svg = build_play_pause_svg(is_playing, state.session_found, progress_pct, &badge);
            encode_svg_feedback(title, hash_key, &svg)
        }
        ActionKind::PrevTrack => {
            let badge = truncate_chars(&app_or_target, 12);
            let title = if settings.target == "auto" {
                "Prev".to_owned()
            } else {
                format!("Prev\n{badge}")
            };
            let hash_key = format!("prev:{badge}:{}", state.session_found);
            let svg = build_skip_svg(false, state.session_found, &badge);
            encode_svg_feedback(title, hash_key, &svg)
        }
        ActionKind::NextTrack => {
            let badge = truncate_chars(&app_or_target, 12);
            let title = if settings.target == "auto" {
                "Next".to_owned()
            } else {
                format!("Next\n{badge}")
            };
            let hash_key = format!("next:{badge}:{}", state.session_found);
            let svg = build_skip_svg(true, state.session_found, &badge);
            encode_svg_feedback(title, hash_key, &svg)
        }
        ActionKind::SeekBackward => {
            let step_str = format!("-{}s", settings.seek_seconds);
            let badge = time_str
                .as_deref()
                .map(|t| truncate_chars(t, 12))
                .unwrap_or_else(|| truncate_chars(&app_or_target, 12));
            let title = match &time_str {
                Some(t) => format!("{step_str}\n{t}"),
                None => step_str.clone(),
            };
            let hash_key = format!("seekb:{step_str}:{badge}:{}", state.session_found);
            let svg = build_seek_svg(false, &step_str, state.session_found, &badge);
            encode_svg_feedback(title, hash_key, &svg)
        }
        ActionKind::SeekForward => {
            let step_str = format!("+{}s", settings.seek_seconds);
            let badge = time_str
                .as_deref()
                .map(|t| truncate_chars(t, 12))
                .unwrap_or_else(|| truncate_chars(&app_or_target, 12));
            let title = match &time_str {
                Some(t) => format!("{step_str}\n{t}"),
                None => step_str.clone(),
            };
            let hash_key = format!("seekf:{step_str}:{badge}:{}", state.session_found);
            let svg = build_seek_svg(true, &step_str, state.session_found, &badge);
            encode_svg_feedback(title, hash_key, &svg)
        }
        ActionKind::Volume => encode_svg_feedback(
            "Volume".to_owned(),
            "vol".to_owned(),
            &build_volume_svg(0, false, true, "Volume"),
        ),
    }
}

fn encode_svg_feedback(title: String, image_hash_key: String, svg: &str) -> RenderedFeedback {
    let b64 = BASE64_STANDARD.encode(svg.as_bytes());
    let image_data_uri = format!("data:image/svg+xml;base64,{b64}");

    RenderedFeedback {
        state: RenderedState {
            title,
            image_hash_key,
        },
        image_data_uri,
    }
}

fn fmt_mmss(total_secs: u64) -> String {
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

fn build_volume_svg(percent: u8, muted: bool, offline: bool, badge: &str) -> String {
    let pct = percent.min(100);
    let fill_len = SWEEP_270_LENGTH * (pct as f32 / 100.0);

    let accent_color = if offline {
        "#475569"
    } else if muted {
        "#f43f5e"
    } else {
        "#22d3ee"
    };

    let center_text = if offline {
        "--".to_owned()
    } else if muted {
        "MUTE".to_owned()
    } else {
        format!("{pct}%")
    };

    let center_color = if offline {
        "#64748b"
    } else if muted {
        "#fb7185"
    } else {
        "#f8fafc"
    };

    let center_font_size = if muted && !offline { 19 } else { 24 };

    let fill_arc = if !offline && pct > 0 {
        format!(
            r#"<circle cx="72" cy="56" r="{ARC_RADIUS}" fill="none" stroke="{accent_color}" stroke-width="10" stroke-linecap="round" stroke-dasharray="{fill_len:.2} {FULL_CIRCUMFERENCE:.2}" transform="rotate(135 72 56)"/>"#
        )
    } else {
        String::new()
    };

    let escaped_badge = escape_xml(badge);

    format!(
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144">"##,
            r##"<rect x="4" y="4" width="136" height="136" rx="18" fill="#12161f" stroke="#232a38" stroke-width="2"/>"##,
            r##"<circle cx="72" cy="56" r="{r}" fill="none" stroke="#263042" stroke-width="10" stroke-linecap="round" stroke-dasharray="{track:.2} {circ:.2}" transform="rotate(135 72 56)"/>"##,
            r##"{fill_arc}"##,
            r##"<text x="72" y="63" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-size="{center_font_size}" font-weight="700" fill="{center_color}">{center_text}</text>"##,
            r##"<text x="72" y="106" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-size="12" font-weight="600" fill="#94a3b8">{escaped_badge}</text>"##,
            r##"</svg>"##
        ),
        r = ARC_RADIUS,
        track = SWEEP_270_LENGTH,
        circ = FULL_CIRCUMFERENCE,
        fill_arc = fill_arc,
        center_font_size = center_font_size,
        center_color = center_color,
        center_text = center_text,
        escaped_badge = escaped_badge,
    )
}

fn build_play_pause_svg(
    is_playing: bool,
    online: bool,
    progress_pct: Option<u8>,
    badge: &str,
) -> String {
    let accent = if !online {
        "#475569"
    } else if is_playing {
        "#10b981"
    } else {
        "#38bdf8"
    };

    let progress_arc = match progress_pct {
        Some(pct) if online && pct > 0 => {
            let fill_len = FULL_CIRCUMFERENCE * (pct.min(100) as f32 / 100.0);
            format!(
                r#"<circle cx="72" cy="54" r="{ARC_RADIUS}" fill="none" stroke="{accent}" stroke-width="7" stroke-linecap="round" stroke-dasharray="{fill_len:.2} {FULL_CIRCUMFERENCE:.2}" transform="rotate(-90 72 54)"/>"#
            )
        }
        _ => String::new(),
    };

    let glyph = if is_playing {
        // Pause bars
        r##"<rect x="57" y="38" width="10" height="32" rx="3" fill="#f8fafc"/><rect x="77" y="38" width="10" height="32" rx="3" fill="#f8fafc"/>"##.to_owned()
    } else {
        // Play triangle
        format!(r##"<polygon points="61,36 61,72 91,54" fill="{accent}"/>"##)
    };

    let escaped_badge = escape_xml(badge);

    format!(
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144">"##,
            r##"<rect x="4" y="4" width="136" height="136" rx="18" fill="#12161f" stroke="#232a38" stroke-width="2"/>"##,
            r##"<circle cx="72" cy="54" r="{r}" fill="none" stroke="#263042" stroke-width="7"/>"##,
            r##"{progress_arc}"##,
            r##"{glyph}"##,
            r##"<text x="72" y="108" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-size="12" font-weight="600" fill="#94a3b8">{escaped_badge}</text>"##,
            r##"</svg>"##
        ),
        r = ARC_RADIUS,
        progress_arc = progress_arc,
        glyph = glyph,
        escaped_badge = escaped_badge,
    )
}

fn build_skip_svg(is_next: bool, online: bool, badge: &str) -> String {
    let accent = if online { "#38bdf8" } else { "#94a3b8" };
    let glyph = if is_next {
        // Next track: two right triangles + vertical bar
        format!(
            r##"<polygon points="40,36 40,72 64,54" fill="#f8fafc"/><polygon points="62,36 62,72 86,54" fill="#f8fafc"/><rect x="90" y="36" width="8" height="36" rx="2" fill="{accent}"/>"##
        )
    } else {
        // Previous track: vertical bar + two left triangles
        format!(
            r##"<rect x="46" y="36" width="8" height="36" rx="2" fill="{accent}"/><polygon points="82,36 82,72 58,54" fill="#f8fafc"/><polygon points="104,36 104,72 80,54" fill="#f8fafc"/>"##
        )
    };
    let escaped_badge = escape_xml(badge);

    format!(
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144">"##,
            r##"<rect x="4" y="4" width="136" height="136" rx="18" fill="#12161f" stroke="#232a38" stroke-width="2"/>"##,
            r##"{glyph}"##,
            r##"<text x="72" y="106" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-size="12" font-weight="600" fill="#94a3b8">{escaped_badge}</text>"##,
            r##"</svg>"##
        ),
        glyph = glyph,
        escaped_badge = escaped_badge,
    )
}

fn build_seek_svg(is_forward: bool, step_str: &str, online: bool, badge: &str) -> String {
    let accent = if online { "#22d3ee" } else { "#94a3b8" };
    let arrows = if is_forward {
        format!(
            r##"<polygon points="46,30 46,60 69,45" fill="{accent}"/><polygon points="73,30 73,60 96,45" fill="#f8fafc"/>"##
        )
    } else {
        format!(
            r##"<polygon points="71,30 71,60 48,45" fill="#f8fafc"/><polygon points="98,30 98,60 75,45" fill="{accent}"/>"##
        )
    };
    let escaped_step = escape_xml(step_str);
    let escaped_badge = escape_xml(badge);

    format!(
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144">"##,
            r##"<rect x="4" y="4" width="136" height="136" rx="18" fill="#12161f" stroke="#232a38" stroke-width="2"/>"##,
            r##"{arrows}"##,
            r##"<text x="72" y="84" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-size="18" font-weight="700" fill="#f8fafc">{escaped_step}</text>"##,
            r##"<text x="72" y="108" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-size="11" font-weight="600" fill="#94a3b8">{escaped_badge}</text>"##,
            r##"</svg>"##
        ),
        arrows = arrows,
        escaped_step = escaped_step,
        escaped_badge = escaped_badge,
    )
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars > 1 {
        let mut prefix: String = collected.chars().take(max_chars - 1).collect();
        prefix.push('…');
        prefix
    } else {
        collected
    }
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_xml_and_produces_valid_base64_svg() {
        let status = FeedbackStatus::Online {
            label: "A&B <App>".to_owned(),
            percent: 65,
            muted: false,
            is_active_mode: false,
        };
        let rendered = render_feedback(&status);
        assert!(rendered.state.title.contains("65%"));
        let b64 = rendered
            .image_data_uri
            .strip_prefix("data:image/svg+xml;base64,")
            .expect("svg data URI prefix");
        let bytes = BASE64_STANDARD.decode(b64).expect("valid base64");
        let svg = String::from_utf8(bytes).expect("valid utf8");
        assert!(svg.starts_with("<svg"));
        assert!(svg.contains("65%"));
        assert!(svg.contains("A&amp;B &lt;App&gt;"));
    }

    #[test]
    fn renders_muted_and_offline_states() {
        let muted = render_feedback(&FeedbackStatus::Online {
            label: "Master".to_owned(),
            percent: 40,
            muted: true,
            is_active_mode: false,
        });
        assert!(muted.state.title.contains("MUTE"));

        let offline = render_feedback(&FeedbackStatus::Offline {
            label: "spotify".to_owned(),
        });
        assert_eq!(offline.state.title, "spotify\n--");
    }

    #[test]
    fn renders_media_actions_to_valid_svg() {
        let state = Ok(MediaState {
            session_found: true,
            label: "Spotify".to_owned(),
            status: PlaybackStatus::Playing,
            title: Some("Track <1>".to_owned()),
            artist: Some("Artist".to_owned()),
            can_seek: true,
            position_secs: Some(75),
            duration_secs: Some(200),
        });
        let settings = MediaSettings::default();

        let pp = render_media_feedback(ActionKind::PlayPause, &settings, &state);
        assert!(pp.state.title.contains("1:15/3:20"));
        assert!(pp.image_data_uri.starts_with("data:image/svg+xml;base64,"));

        let seek_b = render_media_feedback(ActionKind::SeekBackward, &settings, &state);
        assert!(seek_b.state.title.starts_with("-10s"));

        let next = render_media_feedback(ActionKind::NextTrack, &settings, &state);
        assert!(next.state.title.contains("Next"));
    }
}

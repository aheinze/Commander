//! Animated Cairo audio visualizer overlay for Quick Look and Inspector audio previews.

use crate::app::text_size;
use dualpane_core::tr;
use std::cell::{Cell, RefCell};
use std::f64::consts::{PI, TAU};
use std::rc::Rc;

use dualpane_core::VPath;
use relm4::gtk;
use relm4::gtk::cairo;
use relm4::gtk::glib;
use relm4::gtk::prelude::*;

const BAR_COUNT: usize = 36;

struct VisualizerState {
    active: bool,
    format_badge: String,
    seed: u64,
    phase: f64,
    energy: f64,
    last_frame_us: Option<i64>,
    bars: [f64; BAR_COUNT],
    playing: bool,
    timestamp_sec: f64,
    duration_sec: f64,
}

impl Default for VisualizerState {
    fn default() -> Self {
        Self {
            active: false,
            format_badge: tr("AUDIO").to_owned(),
            seed: 1,
            phase: 0.0,
            energy: 0.18,
            last_frame_us: None,
            bars: [0.08; BAR_COUNT],
            playing: false,
            timestamp_sec: 0.0,
            duration_sec: 0.0,
        }
    }
}

/// Overlay visualizer layered above `gtk::Video` when previewing audio files.
/// Leaves the bottom strip clear for GTK's native media playback controls.
pub(super) struct AudioVisualizer {
    pub(super) overlay: gtk::Overlay,
    area: gtk::DrawingArea,
    video: glib::WeakRef<gtk::Video>,
    state: Rc<RefCell<VisualizerState>>,
    tick_running: Rc<Cell<bool>>,
}

impl AudioVisualizer {
    pub(super) fn new(video: &gtk::Video, compact: bool) -> Self {
        let overlay = gtk::Overlay::new();
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);
        overlay.set_child(Some(video));

        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        // Leave room for GTK4's native bottom GtkMediaControls bar and let clicks pass through.
        area.set_margin_bottom(if compact { 44 } else { 54 });
        area.set_can_target(false);
        area.set_visible(false);

        let state = Rc::new(RefCell::new(VisualizerState::default()));
        {
            let draw_state = Rc::clone(&state);
            area.set_draw_func(move |_, cr, width, height| {
                let st = draw_state.borrow();
                draw_audio_stage(cr, f64::from(width), f64::from(height), &st, compact);
            });
        }
        overlay.add_overlay(&area);

        Self {
            overlay,
            area,
            video: video.downgrade(),
            state,
            tick_running: Rc::new(Cell::new(false)),
        }
    }

    pub(super) fn activate(&self, path: &VPath) {
        let format_badge = path
            .as_path()
            .extension()
            .and_then(|ext| ext.to_str())
            .filter(|ext| !ext.is_empty() && ext.len() <= 8)
            .map_or_else(|| tr("AUDIO").to_owned(), |ext| ext.to_uppercase());
        {
            let mut st = self.state.borrow_mut();
            st.active = true;
            st.format_badge = format_badge;
            st.seed = track_seed(&path.to_storage_string());
            st.last_frame_us = None;
            st.energy = 0.25;
            st.bars = [0.08; BAR_COUNT];
        }
        self.area.set_visible(true);
        self.area.queue_draw();
        self.ensure_tick();
    }

    pub(super) fn deactivate(&self) {
        self.state.borrow_mut().active = false;
        self.area.set_visible(false);
    }

    fn ensure_tick(&self) {
        if self.tick_running.replace(true) {
            return;
        }
        let state = Rc::clone(&self.state);
        let tick_running = Rc::clone(&self.tick_running);
        let video = self.video.clone();
        self.area.add_tick_callback(move |area, clock| {
            let mut st = state.borrow_mut();
            if !st.active || !area.is_visible() {
                st.last_frame_us = None;
                tick_running.set(false);
                return glib::ControlFlow::Break;
            }
            let now_us = clock.frame_time();
            let dt = st.last_frame_us.map_or(1.0 / 60.0, |prev| {
                ((now_us - prev).max(0) as f64 / 1_000_000.0).min(0.1)
            });
            st.last_frame_us = Some(now_us);

            let (playing, timestamp_sec, duration_sec) = video
                .upgrade()
                .and_then(|v| v.media_stream())
                .map_or((false, 0.0, 0.0), |stream| {
                    (
                        stream.is_playing(),
                        (stream.timestamp().max(0) as f64) / 1_000_000.0,
                        (stream.duration().max(0) as f64) / 1_000_000.0,
                    )
                });
            st.playing = playing;
            st.timestamp_sec = timestamp_sec;
            st.duration_sec = duration_sec;

            let target_energy = if playing { 1.0 } else { 0.10 };
            let smooth = (dt * 4.5).min(1.0);
            st.energy += (target_energy - st.energy) * smooth;
            st.phase += dt * if playing { 1.45 } else { 0.25 };

            let beat_time = if playing && timestamp_sec > 0.0 {
                timestamp_sec * 1.7 + (st.seed % 97) as f64 * 0.17
            } else {
                st.phase
            };
            let energy = st.energy;
            let seed = st.seed;
            for i in 0..BAR_COUNT {
                let target = sample_spectrum_bar(i, BAR_COUNT, beat_time, energy, seed);
                let rise = (dt * 7.5).min(1.0);
                let fall = (dt * 3.8).min(1.0);
                let factor = if target > st.bars[i] { rise } else { fall };
                st.bars[i] += (target - st.bars[i]) * factor;
            }
            drop(st);
            area.queue_draw();
            glib::ControlFlow::Continue
        });
    }
}

fn draw_audio_stage(cr: &cairo::Context, w: f64, h: f64, st: &VisualizerState, compact: bool) {
    if w <= 2.0 || h <= 2.0 {
        return;
    }

    // 1. Quiet dark surface with a single understated ambient glow.
    let bg = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    bg.add_color_stop_rgb(0.0, 0.078, 0.086, 0.106);
    bg.add_color_stop_rgb(1.0, 0.055, 0.061, 0.076);
    let _ = cr.set_source(&bg);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    let cx = w * 0.5;
    let cy = if compact { h * 0.48 } else { h * 0.46 };
    let pulse = 0.5 + 0.5 * (st.phase * 0.9).sin();
    let glow_alpha = 0.04 + (0.045 + 0.015 * pulse) * st.energy;
    let glow = cairo::RadialGradient::new(cx, cy, 8.0, cx, cy, w.max(h) * 0.48);
    glow.add_color_stop_rgba(0.0, 0.46, 0.58, 0.80, glow_alpha);
    glow.add_color_stop_rgba(1.0, 0.06, 0.07, 0.09, 0.0);
    let _ = cr.set_source(&glow);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // 2. Single whisper-thin horizontal sine curve behind the waveform.
    draw_harmonic_ribbon(
        cr,
        w,
        cy,
        (if compact { 8.0 } else { 14.0 }) * (0.18 + 0.82 * st.energy),
        st.phase * 0.75,
        2.0,
        (0.62, 0.72, 0.88, 0.06 + 0.07 * st.energy),
        1.1,
    );

    // 3. Minimal centered hairline waveform (mirrored vertically around `cy`).
    let bar_count = if compact { 24 } else { BAR_COUNT };
    let stage_w = (w * if compact { 0.76 } else { 0.52 }).min(if compact { 260.0 } else { 480.0 });
    let start_x = cx - stage_w * 0.5;
    let slot_w = stage_w / bar_count as f64;
    let bar_w = (slot_w * 0.34).clamp(2.2, 4.0);
    let max_half_h = if compact {
        (h * 0.24).clamp(16.0, 38.0)
    } else {
        (h * 0.15).clamp(38.0, 82.0)
    };

    let progress = if st.duration_sec > 0.0 {
        (st.timestamp_sec / st.duration_sec).clamp(0.0, 1.0)
    } else {
        0.0
    };

    for i in 0..bar_count {
        let sample_idx = (i * BAR_COUNT) / bar_count;
        let val = st.bars[sample_idx].clamp(0.04, 1.0);
        let half_h = (val * max_half_h).max(bar_w * 0.85);
        let x = start_x + i as f64 * slot_w + (slot_w - bar_w) * 0.5;
        let y = cy - half_h;
        let t = (i as f64 + 0.5) / bar_count as f64;
        let edge_fade = (t * PI).sin().powf(0.45);
        let played = progress > 0.0 && t <= progress;

        if played {
            cr.set_source_rgba(0.62, 0.74, 0.94, (0.58 + 0.24 * st.energy) * edge_fade);
        } else {
            cr.set_source_rgba(0.76, 0.81, 0.89, (0.20 + 0.16 * st.energy) * edge_fade);
        }
        rounded_rect(cr, x, y, bar_w, half_h * 2.0, bar_w * 0.5);
        let _ = cr.fill();
    }

    // 4. Subtle metadata & timecode readout below the waveform in Quick Look.
    if !compact && h >= 260.0 {
        let info_y = cy + max_half_h + 38.0;
        let status_text = if st.duration_sec > 0.0 {
            format!(
                "{}  ·  {} / {}",
                st.format_badge,
                format_media_time(st.timestamp_sec),
                format_media_time(st.duration_sec)
            )
        } else {
            format!(
                "{}  ·  {}",
                st.format_badge,
                if st.playing {
                    tr("Playing")
                } else {
                    tr("Paused")
                }
            )
        };
        cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        cr.set_font_size(12.0 * text_size::scale());
        if let Ok(ext) = cr.text_extents(&status_text) {
            cr.set_source_rgba(0.76, 0.80, 0.88, 0.52);
            cr.move_to(
                cx - ext.width() * 0.5 - ext.x_bearing(),
                info_y + ext.height() * 0.36,
            );
            let _ = cr.show_text(&status_text);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_harmonic_ribbon(
    cr: &cairo::Context,
    w: f64,
    center_y: f64,
    amplitude: f64,
    phase: f64,
    cycles: f64,
    color: (f64, f64, f64, f64),
    line_width: f64,
) {
    let steps = 80_usize;
    cr.set_source_rgba(color.0, color.1, color.2, color.3);
    cr.set_line_width(line_width);
    for step in 0..=steps {
        let u = step as f64 / steps as f64;
        let x = u * w;
        // Taper gracefully to zero at the left/right edges.
        let envelope = (u * PI).sin().powf(1.5);
        let y = center_y
            + envelope
                * amplitude
                * ((u * cycles * TAU + phase).sin() * 0.65
                    + (u * cycles * 1.9 * TAU - phase * 1.3).cos() * 0.35);
        if step == 0 {
            cr.move_to(x, y);
        } else {
            cr.line_to(x, y);
        }
    }
    let _ = cr.stroke();
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI * 0.5);
    cr.arc(x + r, y + h - r, r, PI * 0.5, PI);
    cr.arc(x + r, y + r, r, PI, PI * 1.5);
    cr.close_path();
}

fn track_seed(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash.max(1)
}

fn sample_spectrum_bar(index: usize, count: usize, t: f64, energy: f64, seed: u64) -> f64 {
    let norm = (index as f64 + 0.5) / count as f64;
    let dist = (norm - 0.5) * 2.0;
    // Soft bell curve so center frequencies feel fuller while edges stay lively.
    let bell = (-dist * dist * 1.45).exp();
    let s1 = ((seed >> 3) % 31) as f64 * 0.19;
    let s2 = ((seed >> 11) % 43) as f64 * 0.23;

    let w1 = 0.5 + 0.5 * (t * 1.45 + norm * 7.2 + s1).sin();
    let w2 = 0.5 + 0.5 * (t * 2.75 - norm * 13.4 + s2).cos();
    let w3 = 0.5 + 0.5 * (t * 4.35 + (dist.abs()) * 9.5 + s1 * 0.7).sin();
    let beat = 0.65 + 0.35 * (t * 1.9 + s2 * 0.5).sin().powi(2);

    let active = (0.14 + (0.48 * w1 + 0.32 * w2 + 0.20 * w3) * beat) * (0.35 + 0.65 * bell);
    let idle = (0.06 + 0.08 * (t * 0.9 + norm * 4.5).sin().abs()) * (0.45 + 0.55 * bell);
    (idle + (active - idle) * energy).clamp(0.04, 1.0)
}

fn format_media_time(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_media_timestamps_and_bounds_spectrum_samples() {
        assert_eq!(format_media_time(0.0), "00:00");
        assert_eq!(format_media_time(65.8), "01:05");
        assert_eq!(format_media_time(3661.0), "1:01:01");

        let seed = track_seed("/music/demo.mp3");
        for i in 0..BAR_COUNT {
            let active = sample_spectrum_bar(i, BAR_COUNT, 4.2, 1.0, seed);
            let idle = sample_spectrum_bar(i, BAR_COUNT, 4.2, 0.0, seed);
            assert!((0.04..=1.0).contains(&active));
            assert!((0.04..=1.0).contains(&idle));
        }
        assert_ne!(track_seed("/music/a.mp3"), track_seed("/music/b.mp3"));
    }
}

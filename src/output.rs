//! Moves the sound output with the headset: on when it powers up, back to the speakers when it
//! powers off. Runs in the engine thread, fed by the same power detection as the microphone list.

use crate::{
    config::{Config, inner_name},
    devices::{self, Mic},
    engine::{Row, Shared},
};

#[derive(Default)]
pub struct Follower {
    /// The state we last acted on (None = nothing yet, so the first reading is acted on too).
    applied: Option<bool>,
    /// Candidate new state and how many polls in a row it has been seen.
    pending: Option<(bool, u8)>,
}

fn same_device(render: &str, mic: &str) -> bool {
    inner_name(render).eq_ignore_ascii_case(inner_name(mic))
}

/// The headset's playback endpoint among all of them (never the "Chat"/voice-only one).
fn headset_output(outs: &[Mic], mic_name: &str) -> Option<Mic> {
    let mut cands: Vec<&Mic> = outs.iter().filter(|o| same_device(&o.name, mic_name)).collect();
    cands.sort_by_key(|o| o.name.to_lowercase().contains("chat"));
    cands.first().map(|m| (*m).clone())
}

impl Follower {
    /// Call every poll with the current rows. `shared` is used to remember the previous output.
    pub fn step(&mut self, cfg: &Config, rows: &[Row], shared: &Shared) {
        if !cfg.output_follow {
            self.applied = None;
            self.pending = None;
            return;
        }
        let headsets: Vec<&Row> = rows.iter().filter(|r| r.has_power_detector && r.connected).collect();
        if headsets.is_empty() {
            return;
        }
        let on_row = headsets.iter().find(|r| r.available);
        let on = on_row.is_some();
        if self.applied == Some(on) {
            self.pending = None;
            return;
        }
        // Two polls in a row, so a single odd read never moves the sound.
        let n = match self.pending {
            Some((p, n)) if p == on => n + 1,
            _ => 1,
        };
        self.pending = Some((on, n));
        if n < 2 {
            return;
        }
        self.pending = None;
        self.applied = Some(on);

        let Ok(outs) = devices::list_render() else { return };
        let current = devices::default_render_id();
        let name_for = |id: &str| outs.iter().find(|o| o.id == id).map(|o| o.name.clone()).unwrap_or_else(|| id.to_string());
        if let Some(row) = on_row {
            let Some(target) = headset_output(&outs, &row.name) else {
                crate::log::line(format!("output: no playback device found for {}", row.name));
                return;
            };
            if current.as_deref() == Some(&target.id) {
                return;
            }
            // Remember where the sound was, unless that was a headset already.
            let was_headset = current.as_deref().is_some_and(|c| headsets.iter().any(|h| outs.iter().any(|o| o.id == c && same_device(&o.name, &h.name))));
            if let (Some(cur), false) = (&current, was_headset) {
                let mut c = shared.lock().unwrap();
                c.output_last_id = Some(cur.clone());
                c.save();
            }
            match devices::set_default_capture(&target.id) {
                Ok(()) => crate::log::line(format!("output -> {}", name_for(&target.id))),
                Err(e) => crate::log::line(format!("output switch failed: {e}")),
            }
        } else {
            // Headset off: only move the sound if it is still on the headset (do not undo a manual change).
            let on_headset = current.as_deref().is_some_and(|c| headsets.iter().any(|h| outs.iter().any(|o| o.id == c && same_device(&o.name, &h.name))));
            if !on_headset {
                return;
            }
            let is_headset_out = |o: &Mic| headsets.iter().any(|h| same_device(&o.name, &h.name));
            let pick = cfg
                .output_fallback_id
                .iter()
                .chain(cfg.output_last_id.iter())
                .find(|id| outs.iter().any(|o| &o.id == *id && !is_headset_out(o)))
                .cloned()
                .or_else(|| {
                    let others: Vec<&Mic> = outs.iter().filter(|o| !is_headset_out(o)).collect();
                    others.iter().find(|o| o.name.to_lowercase().contains("speaker")).or(others.first()).map(|o| o.id.clone())
                });
            match pick {
                Some(id) => match devices::set_default_capture(&id) {
                    Ok(()) => crate::log::line(format!("output -> {}", name_for(&id))),
                    Err(e) => crate::log::line(format!("output switch failed: {e}")),
                },
                None => crate::log::line("output: no other playback device to move the sound to"),
            }
        }
    }
}

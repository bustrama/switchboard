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
    /// Why the last attempt did not finish, so a retried failure is logged once.
    problem: Option<String>,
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
    /// A change was seen once and is waiting for its second read.
    pub fn confirming(&self) -> bool {
        matches!(self.pending, Some((_, 1)))
    }

    /// Leave the change pending, so the next poll tries again.
    fn retry(&mut self, why: String) {
        if self.problem.as_ref() != Some(&why) {
            crate::log::line(&why);
            self.problem = Some(why);
        }
    }

    fn done(&mut self, on: bool) {
        self.applied = Some(on);
        self.pending = None;
        self.problem = None;
    }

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
            Some((p, n)) if p == on => n.saturating_add(1),
            _ => 1,
        };
        self.pending = Some((on, n));
        if n < 2 {
            return;
        }

        let outs = match devices::list_render() {
            Ok(o) => o,
            Err(e) => return self.retry(format!("output: cannot list playback devices: {e}")),
        };
        // Every role has to match: checking only one would leave calls on another device.
        let roles = devices::default_render_ids();
        let name_for = |id: &str| outs.iter().find(|o| o.id == id).map(|o| o.name.clone()).unwrap_or_else(|| id.to_string());
        let is_headset = |id: &str| headsets.iter().any(|h| outs.iter().any(|o| o.id == id && same_device(&o.name, &h.name)));
        let target = if let Some(row) = on_row {
            let Some(target) = headset_output(&outs, &row.name) else {
                return self.retry(format!("output: no playback device found for {}", row.name));
            };
            if roles.iter().all(|r| r.as_deref() == Some(target.id.as_str())) {
                return self.done(on);
            }
            // Remember where the sound was, unless that was a headset already.
            if let Some(cur) = roles[0].as_ref().filter(|c| !is_headset(c)) {
                let mut c = shared.lock().unwrap();
                if c.output_last_id.as_ref() != Some(cur) {
                    c.output_last_id = Some(cur.clone());
                    c.save();
                }
            }
            target.id
        } else {
            // Headset off: only move the sound if it is still on the headset (do not undo a manual change).
            if !roles.iter().flatten().any(|r| is_headset(r)) {
                return self.done(on);
            }
            let usable = |id: &str| outs.iter().any(|o| o.id == id) && !is_headset(id);
            let pick = cfg
                .output_fallback_id
                .iter()
                .chain(cfg.output_last_id.iter())
                .find(|id| usable(id))
                .cloned()
                .or_else(|| {
                    let others: Vec<&Mic> = outs.iter().filter(|o| !is_headset(&o.id)).collect();
                    others.iter().find(|o| o.name.to_lowercase().contains("speaker")).or(others.first()).map(|o| o.id.clone())
                });
            match pick {
                Some(id) => id,
                None => return self.retry("output: no other playback device to move the sound to".to_string()),
            }
        };
        match devices::set_default_capture(&target) {
            Ok(()) => {
                crate::log::line(format!("output -> {}", name_for(&target)));
                self.done(on);
            }
            Err(e) => self.retry(format!("output switch failed: {e}")),
        }
    }
}

//! The engine's state: the staged job, its plan and where the machine is along it.
//!
//! [`Engine::step`] advances the motion by one cycle with the PLC's permission ([`Permits`]);
//! [`Engine::dispatch`] takes the panel's requests. The rules:
//!
//! - **Start** needs Enable and contact with the PLC. The plan is made from where the machine
//!   stands, so the first move goes from there.
//! - **Feed hold** from the PLC stops along the path and goes on by itself when it is released.
//! - **Enable** removed (or the contact with the PLC lost) while a job runs stops along the path
//!   (a controlled stop); it goes on only when Enable is back and the operator resumes.
//! - **Pause** from the panel stops along the path; **Resume** goes on.
//! - The **override** changes the speed along the path, never the path, and is ramped. The
//!   PLC's override and the panel's own (`cnc.override`, the pendant's feed knob) are multiplied.
//! - **Jog** (`cnc.jog`, the pendant's wheel) moves one axis by a distance when no job runs,
//!   with Enable and contact. The axis follows its target with its acceleration and jog speed;
//!   a target is never more than half a second of travel ahead, so a wheel turned fast does not
//!   queue a long move, and never outside the axis' travel. Enable or the contact lost while
//!   jogging brakes at once.
//!
//! The emergency stop is not the engine's: the runtime and the safety equipment take the power
//! from the drives.
use crate::job::Job;
use crate::plan::{Limits, Plan};
use crate::protocol::{Position, ProgramProgress, RunState, Telemetry};

/// What the PLC allows at the moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Permits {
    pub enable: bool,
    pub feed_hold: bool,
    /// The feed override as a factor (1.0 = 100 %).
    pub feed_override: f64,
    /// Whether the engine has fresh values from the PLC.
    pub contact: bool,
}

impl Permits {
    /// Without a PLC: the simulation on a PC.
    pub const FREE: Permits = Permits { enable: true, feed_hold: false, feed_override: 1., contact: true };
}

/// How the axes are jogged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JogLimits {
    /// The jog speed of each axis, mm/s (at most the axis' speed).
    pub speed: [f64; 3],
    /// The travel of each axis, mm (none: no soft limit).
    pub travel: [Option<[f64; 2]>; 3],
}

/// How far ahead a jog target may be, in seconds of jog travel.
const JOG_AHEAD: f64 = 0.5;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Jog {
    target: f64,
    velocity: f64,
    active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Run {
    Staged,
    Running,
    Complete,
}

pub struct Engine {
    limits: Limits,
    job: Option<Job>,
    plan: Option<Plan>,
    run: Run,
    /// The commanded position, mm.
    position: [f64; 3],
    /// Plan time, and the scale it runs at (the override, ramped).
    tau: f64,
    scale: f64,
    operator_hold: bool,
    /// Enable (or the contact) went while running; cleared by a resume.
    enable_lost: bool,
    permits: Permits,
    jog_limits: JogLimits,
    jog: [Jog; 3],
    /// The panel's own feed override, as a factor.
    panel_override: f64,
}

impl Engine {
    pub fn new(limits: Limits) -> Result<Self, String> {
        limits.check()?;
        Ok(Self {
            job: None,
            plan: None,
            run: Run::Staged,
            position: [0.; 3],
            tau: 0.,
            scale: 0.,
            operator_hold: false,
            enable_lost: false,
            permits: Permits::FREE,
            jog_limits: JogLimits { speed: limits.velocity.map(|v| v / 2.), travel: [None; 3] },
            jog: [Jog::default(); 3],
            panel_override: 1.,
            limits,
        })
    }

    /// Sets how the axes are jogged; a jog speed above the axis' speed is taken as that speed.
    pub fn with_jog(mut self, jog: JogLimits) -> Result<Self, String> {
        for (axis, (speed, travel)) in jog.speed.iter().zip(jog.travel).enumerate() {
            if !speed.is_finite() || *speed <= 0. {
                return Err(format!("The jog speed of axis {} must be above 0.", axis + 1));
            }
            if let Some([low, high]) = travel {
                if !(low.is_finite() && high.is_finite() && low < high) {
                    return Err(format!("The travel of axis {} must go from a lower to a higher value.", axis + 1));
                }
            }
        }
        self.jog_limits = JogLimits {
            speed: std::array::from_fn(|i| jog.speed[i].min(self.limits.velocity[i])),
            travel: jog.travel,
        };
        Ok(self)
    }

    /// The commanded position of the axes.
    pub fn position(&self) -> [f64; 3] {
        self.position
    }

    /// Whether the axes are commanded to move.
    pub fn moving(&self) -> bool {
        (self.run == Run::Running && self.scale > 0.) || self.jogging()
    }

    /// Whether an axis is jogged (moving towards its jog target or braking).
    pub fn jogging(&self) -> bool {
        self.jog.iter().any(|j| j.active)
    }

    fn feed_override(&self) -> f64 {
        (self.permits.feed_override * self.panel_override).clamp(0., self.limits.max_override)
    }

    /// Why a jog is not taken now.
    fn jog_refusal(&self) -> Option<String> {
        let p = self.permits;
        let text = if !p.contact {
            "No contact with the PLC."
        } else if !p.enable {
            "Enable from the PLC is off."
        } else if self.run == Run::Running {
            "A job runs. Reset it or let it complete before jogging."
        } else {
            return None;
        };
        Some(text.into())
    }

    /// Where the machine stands and whether it is jogged.
    pub fn where_now(&self) -> Position {
        let speed = (self.jog.iter().map(|j| j.velocity * j.velocity).sum::<f64>()).sqrt() * 60.;
        let job_speed = if self.run == Run::Running {
            self.plan.as_ref().map_or(0., |plan| plan.sample(self.tau).speed * self.scale * 60.)
        } else {
            0.
        };
        Position {
            position: self.position,
            jogging: self.jogging(),
            reason: self.jog_refusal().or_else(|| self.reason()),
            panel_override_percent: self.panel_override * 100.,
            override_percent: self.feed_override() * 100.,
            speed_mm_min: speed.max(job_speed),
        }
    }

    /// Moves the jog target of an axis by a distance.
    fn jog_by(&mut self, axis: usize, distance: f64) -> Result<(), String> {
        if axis > 2 || !distance.is_finite() {
            return Err("A jog needs an axis 0–2 and a distance in mm.".into());
        }
        if let Some(refusal) = self.jog_refusal() {
            return Err(refusal);
        }
        let position = self.position[axis];
        let jog = &mut self.jog[axis];
        let from = if jog.active { jog.target } else { position };
        let reach = self.jog_limits.speed[axis] * JOG_AHEAD;
        let mut target = (from + distance).clamp(position - reach, position + reach);
        if let Some([low, high]) = self.jog_limits.travel[axis] {
            target = target.clamp(low.min(position), high.max(position));
        }
        jog.target = target;
        jog.active = jog.active || target != position;
        Ok(())
    }

    /// Lets every jogged axis brake where it is.
    fn jog_stop(&mut self) {
        for (axis, jog) in self.jog.iter_mut().enumerate() {
            if jog.active {
                let a = self.limits.acceleration[axis];
                jog.target = self.position[axis] + jog.velocity * jog.velocity.abs() / (2. * a);
            }
        }
    }

    fn step_jog(&mut self, dt: f64) {
        let brake = !self.permits.enable || !self.permits.contact;
        for axis in 0..3 {
            let jog = self.jog[axis];
            if !jog.active {
                continue;
            }
            let a = self.limits.acceleration[axis];
            let here = self.position[axis];
            let velocity = if brake {
                // Enable or the contact went: brake at once, whatever the target.
                jog.velocity.signum() * (jog.velocity.abs() - a * dt).max(0.)
            } else {
                // The highest speed after this cycle from which the axis still stops at the target.
                let distance = jog.target - here;
                let along = distance.signum();
                let left = distance.abs() - along * jog.velocity * dt / 2.;
                let stoppable = (a * dt / 2.).hypot((2. * a * left.max(0.)).sqrt()) - a * dt / 2.;
                let wanted = along * self.jog_limits.speed[axis].min(stoppable);
                wanted.clamp(jog.velocity - a * dt, jog.velocity + a * dt)
            };
            let position = here + (jog.velocity + velocity) / 2. * dt;
            let stopped = velocity == 0. && (brake || (jog.target - position).abs() <= a * dt * dt);
            if stopped {
                let position = if brake { position } else { jog.target };
                self.position[axis] = position;
                self.jog[axis] = Jog { target: position, ..Jog::default() };
            } else {
                self.position[axis] = position;
                self.jog[axis] = Jog { velocity, ..jog };
            }
        }
    }

    fn target(&self) -> f64 {
        let p = self.permits;
        if self.run != Run::Running
            || self.operator_hold
            || self.enable_lost
            || !p.enable
            || !p.contact
            || p.feed_hold
        {
            0.
        } else {
            self.feed_override()
        }
    }

    fn reason(&self) -> Option<String> {
        let p = self.permits;
        let text = if !p.contact {
            "No contact with the PLC."
        } else if !p.enable {
            "Enable from the PLC is off."
        } else if self.run == Run::Running && self.enable_lost {
            "Enable was removed. Resume when the machine is ready."
        } else if self.run == Run::Running && p.feed_hold {
            "Feed hold from the PLC."
        } else if self.run == Run::Running && self.operator_hold {
            "Paused by the operator."
        } else if self.run == Run::Running && self.feed_override() <= 0. {
            "The feed override is 0 %."
        } else {
            return None;
        };
        Some(text.into())
    }

    /// Advances the motion by `dt` seconds with what the PLC allows.
    pub fn step(&mut self, dt: f64, permits: Permits) {
        self.permits = permits;
        if self.run != Run::Running {
            self.scale = 0.;
            self.step_jog(dt);
            return;
        }
        if !permits.enable || !permits.contact {
            self.enable_lost = true;
        }
        let Some(plan) = &self.plan else { return };
        let target = self.target();
        let limit = plan.ramp_at(self.tau) * dt;
        let previous = self.scale;
        self.scale = if target > previous {
            (previous + limit).min(target)
        } else {
            (previous - limit).max(target)
        };
        self.tau += (previous + self.scale) / 2. * dt;
        if self.tau >= plan.total() {
            self.tau = plan.total();
            self.scale = 0.;
            self.run = Run::Complete;
        }
        self.position = plan.sample(self.tau).position;
    }

    pub fn status(&self) -> Result<Telemetry, String> {
        let job = self.job.as_ref().ok_or("No CNC job staged.")?;
        let sample = self.plan.as_ref().map(|plan| plan.sample(self.tau));
        let state = match self.run {
            Run::Staged => RunState::Staged,
            Run::Complete => RunState::Complete,
            Run::Running if self.target() > 0. => RunState::Running,
            Run::Running if self.scale > 0. => RunState::Holding,
            Run::Running => RunState::Paused,
        };
        let active = self.run == Run::Running;
        Ok(Telemetry {
            revision: job.revision.clone(),
            state,
            line: sample.as_ref().filter(|_| active).and_then(|s| s.line),
            dwell: active && sample.as_ref().is_some_and(|s| s.dwell),
            position: self.position,
            progress: self.plan.as_ref().map(|plan| ProgramProgress {
                elapsed_seconds: if self.run == Run::Staged { 0. } else { self.tau },
                total_seconds: plan.total(),
            }),
            step: sample.as_ref().filter(|_| active).and_then(|s| s.step),
            reason: self.reason(),
            speed_mm_min: sample.map_or(0., |s| s.speed * self.scale * 60.),
            override_percent: self.feed_override() * 100.,
        })
    }

    fn replan(&mut self) -> Result<(), String> {
        let job = self.job.as_ref().ok_or("No CNC job staged.")?;
        for (value, [low, high]) in self.position.iter().zip(job.limits_mm) {
            if !(low - 1e-6..=high + 1e-6).contains(value) {
                return Err("The machine stands outside the job's travel.".into());
            }
        }
        self.plan = Some(Plan::new(self.position, &job.moves, &self.limits)?);
        self.tau = 0.;
        Ok(())
    }

    /// A panel's request.
    pub fn dispatch(&mut self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
        use serde_json::json;
        if method == "plugin.initialize" {
            if params.pointer("/api/major").and_then(serde_json::Value::as_u64)
                != Some(plc_runtime_client::API_MAJOR)
            {
                return Err("Incompatible CNC engine API.".into());
            }
            return Ok(json!({"api": {"major": plc_runtime_client::API_MAJOR, "minor": 0}, "engine": env!("CARGO_PKG_VERSION")}));
        }
        let number = |name: &str| params.get(name).and_then(serde_json::Value::as_f64);
        match method {
            "cnc.position" => return serde_json::to_value(self.where_now()).map_err(|error| error.to_string()),
            "cnc.jog" => {
                let axis = params.get("axis").and_then(serde_json::Value::as_u64).unwrap_or(u64::MAX);
                let distance = number("distance_mm").unwrap_or(f64::NAN);
                self.jog_by(usize::try_from(axis).unwrap_or(usize::MAX), distance)?;
                return serde_json::to_value(self.where_now()).map_err(|error| error.to_string());
            }
            "cnc.jog_stop" => {
                self.jog_stop();
                return serde_json::to_value(self.where_now()).map_err(|error| error.to_string());
            }
            "cnc.override" => {
                let percent = number("percent").filter(|p| p.is_finite()).ok_or("The override needs a percent.")?;
                self.panel_override = (percent / 100.).clamp(0., self.limits.max_override);
                return serde_json::to_value(self.where_now()).map_err(|error| error.to_string());
            }
            "cnc.stage" => {
                let bytes = serde_json::to_vec(&params).map_err(|error| error.to_string())?;
                let job = Job::decode(&bytes)?;
                if self.job.as_ref().is_none_or(|current| current.revision != job.revision) {
                    if self.run == Run::Running {
                        return Err("Reset or complete the running job before staging another.".into());
                    }
                    self.job = Some(job);
                    self.run = Run::Staged;
                    self.replan()?;
                }
            }
            "cnc.start" | "cnc.pause" | "cnc.resume" | "cnc.reset" | "cnc.status" => {
                let job = self.job.as_ref().ok_or("No CNC job staged.")?;
                if params.get("revision").and_then(serde_json::Value::as_str) != Some(&job.revision) {
                    return Err("CNC program revision differs from the staged job.".into());
                }
                match method {
                    "cnc.start" => {
                        if self.run == Run::Running {
                            return Err("The CNC job is already running.".into());
                        }
                        if self.jogging() {
                            return Err("Let the jogged axis stop before a start.".into());
                        }
                        if !self.permits.contact || !self.permits.enable {
                            return Err(self.reason().unwrap_or_default());
                        }
                        self.replan()?;
                        self.run = Run::Running;
                        self.scale = 0.;
                        self.operator_hold = false;
                        self.enable_lost = false;
                    }
                    "cnc.pause" => {
                        if self.run != Run::Running {
                            return Err("The CNC job is not running.".into());
                        }
                        self.operator_hold = true;
                    }
                    "cnc.resume" => {
                        if self.run != Run::Running || !(self.operator_hold || self.enable_lost) {
                            return Err("The CNC job is not paused.".into());
                        }
                        if !self.permits.contact || !self.permits.enable {
                            return Err(self.reason().unwrap_or_default());
                        }
                        self.operator_hold = false;
                        self.enable_lost = false;
                    }
                    "cnc.reset" => {
                        if self.moving() {
                            return Err("Pause the CNC job and let it stop before a reset.".into());
                        }
                        self.run = Run::Staged;
                        self.operator_hold = false;
                        self.enable_lost = false;
                        self.replan()?;
                    }
                    _ => {}
                }
            }
            _ => return Err("Unknown CNC engine operation.".into()),
        }
        serde_json::to_value(self.status()?).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::Move;
    use serde_json::json;

    pub fn limits() -> Limits {
        Limits { velocity: [100.; 3], acceleration: [500.; 3], junction_deviation: 0.02, max_override: 1.2 }
    }

    fn job() -> Job {
        Job::new(
            "Test".into(),
            "G1 X10 F600\nG4 P1\nG1 X20".into(),
            [[0., 100.]; 3],
            vec![
                Move { to: [10., 0., 0.], seconds: 1., line: 1, dwell: false },
                Move { to: [10., 0., 0.], seconds: 1., line: 2, dwell: true },
                Move { to: [20., 0., 0.], seconds: 1., line: 3, dwell: false },
            ],
        )
        .unwrap()
    }

    fn run(engine: &mut Engine, seconds: f64, permits: Permits) {
        let steps = (seconds / 0.004).round() as usize;
        for _ in 0..steps {
            engine.step(0.004, permits);
        }
    }

    fn state(engine: &Engine) -> RunState {
        engine.status().unwrap().state
    }

    #[test]
    fn a_job_runs_from_start_to_end_with_its_dwell() {
        let mut engine = Engine::new(limits()).unwrap();
        let job = job();
        let revision = json!({"revision": job.revision});
        engine.dispatch("cnc.stage", serde_json::to_value(&job).unwrap()).unwrap();
        assert_eq!(state(&engine), RunState::Staged);
        engine.dispatch("cnc.start", revision.clone()).unwrap();
        run(&mut engine, 1.5, Permits::FREE);
        let status = engine.status().unwrap();
        assert_eq!(status.line, Some(2));
        assert!(status.dwell);
        assert_eq!(status.position, [10., 0., 0.]);
        run(&mut engine, 3., Permits::FREE);
        assert_eq!(state(&engine), RunState::Complete);
        assert_eq!(engine.position(), [20., 0., 0.]);
        // Started again, it goes from where it stands: the first move goes back to X10.
        engine.dispatch("cnc.start", revision).unwrap();
        run(&mut engine, 0.5, Permits::FREE);
        assert!(engine.position()[0] < 20.);
    }

    #[test]
    fn feed_hold_stops_along_the_path_and_goes_on_when_released() {
        let mut engine = Engine::new(limits()).unwrap();
        let job = job();
        engine.dispatch("cnc.stage", serde_json::to_value(&job).unwrap()).unwrap();
        engine.dispatch("cnc.start", json!({"revision": job.revision})).unwrap();
        run(&mut engine, 0.4, Permits::FREE);
        let hold = Permits { feed_hold: true, ..Permits::FREE };
        engine.step(0.004, hold);
        assert_eq!(state(&engine), RunState::Holding);
        run(&mut engine, 0.5, hold);
        let stopped = engine.position();
        assert_eq!(state(&engine), RunState::Paused);
        assert_eq!(engine.status().unwrap().reason.as_deref(), Some("Feed hold from the PLC."));
        run(&mut engine, 0.5, hold);
        assert_eq!(engine.position(), stopped);
        assert_eq!(stopped[1], 0.);
        run(&mut engine, 0.2, Permits::FREE);
        assert_eq!(state(&engine), RunState::Running);
        assert!(engine.position()[0] > stopped[0]);
    }

    #[test]
    fn a_hold_at_the_highest_override_stops_within_the_axis_acceleration() {
        let mut engine = Engine::new(limits()).unwrap();
        let job = Job::new(
            "Long".into(),
            "G1 X90 F6000".into(),
            [[0., 100.]; 3],
            vec![Move { to: [90., 0., 0.], seconds: 0.1, line: 1, dwell: false }],
        )
        .unwrap();
        engine.dispatch("cnc.stage", serde_json::to_value(&job).unwrap()).unwrap();
        engine.dispatch("cnc.start", json!({"revision": job.revision})).unwrap();
        let fast = Permits { feed_override: 1.2, ..Permits::FREE };
        let dt = 0.001;
        let mut speeds = Vec::new();
        let mut last = engine.position()[0];
        let mut step = |engine: &mut Engine, permits: Permits, speeds: &mut Vec<f64>| {
            engine.step(dt, permits);
            let x = engine.position()[0];
            speeds.push((x - last) / dt);
            last = x;
        };
        for _ in 0..800 {
            step(&mut engine, fast, &mut speeds);
        }
        let top = speeds.iter().cloned().fold(0., f64::max);
        assert!(top <= 100. + 1e-6 && top > 95., "{top}");
        for _ in 0..600 {
            step(&mut engine, Permits { feed_hold: true, ..fast }, &mut speeds);
        }
        assert_eq!(state(&engine), RunState::Paused);
        let worst = speeds.windows(2).map(|w| (w[1] - w[0]).abs() / dt).fold(0., f64::max);
        assert!(worst <= 500. * 1.01, "{worst} mm/s²");
    }

    #[test]
    fn enable_removed_stops_and_needs_a_resume_when_it_is_back() {
        let mut engine = Engine::new(limits()).unwrap();
        let job = job();
        let revision = json!({"revision": job.revision});
        engine.dispatch("cnc.stage", serde_json::to_value(&job).unwrap()).unwrap();
        let off = Permits { enable: false, ..Permits::FREE };
        engine.step(0.004, off);
        assert!(engine.dispatch("cnc.start", revision.clone()).is_err(), "no start without Enable");
        engine.step(0.004, Permits::FREE);
        engine.dispatch("cnc.start", revision.clone()).unwrap();
        run(&mut engine, 0.4, Permits::FREE);
        run(&mut engine, 0.5, off);
        assert_eq!(state(&engine), RunState::Paused);
        let stopped = engine.position();
        run(&mut engine, 0.5, Permits::FREE);
        assert_eq!(engine.position(), stopped, "Enable back is not enough");
        assert_eq!(state(&engine), RunState::Paused);
        assert!(engine.status().unwrap().reason.unwrap().starts_with("Enable was removed"));
        engine.dispatch("cnc.resume", revision.clone()).unwrap();
        run(&mut engine, 0.2, Permits::FREE);
        assert!(engine.position()[0] > stopped[0]);
        // Lost contact with the PLC is the same as Enable removed.
        run(&mut engine, 0.5, Permits { contact: false, ..Permits::FREE });
        assert_eq!(state(&engine), RunState::Paused);
        assert_eq!(engine.status().unwrap().reason.as_deref(), Some("No contact with the PLC."));
        // A reset while moving is refused; stopped, it is taken.
        engine.step(0.004, Permits::FREE);
        engine.dispatch("cnc.resume", revision.clone()).unwrap();
        engine.step(0.004, Permits::FREE);
        assert!(engine.dispatch("cnc.reset", revision.clone()).is_err());
        engine.dispatch("cnc.pause", revision.clone()).unwrap();
        run(&mut engine, 0.5, Permits::FREE);
        assert_eq!(engine.status().unwrap().reason.as_deref(), Some("Paused by the operator."));
        engine.dispatch("cnc.reset", revision).unwrap();
        assert_eq!(state(&engine), RunState::Staged);
    }

    #[test]
    fn the_override_changes_the_speed_not_the_path_and_has_a_ceiling() {
        let time_to_end = |feed_override: f64| {
            let mut engine = Engine::new(limits()).unwrap();
            let job = job();
            engine.dispatch("cnc.stage", serde_json::to_value(&job).unwrap()).unwrap();
            engine.dispatch("cnc.start", json!({"revision": job.revision})).unwrap();
            let permits = Permits { feed_override, ..Permits::FREE };
            let mut time = 0_f64;
            while state(&engine) != RunState::Complete {
                engine.step(0.004, permits);
                assert_eq!(engine.position()[1], 0.);
                time += 0.004;
                assert!(time < 30.);
            }
            (time, engine.status().unwrap().override_percent)
        };
        let (normal, _) = time_to_end(1.);
        let (slow, _) = time_to_end(0.5);
        let (fast, _) = time_to_end(2.);
        let (ceiling, _) = time_to_end(1.2);
        assert!(slow > normal * 1.5, "{slow} {normal}");
        assert!(fast < normal, "{fast} {normal}");
        assert!((fast - ceiling).abs() < 0.01, "2.0 is taken as the ceiling 1.2");
    }

    #[test]
    fn a_job_is_not_replaced_while_it_runs_and_its_revision_is_checked() {
        let mut engine = Engine::new(limits()).unwrap();
        let job = job();
        let payload = serde_json::to_value(&job).unwrap();
        engine.dispatch("cnc.stage", payload.clone()).unwrap();
        assert!(engine.dispatch("cnc.start", json!({"revision": "other"})).is_err());
        engine.dispatch("cnc.start", json!({"revision": job.revision})).unwrap();
        // The same job again is no change.
        assert_eq!(engine.dispatch("cnc.stage", payload).unwrap()["state"], "Running");
        let other = Job::new("Other".into(), job.source.clone(), job.limits_mm, job.moves.clone()).unwrap();
        assert!(engine.dispatch("cnc.stage", serde_json::to_value(other).unwrap()).is_err());
    }

    fn jog(engine: &mut Engine, axis: usize, distance: f64) -> Result<serde_json::Value, String> {
        engine.dispatch("cnc.jog", json!({"axis": axis, "distance_mm": distance}))
    }

    #[test]
    fn a_jog_moves_one_axis_by_its_distance_within_speed_and_acceleration() {
        let setup = JogLimits { speed: [20.; 3], travel: [Some([-5., 5.]), None, None] };
        let mut engine = Engine::new(limits()).unwrap().with_jog(setup).unwrap();
        // Ten detents of 0.1 mm on X, then 1 mm on Y.
        for _ in 0..10 {
            jog(&mut engine, 0, 0.1).unwrap();
        }
        jog(&mut engine, 1, 1.).unwrap();
        assert!(engine.jogging() && engine.moving());
        let dt = 0.001;
        let mut last = engine.position();
        let mut speeds = Vec::new();
        for _ in 0..2000 {
            engine.step(dt, Permits::FREE);
            let now = engine.position();
            speeds.push(std::array::from_fn::<f64, 3, _>(|i| (now[i] - last[i]) / dt));
            last = now;
        }
        assert!(!engine.jogging());
        assert!(engine.position().iter().zip([1., 1., 0.]).all(|(a, b)| (a - b).abs() < 1e-9));
        for axis in 0..2 {
            let top = speeds.iter().map(|s| s[axis].abs()).fold(0., f64::max);
            assert!(top <= 20. + 1e-6, "{top}");
            let worst = speeds.windows(2).map(|w| (w[1][axis] - w[0][axis]).abs() / dt).fold(0., f64::max);
            assert!(worst <= 500. * 1.01, "{worst} mm/s²");
        }
        // The soft limit holds the target, and a wheel turned fast does not queue a long move.
        for _ in 0..100 {
            jog(&mut engine, 0, 1.).unwrap();
        }
        let ahead = engine.jog[0].target;
        assert!(ahead <= 1. + 20. * JOG_AHEAD + 1e-9, "{ahead}");
        for _ in 0..5000 {
            jog(&mut engine, 0, 1.).unwrap();
            engine.step(dt, Permits::FREE);
        }
        assert!((engine.position()[0] - 5.).abs() < 1e-9, "{}", engine.position()[0]);
        jog(&mut engine, 0, -2.).unwrap();
        run(&mut engine, 1., Permits::FREE);
        assert!((engine.position()[0] - 3.).abs() < 1e-9);
    }

    #[test]
    fn a_jog_needs_enable_and_no_running_job_and_brakes_when_enable_goes() {
        let mut engine = Engine::new(limits()).unwrap();
        let off = Permits { enable: false, ..Permits::FREE };
        engine.step(0.004, off);
        assert!(jog(&mut engine, 0, 1.).unwrap_err().contains("Enable"));
        engine.step(0.004, Permits::FREE);
        assert!(jog(&mut engine, 3, 1.).is_err());
        // A long jog (capped half a second ahead), stopped by Enable going: it brakes, it does not reach the target.
        for _ in 0..50 {
            jog(&mut engine, 0, 1.).unwrap();
        }
        run(&mut engine, 0.2, Permits::FREE);
        let target = engine.jog[0].target;
        run(&mut engine, 1., off);
        assert!(!engine.jogging(), "{:?} {:?}", engine.jog, engine.position());
        assert!(engine.position()[0] < target);
        // No start while jogging; no jog while a job runs.
        let job = job();
        let revision = json!({"revision": job.revision});
        engine.step(0.004, Permits::FREE);
        engine.dispatch("cnc.stage", serde_json::to_value(&job).unwrap()).unwrap();
        jog(&mut engine, 1, 1.).unwrap();
        engine.step(0.004, Permits::FREE);
        assert!(engine.dispatch("cnc.start", revision.clone()).is_err());
        run(&mut engine, 1., Permits::FREE);
        engine.dispatch("cnc.start", revision).unwrap();
        assert!(jog(&mut engine, 0, 1.).unwrap_err().contains("job runs"));
    }

    #[test]
    fn the_panels_override_is_multiplied_with_the_plcs() {
        let mut engine = Engine::new(limits()).unwrap();
        engine.dispatch("cnc.override", json!({"percent": 50})).unwrap();
        engine.step(0.004, Permits { feed_override: 0.8, ..Permits::FREE });
        let now: Position = serde_json::from_value(engine.dispatch("cnc.position", json!({})).unwrap()).unwrap();
        assert!((now.override_percent - 40.).abs() < 1e-9);
        assert!((now.panel_override_percent - 50.).abs() < 1e-9);
        engine.dispatch("cnc.override", json!({"percent": 500})).unwrap();
        let now: Position = serde_json::from_value(engine.dispatch("cnc.position", json!({})).unwrap()).unwrap();
        assert!((now.override_percent - 96.).abs() < 1e-9, "{}", now.override_percent);
        assert!(engine.dispatch("cnc.override", json!({})).is_err());
    }
}

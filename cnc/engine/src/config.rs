//! The engine's configuration (`config.json` from the program package, made by the CNC tool's
//! setup in Studio), and what it reads from and writes to the program.
use plc_runtime_client::IecValue;
use serde::{Deserialize, Serialize};

use crate::plan::Limits;
use crate::protocol::{RunState, Telemetry};

pub const FORMAT: u32 = 1;

/// A variable of the program with its IEC type. A path without a dot belongs to the program
/// instance the setup names (the setup tool gives full paths to the engine).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
}

impl Point {
    pub fn is_set(&self) -> bool {
        !self.path.trim().is_empty()
    }
}

/// What the axes can do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Axis {
    #[serde(default = "speed")]
    pub max_speed_mm_min: f64,
    #[serde(default = "acceleration")]
    pub acceleration_mm_s2: f64,
    /// The speed of a jog from the pendant (at most the axis' speed).
    #[serde(default = "jog_speed")]
    pub jog_speed_mm_min: f64,
    /// The axis' travel (soft limits for jogging), mm; none = no soft limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub travel_mm: Option<[f64; 2]>,
}

fn jog_speed() -> f64 {
    1500.
}

impl Default for Axis {
    fn default() -> Self {
        Self { max_speed_mm_min: speed(), acceleration_mm_s2: acceleration(), jog_speed_mm_min: jog_speed(), travel_mm: None }
    }
}

/// The program's signals. Enable is required on a PLC; the rest may be left out.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signals {
    /// BOOL from the program: the engine may move the axes.
    #[serde(default)]
    pub enable: Point,
    /// BOOL from the program: stop along the path while TRUE.
    #[serde(default)]
    pub feed_hold: Point,
    /// A number from the program: the feed override in % (100 = programmed feed).
    #[serde(default)]
    pub override_percent: Point,
    /// An integer to the program: 0 no job, 1 staged, 2 running, 3 holding, 4 paused, 5 complete.
    #[serde(default)]
    pub state: Point,
    /// An integer to the program: the source line, 0 when none.
    #[serde(default)]
    pub line: Point,
    /// BOOL to the program: a job is running (also while it holds).
    #[serde(default)]
    pub running: Point,
    /// BOOL to the program: the axes are not commanded to move.
    #[serde(default)]
    pub in_position: Point,
    /// Numbers to the program: the commanded position, mm.
    #[serde(default)]
    pub position_x: Point,
    #[serde(default)]
    pub position_y: Point,
    #[serde(default)]
    pub position_z: Point,
    /// STRING to the program: why the machine holds or does not start.
    #[serde(default)]
    pub reason: Point,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "format")]
    pub format: u32,
    /// The job port (loopback only).
    #[serde(default = "listen")]
    pub listen: String,
    /// The motion cycle, ms.
    #[serde(default = "cycle")]
    pub cycle_ms: u32,
    /// Real-time priority of the motion thread on Linux (SCHED_FIFO), 0 = normal. Below the
    /// runtime's scan (55).
    #[serde(default)]
    pub priority: u8,
    /// How often the engine exchanges values with the program, ms.
    #[serde(default = "interval")]
    pub interval_ms: u32,
    #[serde(default)]
    pub axes: [Axis; 3],
    #[serde(default = "deviation")]
    pub junction_deviation_mm: f64,
    #[serde(default = "max_override")]
    pub max_override_percent: f64,
    #[serde(default)]
    pub signals: Signals,
}

fn format() -> u32 {
    FORMAT
}
fn listen() -> String {
    "127.0.0.1:8765".into()
}
fn cycle() -> u32 {
    4
}
fn interval() -> u32 {
    20
}
fn speed() -> f64 {
    6000.
}
fn acceleration() -> f64 {
    500.
}
fn deviation() -> f64 {
    0.02
}
fn max_override() -> f64 {
    120.
}

impl Default for Config {
    fn default() -> Self {
        serde_json::from_str("{}").expect("defaults")
    }
}

fn integer(kind: &str) -> bool {
    matches!(
        kind,
        "SINT" | "INT" | "DINT" | "LINT" | "USINT" | "UINT" | "UDINT" | "ULINT" | "BYTE" | "WORD" | "DWORD"
    )
}

fn number(kind: &str) -> bool {
    integer(kind) || matches!(kind, "REAL" | "LREAL")
}

fn text(kind: &str) -> bool {
    kind == "STRING" || (kind.starts_with("STRING[") && kind.ends_with(']'))
}

/// The kind of value a signal takes.
#[derive(Clone, Copy)]
enum Shape {
    Bool,
    Number,
    Integer,
    Text,
}

impl Signals {
    /// Each signal with its name, its shape and whether the engine writes it.
    fn all(&self) -> [(&'static str, &Point, Shape, bool); 11] {
        [
            ("Enable", &self.enable, Shape::Bool, false),
            ("Feed hold", &self.feed_hold, Shape::Bool, false),
            ("Feed override", &self.override_percent, Shape::Number, false),
            ("State", &self.state, Shape::Integer, true),
            ("Line", &self.line, Shape::Integer, true),
            ("Running", &self.running, Shape::Bool, true),
            ("In position", &self.in_position, Shape::Bool, true),
            ("Position X", &self.position_x, Shape::Number, true),
            ("Position Y", &self.position_y, Shape::Number, true),
            ("Position Z", &self.position_z, Shape::Number, true),
            ("Reason", &self.reason, Shape::Text, true),
        ]
    }

    /// The paths the engine reads.
    pub fn reads(&self) -> Vec<String> {
        self.all().iter().filter(|(_, p, _, w)| !w && p.is_set()).map(|(_, p, _, _)| p.path.clone()).collect()
    }

    /// The paths the engine writes.
    pub fn writes(&self) -> Vec<String> {
        self.all().iter().filter(|(_, p, _, w)| *w && p.is_set()).map(|(_, p, _, _)| p.path.clone()).collect()
    }

    /// Problems with the signals, as sentences.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if !self.enable.is_set() {
            problems.push("The CNC engine needs a BOOL variable for Enable.".into());
        }
        let mut seen = std::collections::HashSet::new();
        for (name, point, shape, _) in self.all() {
            if !point.is_set() {
                continue;
            }
            let kind = point.kind.trim().to_ascii_uppercase();
            let fits = match shape {
                Shape::Bool => kind == "BOOL",
                Shape::Number => number(&kind),
                Shape::Integer => integer(&kind),
                Shape::Text => text(&kind),
            };
            if !fits {
                let wanted = match shape {
                    Shape::Bool => "BOOL",
                    Shape::Number => "a number",
                    Shape::Integer => "an integer",
                    Shape::Text => "a STRING",
                };
                problems.push(format!("{name}: {} is {}, not {wanted}.", point.path, point.kind));
            }
            if point.path.chars().any(|c| c.is_whitespace() || c.is_control()) || point.path.len() > 1024 {
                problems.push(format!("{name}: {:?} is not a variable path.", point.path));
            }
            if !seen.insert(point.path.to_ascii_uppercase()) {
                problems.push(format!("{name}: {} is used for two signals.", point.path));
            }
        }
        problems
    }
}

impl Config {
    /// The axes' limits for the planner.
    pub fn limits(&self) -> Limits {
        Limits {
            velocity: self.axes.clone().map(|a| a.max_speed_mm_min / 60.),
            acceleration: self.axes.clone().map(|a| a.acceleration_mm_s2),
            junction_deviation: self.junction_deviation_mm,
            max_override: self.max_override_percent / 100.,
        }
    }

    /// How the axes are jogged.
    pub fn jog(&self) -> crate::engine::JogLimits {
        crate::engine::JogLimits {
            speed: self.axes.clone().map(|a| a.jog_speed_mm_min / 60.),
            travel: self.axes.clone().map(|a| a.travel_mm),
        }
    }

    /// The engine with this configuration's limits.
    pub fn engine(&self) -> Result<crate::engine::Engine, String> {
        crate::engine::Engine::new(self.limits())?.with_jog(self.jog())
    }

    /// Problems with the configuration apart from the signals.
    pub fn check(&self) -> Result<(), String> {
        if self.format != FORMAT {
            return Err(format!("CNC engine configuration format {} is not known.", self.format));
        }
        crate::protocol::loopback_address(&self.listen)?;
        if !(1..=50).contains(&self.cycle_ms) {
            return Err("The motion cycle must be 1–50 ms.".into());
        }
        if self.priority > 54 {
            return Err("The motion priority must be 0–54 (below the runtime's scan).".into());
        }
        if !(10..=1000).contains(&self.interval_ms) {
            return Err("The exchange with the program must be every 10–1000 ms.".into());
        }
        if self.axes.iter().any(|a| !(1. ..=100_000.).contains(&a.max_speed_mm_min) || !(1. ..=100_000.).contains(&a.acceleration_mm_s2)) {
            return Err("Each axis needs a speed of 1–100000 mm/min and an acceleration of 1–100000 mm/s².".into());
        }
        if self.axes.iter().any(|a| !(1. ..=100_000.).contains(&a.jog_speed_mm_min)) {
            return Err("Each axis needs a jog speed of 1–100000 mm/min.".into());
        }
        if self.axes.iter().filter_map(|a| a.travel_mm).any(|[low, high]| !(low.is_finite() && high.is_finite() && low < high)) {
            return Err("An axis' travel must go from a lower to a higher value.".into());
        }
        self.limits().check()
    }
}

/// The values the engine writes to the program for `status` (none: no job staged).
pub fn outputs(signals: &Signals, status: Option<&Telemetry>, moving: bool, position: [f64; 3]) -> Vec<(Point, IecValue)> {
    let state = match status.map(|s| s.state) {
        None => 0,
        Some(RunState::Staged) => 1,
        Some(RunState::Running) => 2,
        Some(RunState::Holding) => 3,
        Some(RunState::Paused) => 4,
        Some(RunState::Complete) => 5,
    };
    let running = matches!(state, 2..=4);
    let line = status.and_then(|s| s.line).unwrap_or(0) as f64;
    let reason = status.and_then(|s| s.reason.clone()).unwrap_or_default();
    let mut out = Vec::new();
    let mut put = |point: &Point, value: Option<IecValue>| {
        if let (true, Some(value)) = (point.is_set(), value) {
            out.push((point.clone(), value));
        }
    };
    let kind = |p: &Point| p.kind.trim().to_ascii_uppercase();
    put(&signals.state, number_value(&kind(&signals.state), f64::from(state)));
    put(&signals.line, number_value(&kind(&signals.line), line));
    put(&signals.running, Some(IecValue::Bool(running)));
    put(&signals.in_position, Some(IecValue::Bool(!moving)));
    for (point, value) in [&signals.position_x, &signals.position_y, &signals.position_z].into_iter().zip(position) {
        put(point, number_value(&kind(point), value));
    }
    put(&signals.reason, text_value(&kind(&signals.reason), &reason));
    out
}

/// A value as a number.
pub fn value_number(value: &IecValue) -> Option<f64> {
    Some(match value {
        IecValue::Bool(v) => f64::from(u8::from(*v)),
        IecValue::Sint(v) => *v as f64,
        IecValue::Int(v) => *v as f64,
        IecValue::Dint(v) => *v as f64,
        IecValue::Lint(v) => *v as f64,
        IecValue::Usint(v) | IecValue::Byte(v) => *v as f64,
        IecValue::Uint(v) | IecValue::Word(v) => *v as f64,
        IecValue::Udint(v) | IecValue::Dword(v) => *v as f64,
        IecValue::Ulint(v) | IecValue::Lword(v) => *v as f64,
        IecValue::Real(v) => *v as f64,
        IecValue::Lreal(v) => *v,
        _ => return None,
    })
}

/// A number as a value of `kind`; an integer type takes the nearest whole number in its range.
pub fn number_value(kind: &str, number: f64) -> Option<IecValue> {
    if !number.is_finite() {
        return None;
    }
    let whole = number.round();
    let fits = |low: f64, high: f64| (low..=high).contains(&whole);
    Some(match kind {
        "REAL" => IecValue::Real(number as f32),
        "LREAL" => IecValue::Lreal(number),
        "SINT" if fits(-128., 127.) => IecValue::Sint(whole as i8),
        "INT" if fits(-32768., 32767.) => IecValue::Int(whole as i16),
        "DINT" if fits(-2147483648., 2147483647.) => IecValue::Dint(whole as i32),
        "LINT" if fits(-9.2e18, 9.2e18) => IecValue::Lint(whole as i64),
        "USINT" if fits(0., 255.) => IecValue::Usint(whole as u8),
        "BYTE" if fits(0., 255.) => IecValue::Byte(whole as u8),
        "UINT" if fits(0., 65535.) => IecValue::Uint(whole as u16),
        "WORD" if fits(0., 65535.) => IecValue::Word(whole as u16),
        "UDINT" if fits(0., 4294967295.) => IecValue::Udint(whole as u32),
        "DWORD" if fits(0., 4294967295.) => IecValue::Dword(whole as u32),
        "ULINT" if fits(0., 1.8e19) => IecValue::Ulint(whole as u64),
        _ => return None,
    })
}

/// A text as a value of `kind` (`STRING` or `STRING[n]`), cut to its length.
pub fn text_value(kind: &str, text: &str) -> Option<IecValue> {
    let limit = match kind.strip_prefix("STRING[").and_then(|k| k.strip_suffix(']')) {
        Some(n) => n.trim().parse::<usize>().ok()?,
        None if kind == "STRING" => 80,
        None => return None,
    }
    .min(plc_runtime_client::MAX_STRING_BYTES);
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(IecValue::String(text[..end].to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(path: &str, kind: &str) -> Point {
        Point { path: path.into(), kind: kind.into() }
    }

    #[test]
    fn the_defaults_are_valid_and_the_signals_are_checked() {
        let config = Config::default();
        config.check().unwrap();
        assert_eq!(config.limits().velocity, [100.; 3]);
        let mut signals = Signals::default();
        assert_eq!(signals.problems().len(), 1, "Enable is required");
        signals.enable = point("Main.CncEnable", "BOOL");
        signals.override_percent = point("Main.CncOverride", "INT");
        signals.state = point("Main.CncState", "REAL");
        signals.position_x = point("Main.CncX", "LREAL");
        signals.reason = point("Main.CncEnable", "STRING");
        let problems = signals.problems();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert_eq!(signals.reads(), vec!["Main.CncEnable", "Main.CncOverride"]);
        assert_eq!(signals.writes(), vec!["Main.CncState", "Main.CncX", "Main.CncEnable"]);
        let bad = Config { listen: "0.0.0.0:8765".into(), ..Config::default() };
        assert!(bad.check().is_err());
        assert!(serde_json::from_str::<Config>(r#"{"unknown": 1}"#).is_err());
    }

    #[test]
    fn the_status_becomes_values_of_the_variables_types() {
        let signals = Signals {
            state: point("S", "INT"),
            line: point("L", "DINT"),
            running: point("R", "BOOL"),
            in_position: point("P", "BOOL"),
            position_x: point("X", "REAL"),
            reason: point("T", "STRING[10]"),
            ..Signals::default()
        };
        let status = Telemetry {
            revision: "r".into(),
            state: RunState::Paused,
            line: Some(12),
            dwell: false,
            position: [1.5, 0., 0.],
            progress: None,
            step: None,
            reason: Some("Feed hold from the PLC.".into()),
            speed_mm_min: 0.,
            override_percent: 100.,
        };
        let values = outputs(&signals, Some(&status), false, [1.5, 0., 0.]);
        let get = |path: &str| values.iter().find(|(p, _)| p.path == path).map(|(_, v)| v.clone());
        assert_eq!(get("S"), Some(IecValue::Int(4)));
        assert_eq!(get("L"), Some(IecValue::Dint(12)));
        assert_eq!(get("R"), Some(IecValue::Bool(true)));
        assert_eq!(get("P"), Some(IecValue::Bool(true)));
        assert_eq!(get("X"), Some(IecValue::Real(1.5)));
        assert_eq!(get("T"), Some(IecValue::String("Feed hold ".into())));
        let none = outputs(&signals, None, false, [0.; 3]);
        assert_eq!(none.iter().find(|(p, _)| p.path == "S").unwrap().1, IecValue::Int(0));
    }
}

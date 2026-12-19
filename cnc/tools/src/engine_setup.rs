//! The CNC engine's setup on a PLC (`procerion-cnc --setup DIR` / `--build DIR`, the extension
//! `org.procerion.cnc`): the job port, the motion cycle, what the axes can do and the program's
//! signals. Studio keeps the setup in the project and puts the engine's part of `services.json`
//! into the program package; the runtime starts the engine with it.
use crate::i18n::{format, tr};
use eframe::egui;
use plc_runtime_client::extension_setup::{self as exchange, ProgramVariables, SetupRequest, SetupResult};
use plc_runtime_client::extensions::ServiceUse;
use procerion_cnc_engine::config::{Config, Point, Signals};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// The extension's id and the engine version the setup needs.
pub const EXTENSION: &str = "org.procerion.cnc";
pub const ENGINE_VERSION: &str = "0.3.0";

/// The kind of variable a signal takes.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Bool,
    Number,
    Integer,
    Text,
}

/// The signals in the order they are shown: label, standard name, standard type, shape, written
/// by the engine.
const SIGNALS: [(&str, &str, &str, Shape, bool); 11] = [
    ("Enable", "CncEnable", "BOOL", Shape::Bool, false),
    ("Feed hold", "CncFeedHold", "BOOL", Shape::Bool, false),
    ("Feed override %", "CncOverride", "INT", Shape::Number, false),
    ("State", "CncState", "INT", Shape::Integer, true),
    ("Line", "CncLine", "DINT", Shape::Integer, true),
    ("Running", "CncRunning", "BOOL", Shape::Bool, true),
    ("In position", "CncInPosition", "BOOL", Shape::Bool, true),
    ("Position X", "CncX", "LREAL", Shape::Number, true),
    ("Position Y", "CncY", "LREAL", Shape::Number, true),
    ("Position Z", "CncZ", "LREAL", Shape::Number, true),
    ("Reason", "CncReason", "STRING[80]", Shape::Text, true),
];

/// What each standard variable is for, in the declarations.
const COMMENTS: [&str; 11] = [
    "the CNC engine may move the axes",
    "stop along the path while TRUE",
    "feed override in % (100 = programmed feed)",
    "0 no job, 1 staged, 2 running, 3 holding, 4 paused, 5 complete",
    "the source line of the job",
    "a job is running (also while it holds)",
    "the axes are not commanded to move",
    "commanded position X, mm",
    "commanded position Y, mm",
    "commanded position Z, mm",
    "why the machine holds or does not start",
];

fn point(signals: &mut Signals, index: usize) -> &mut Point {
    match index {
        0 => &mut signals.enable,
        1 => &mut signals.feed_hold,
        2 => &mut signals.override_percent,
        3 => &mut signals.state,
        4 => &mut signals.line,
        5 => &mut signals.running,
        6 => &mut signals.in_position,
        7 => &mut signals.position_x,
        8 => &mut signals.position_y,
        9 => &mut signals.position_z,
        _ => &mut signals.reason,
    }
}

fn fits(shape: Shape, kind: &str) -> bool {
    let kind = kind.trim().to_ascii_uppercase();
    let integer = matches!(
        kind.as_str(),
        "SINT" | "INT" | "DINT" | "LINT" | "USINT" | "UINT" | "UDINT" | "ULINT" | "BYTE" | "WORD" | "DWORD"
    );
    match shape {
        Shape::Bool => kind == "BOOL",
        Shape::Integer => integer,
        Shape::Number => integer || kind == "REAL" || kind == "LREAL",
        Shape::Text => kind == "STRING" || (kind.starts_with("STRING[") && kind.ends_with(']')),
    }
}

/// A new setup with the standard variable names of the program instance.
pub fn new_setup() -> Config {
    let mut config = Config::default();
    for (index, (_, name, kind, _, _)) in SIGNALS.iter().enumerate() {
        *point(&mut config.signals, index) = Point { path: (*name).into(), kind: (*kind).into() };
    }
    config
}

/// The declarations of the standard variables, for the program's VAR block.
pub fn declarations() -> String {
    SIGNALS
        .iter()
        .zip(COMMENTS)
        .map(|((_, name, kind, _, _), comment)| {
            let start = if *name == "CncOverride" { " := 100" } else { "" };
            std::format!("{name} : {kind}{start}; (* CNC: {comment} *)\n")
        })
        .collect()
}

/// The setup with full paths (a path without a dot is the program instance's).
fn with_paths(config: &Config, variables: &ProgramVariables) -> Config {
    let mut config = config.clone();
    for index in 0..SIGNALS.len() {
        let point = point(&mut config.signals, index);
        point.path = variables.full_path(&point.path);
    }
    config
}

/// The build mode's answer: the engine's part of `services.json`, or why the build stops.
pub fn build(setup: &serde_json::Value, variables: &ProgramVariables) -> SetupResult {
    let mut result = SetupResult {
        format: exchange::FORMAT,
        setup: setup.clone(),
        ..SetupResult::default()
    };
    if setup.is_null() {
        return result;
    }
    let config: Config = match serde_json::from_value(setup.clone()) {
        Ok(config) => config,
        Err(error) => {
            result.problems.push(format("The CNC engine's setup cannot be read: {}", &[&error.to_string()]));
            return result;
        }
    };
    result.summary = format("Motion every {} ms · job port {}", &[&config.cycle_ms.to_string(), &config.listen]);
    let config = with_paths(&config, variables);
    if let Err(error) = config.check() {
        result.problems.push(format("CNC engine: {}", &[&error]));
    }
    for problem in config.signals.problems() {
        result.problems.push(format("CNC engine: {}", &[&problem]));
    }
    if variables.built {
        for path in config.signals.reads().iter().chain(&config.signals.writes()) {
            let known = variables
                .variables
                .iter()
                .any(|v| variables.full_path(&v.path).eq_ignore_ascii_case(path));
            if !known {
                result.problems.push(format("CNC engine: {} is not in the program.", &[path]));
            }
        }
    }
    if result.problems.is_empty() {
        result.service = Some(ServiceUse {
            id: EXTENSION.into(),
            version: ENGINE_VERSION.into(),
            reads: config.signals.reads(),
            writes: config.signals.writes(),
            config: serde_json::to_value(&config).unwrap_or_default(),
            secrets: Vec::new(),
        });
    }
    result
}

/// The setup window Studio opens from the PLC's extension row.
pub struct Window {
    folder: PathBuf,
    device: String,
    config: Config,
    variables: ProgramVariables,
    variables_seen: Option<SystemTime>,
    written: Option<serde_json::Value>,
    changed: Option<Instant>,
    checked: Instant,
    message: Option<String>,
}

impl Window {
    pub fn open(folder: PathBuf) -> Self {
        let request: SetupRequest = exchange::read(&folder.join(exchange::REQUEST_FILE)).unwrap_or_default();
        let (config, changed, message) = if request.setup.is_null() {
            (new_setup(), Some(Instant::now()), None)
        } else {
            match serde_json::from_value(request.setup.clone()) {
                Ok(config) => (config, None, None),
                Err(error) => (
                    new_setup(),
                    None,
                    Some(format("The CNC engine's setup cannot be read: {}", &[&error.to_string()])),
                ),
            }
        };
        let mut window = Self {
            folder,
            device: request.device,
            config,
            variables: ProgramVariables::default(),
            variables_seen: None,
            written: (!request.setup.is_null()).then_some(request.setup),
            changed,
            checked: Instant::now() - Duration::from_secs(1),
            message,
        };
        window.read_variables();
        window
    }

    pub fn device(&self) -> &str {
        &self.device
    }

    fn read_variables(&mut self) {
        let path = self.folder.join(exchange::VARIABLES_FILE);
        let seen = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if seen != self.variables_seen {
            self.variables_seen = seen;
            self.variables = exchange::read(&path).unwrap_or_default();
        }
    }

    fn hand_over(&mut self) {
        if !self.changed.is_some_and(|at| at.elapsed() >= Duration::from_millis(300)) {
            return;
        }
        self.changed = None;
        let setup = serde_json::to_value(&self.config).unwrap_or_default();
        if self.written.as_ref() == Some(&setup) {
            return;
        }
        let result = build(&setup, &self.variables);
        match exchange::write(&self.folder.join(exchange::RESULT_FILE), &result) {
            Ok(()) => self.written = Some(setup),
            Err(error) => self.message = Some(error),
        }
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let config = &mut self.config;
        egui::Grid::new("cnc-engine-settings").num_columns(2).spacing([16., 6.]).show(ui, |ui| {
            ui.label(tr("Job port"));
            changed |= ui.add(egui::TextEdit::singleline(&mut config.listen).desired_width(180.)).changed();
            ui.end_row();
            ui.label(tr("Motion cycle"));
            changed |= ui.add(egui::DragValue::new(&mut config.cycle_ms).range(1..=50).suffix(" ms")).changed();
            ui.end_row();
            ui.label(tr("Real-time priority"));
            changed |= ui
                .add(egui::DragValue::new(&mut config.priority).range(0..=54))
                .on_hover_text(tr("0 = normal. On Linux 1–54 runs the motion with SCHED_FIFO, below the runtime's scan (55)."))
                .changed();
            ui.end_row();
            ui.label(tr("Exchange with the program"));
            changed |= ui.add(egui::DragValue::new(&mut config.interval_ms).range(10..=1000).suffix(" ms")).changed();
            ui.end_row();
            ui.label(tr("Junction deviation"));
            changed |= ui
                .add(egui::DragValue::new(&mut config.junction_deviation_mm).range(0.001..=10.).speed(0.001).suffix(" mm"))
                .on_hover_text(tr("How far the path may leave a corner when it is passed at speed."))
                .changed();
            ui.end_row();
            ui.label(tr("Highest feed override"));
            changed |= ui.add(egui::DragValue::new(&mut config.max_override_percent).range(100..=200).suffix(" %")).changed();
            ui.end_row();
        });
        ui.add_space(8.);
        ui.strong(tr("Axes"));
        egui::Grid::new("cnc-engine-axes").num_columns(5).spacing([16., 6.]).show(ui, |ui| {
            ui.label("");
            ui.weak(tr("Highest speed"));
            ui.weak(tr("Acceleration"));
            ui.weak(tr("Jog speed"));
            ui.weak(tr("Travel (soft limits)"));
            ui.end_row();
            for (name, axis) in ["X", "Y", "Z"].iter().zip(config.axes.iter_mut()) {
                ui.label(*name);
                changed |= ui
                    .add(egui::DragValue::new(&mut axis.max_speed_mm_min).range(1..=100_000).suffix(" mm/min"))
                    .changed();
                changed |= ui
                    .add(egui::DragValue::new(&mut axis.acceleration_mm_s2).range(1..=100_000).suffix(" mm/s²"))
                    .changed();
                changed |= ui
                    .add(egui::DragValue::new(&mut axis.jog_speed_mm_min).range(1..=100_000).suffix(" mm/min"))
                    .on_hover_text(tr("The speed of a jog from the pendant; at most the highest speed."))
                    .changed();
                ui.horizontal(|ui| {
                    let mut limited = axis.travel_mm.is_some();
                    if ui.checkbox(&mut limited, "").on_hover_text(tr("Jogging stops at the axis' travel.")).changed() {
                        axis.travel_mm = limited.then_some([0., 100.]);
                        changed = true;
                    }
                    if let Some([low, high]) = axis.travel_mm.as_mut() {
                        changed |= ui.add(egui::DragValue::new(low).speed(1.).suffix(" mm")).changed();
                        ui.label("–");
                        changed |= ui.add(egui::DragValue::new(high).speed(1.).suffix(" mm")).changed();
                    } else {
                        ui.weak(tr("none"));
                    }
                });
                ui.end_row();
            }
        });
        changed
    }

    fn signals_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("Standard names")).clicked() {
                self.config.signals = new_setup().signals;
                changed = true;
            }
            if ui.button(tr("Copy the declarations")).clicked() {
                ui.ctx().copy_text(declarations());
                self.message = Some(tr("The declarations are copied. Paste them into the program's VAR block.").into());
            }
        });
        let variables = self.variables.variables.clone();
        egui::Grid::new("cnc-engine-signals").num_columns(4).striped(true).spacing([16., 6.]).show(ui, |ui| {
            ui.weak(tr("Signal"));
            ui.weak(tr("Variable"));
            ui.weak(tr("Type"));
            ui.weak("");
            ui.end_row();
            for (index, (label, _, _, shape, written)) in SIGNALS.iter().enumerate() {
                ui.label(tr(label));
                let point = point(&mut self.config.signals, index);
                let shown = if point.is_set() { point.path.clone() } else { "—".into() };
                egui::ComboBox::from_id_salt(("cnc-engine-signal", index))
                    .width(260.)
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(!point.is_set(), "—").clicked() {
                            *point = Point::default();
                            changed = true;
                        }
                        for variable in variables.iter().filter(|v| fits(*shape, &v.kind)) {
                            let chosen = point.path.eq_ignore_ascii_case(&variable.path);
                            if ui.selectable_label(chosen, &variable.path).on_hover_text(&variable.comment).clicked() {
                                *point = Point { path: variable.path.clone(), kind: variable.kind.clone() };
                                changed = true;
                            }
                        }
                    });
                ui.monospace(&point.kind);
                ui.weak(if *written { tr("written by the engine") } else { tr("read by the engine") });
                ui.end_row();
            }
        });
        if variables.is_empty() {
            ui.weak(tr("Build the program in Studio (or declare the variables) to choose them here."));
        }
        changed
    }
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        crate::theme::follow(ctx);
        if self.checked.elapsed() >= Duration::from_millis(500) {
            self.checked = Instant::now();
            if !self.folder.is_dir() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            self.read_variables();
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading(tr("CNC engine on the PLC"));
                ui.label(tr("The runtime starts the CNC engine beside itself. The program gives it Enable, Feed hold and the feed override, and reads its state, line and position back."));
                ui.add_space(8.);
                let mut changed = self.settings_ui(ui);
                ui.add_space(12.);
                ui.strong(tr("Signals of the program"));
                changed |= self.signals_ui(ui);
                if changed {
                    self.changed = Some(Instant::now());
                }
                let result = build(&serde_json::to_value(&self.config).unwrap_or_default(), &self.variables);
                ui.add_space(8.);
                for problem in &result.problems {
                    ui.colored_label(crate::theme::warning(), problem);
                }
                if let Some(message) = &self.message {
                    ui.label(message);
                }
            });
        });
        self.hand_over();
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if self.changed.is_some() {
            self.changed = Some(Instant::now() - Duration::from_secs(1));
            self.hand_over();
        }
    }
}

/// The build mode: reads the request and the variables in `folder` and writes the result.
pub fn build_in(folder: &Path) -> Result<(), String> {
    let request: SetupRequest = exchange::read(&folder.join(exchange::REQUEST_FILE))?;
    let variables: ProgramVariables = exchange::read(&folder.join(exchange::VARIABLES_FILE)).unwrap_or_default();
    exchange::write(&folder.join(exchange::RESULT_FILE), &build(&request.setup, &variables))
}

#[cfg(test)]
mod tests {
    use super::*;
    use plc_runtime_client::extension_setup::Variable;

    fn variables(built: bool) -> ProgramVariables {
        ProgramVariables {
            format: 1,
            instance: "MainInstance".into(),
            built,
            variables: SIGNALS
                .iter()
                .map(|(_, name, kind, _, _)| Variable { path: (*name).into(), kind: (*kind).into(), comment: String::new() })
                .collect(),
        }
    }

    #[test]
    fn the_standard_setup_builds_the_engines_service_with_full_paths() {
        let setup = serde_json::to_value(new_setup()).unwrap();
        let result = build(&setup, &variables(true));
        assert!(result.problems.is_empty(), "{:?}", result.problems);
        result.check(EXTENSION).unwrap();
        let service = result.service.unwrap();
        assert_eq!(service.reads, ["MainInstance.CncEnable", "MainInstance.CncFeedHold", "MainInstance.CncOverride"]);
        assert_eq!(service.writes.len(), 8);
        let config: Config = serde_json::from_value(service.config).unwrap();
        assert_eq!(config.signals.enable.path, "MainInstance.CncEnable");
        config.check().unwrap();
        // A built program without the variables stops the build.
        let mut missing = variables(true);
        missing.variables.remove(0);
        let refused = build(&setup, &missing);
        assert!(refused.service.is_none());
        assert_eq!(refused.problems, ["CNC engine: MainInstance.CncEnable is not in the program."]);
        // No setup: nothing to run.
        assert!(build(&serde_json::Value::Null, &variables(true)).service.is_none());
        // The declarations name every standard variable.
        let text = declarations();
        assert!(text.contains("CncOverride : INT := 100;") && text.contains("CncReason : STRING[80];"));
    }

    #[test]
    fn the_build_mode_answers_through_the_folder() {
        let folder = std::env::temp_dir().join(std::format!("procerion-cnc-engine-setup-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        exchange::write(
            &folder.join(exchange::REQUEST_FILE),
            &SetupRequest { extension: EXTENSION.into(), setup: serde_json::to_value(new_setup()).unwrap(), ..SetupRequest::default() },
        )
        .unwrap();
        exchange::write(&folder.join(exchange::VARIABLES_FILE), &variables(false)).unwrap();
        build_in(&folder).unwrap();
        let result: SetupResult = exchange::read(&folder.join(exchange::RESULT_FILE)).unwrap();
        assert!(result.service.is_some());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

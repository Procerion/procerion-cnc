#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! The CNC tool (package org.procerion.cnc): the machine setup, the G-code program and its
//! toolpath preview for a Logic Studio project. Studio starts it with `--data <folder>`
//! (`plc_runtime_client::project_tool`) and keeps what it writes in the project file.
//!
//! The same program is the setup tool of the CNC engine on a PLC (`--setup DIR` with a window,
//! `--build DIR` without), see [`procerion_cnc::engine_setup`].

use eframe::egui;
use plc_runtime_client::project_tool::{
    self, BuildSymbols, ToolData, ToolResult, BUILD_FILE, DATA_FILE, RESULT_FILE,
};
use procerion_cnc::{i18n::tr, machine, theme, visu};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// The setup steps before the preview: machine, axes, operator and visu.
const SETUP_STEPS: usize = 3;
/// How long the tool waits after a change before Studio gets it.
const SETTLE: Duration = Duration::from_millis(300);

fn main() -> eframe::Result<()> {
    procerion_cnc::i18n::load();
    let args: Vec<String> = std::env::args().collect();
    let after = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(PathBuf::from);
    if let Some(folder) = after("--build") {
        if let Err(error) = procerion_cnc::engine_setup::build_in(&folder) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if let Some(folder) = after("--setup") {
        let window = procerion_cnc::engine_setup::Window::open(folder);
        let title = format!("{} · {}", window.device(), tr("CNC engine on the PLC"));
        return eframe::run_native(
            &title,
            eframe::NativeOptions {
                viewport: egui::ViewportBuilder::default()
                    .with_inner_size([980.0, 820.0])
                    .with_min_inner_size([640.0, 480.0]),
                ..Default::default()
            },
            Box::new(move |_| Ok(Box::new(window))),
        );
    }
    let folder = args
        .iter()
        .position(|a| a == "--data")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let app = match folder {
        Some(folder) => Tool::open(folder),
        None => Err(tr("Start the CNC tool from a project in Procerion Logic Studio.").to_owned()),
    };
    let title = match &app {
        Ok(tool) if !tool.project.is_empty() => format!("CNC · {}", tool.project),
        _ => "Procerion CNC".to_owned(),
    };
    eframe::run_native(
        &title,
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1280.0, 860.0])
                .with_min_inner_size([720.0, 520.0]),
            ..Default::default()
        },
        Box::new(move |_| {
            Ok(match app {
                Ok(tool) => Box::new(tool) as Box<dyn eframe::App>,
                Err(message) => Box::new(Failed(message)),
            })
        }),
    )
}

/// The tool could not start: says why.
struct Failed(String);

impl eframe::App for Failed {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Procerion CNC");
            ui.label(&self.0);
        });
    }
}

struct Tool {
    folder: PathBuf,
    project: String,
    config: machine::Configuration,
    /// The setup step shown, before the preview.
    step: Option<usize>,
    preview: machine::Preview,
    /// The data as Studio last got it, so only changes are written.
    written: serde_json::Value,
    changed: Option<Instant>,
    checked: Instant,
    build: Option<(SystemTime, BuildSymbols)>,
    message: Option<(bool, String)>,
    /// The stored data could not be read: nothing is written over it.
    unreadable: bool,
}

impl Tool {
    fn open(folder: PathBuf) -> Result<Self, String> {
        let given: ToolData = project_tool::read(&folder.join(DATA_FILE))?;
        let new = given.data.is_null() || given.data.as_object().is_some_and(|o| o.is_empty());
        let (config, unreadable, message) = if new {
            (machine::Configuration::default(), false, None)
        } else {
            match serde_json::from_value::<machine::Configuration>(given.data.clone()) {
                Ok(config) => (config, false, None),
                Err(error) => (
                    machine::Configuration::default(),
                    true,
                    Some((false, procerion_cnc::i18n::format("The CNC data of the project cannot be read: {}", &[&error.to_string()]))),
                ),
            }
        };
        Ok(Self {
            folder,
            project: given.project,
            written: if new { serde_json::Value::Null } else { given.data },
            config,
            step: new.then_some(0),
            preview: machine::Preview::default(),
            changed: None,
            checked: Instant::now(),
            build: None,
            message,
            unreadable,
        })
    }

    /// Gives Studio the data when it has changed and settled (or at once with `now`).
    fn hand_over(&mut self, now: bool) {
        if self.unreadable || !self.changed.is_some_and(|at| now || at.elapsed() >= SETTLE) {
            return;
        }
        self.changed = None;
        let data = without_nulls(serde_json::to_value(&self.config).unwrap_or_default());
        if data == self.written {
            return;
        }
        let result = ToolResult { format: project_tool::FORMAT, data: data.clone(), summary: summary(&self.config) };
        if let Err(error) = result.check().and_then(|()| project_tool::write(&self.folder.join(RESULT_FILE), &result)) {
            self.message = Some((false, error));
            return;
        }
        self.written = data;
    }

    /// Reads a new build from Studio; closes when Studio has removed the folder.
    fn look_at_the_folder(&mut self, ctx: &egui::Context) {
        if self.checked.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.checked = Instant::now();
        if !self.folder.is_dir() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let path = self.folder.join(BUILD_FILE);
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        match modified {
            None => self.build = None,
            Some(time) if self.build.as_ref().is_none_or(|(seen, _)| *seen != time) => {
                self.build = project_tool::read::<BuildSymbols>(&path).ok().map(|b| (time, b));
            }
            _ => {}
        }
    }

    fn setup_ui(&mut self, ui: &mut egui::Ui, step: usize) {
        let titles = [tr("Machine"), tr("Axes"), tr("Operator & Visu")];
        ui.horizontal_wrapped(|ui| {
            for (index, title) in titles.iter().enumerate() {
                if ui.selectable_label(index == step, format!("{}  {title}", index + 1)).clicked() {
                    self.step = Some(index);
                }
                ui.label("›");
            }
            if ui.selectable_label(step == SETUP_STEPS, tr("Review")).clicked() {
                self.step = Some(SETUP_STEPS);
            }
        });
        ui.separator();
        machine::setup(ui, &mut self.config, step);
        ui.add_space(12.);
        let valid = self.config.validate();
        if let Err(error) = &valid {
            ui.colored_label(theme::warning(), error);
        }
        ui.horizontal(|ui| {
            if step > 0 && ui.button(tr("Back")).clicked() {
                self.step = Some(step - 1);
            }
            let next = if step < SETUP_STEPS { tr("Next step ›") } else { tr("Open the preview") };
            if ui.add_enabled(valid.is_ok(), egui::Button::new(next)).clicked() {
                self.step = (step < SETUP_STEPS).then_some(step + 1);
            }
        });
    }

    fn export_ui(&mut self, ui: &mut egui::Ui) {
        let Some(screen) = self.config.operator_panel.clone() else { return };
        let Some(bindings) = &screen.watch else { return };
        ui.horizontal_wrapped(|ui| {
            let map = match &self.build {
                None => Err(tr("Build the project in Studio to export the OpenPLC panel.").to_owned()),
                Some((_, build)) => serde_json::from_value::<Vec<plc_studio::watch_data::Variable>>(
                    serde_json::Value::Array(build.variables.clone()),
                )
                .map_err(|e| e.to_string())
                .and_then(|variables| visu::OpenPlcMap::resolve(&build.program, &variables, bindings)),
            };
            match map {
                Ok(map) => {
                    if ui.button(tr("Export OpenPLC panel…")).clicked() {
                        export(&screen, map, &mut self.message);
                    }
                }
                Err(error) => {
                    ui.weak(error);
                }
            }
        });
    }
}

fn export(screen: &visu::Definition, map: visu::OpenPlcMap, message: &mut Option<(bool, String)>) {
    let mut panel = screen.clone();
    panel.openplc = Some(map);
    let Some(path) = rfd::FileDialog::new()
        .set_file_name("cnc-openplc.visu.json")
        .add_filter("Visu screen", &["json"])
        .save_file()
    else {
        return;
    };
    *message = Some(
        match serde_json::to_vec_pretty(&panel)
            .map_err(|e| e.to_string())
            .and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string()))
        {
            Ok(()) => (true, procerion_cnc::i18n::format("Panel saved to {}", &[&path.display().to_string()])),
            Err(error) => (false, error),
        },
    );
}

/// One line for Studio's project tree.
fn summary(config: &machine::Configuration) -> String {
    let lines = config.program.lines().filter(|l| !l.trim().is_empty()).count();
    let text = procerion_cnc::i18n::format("{} · {} lines of G-code", &[&config.name, &lines.to_string()]);
    text.chars().take(200).collect()
}

/// TOML holds no `null`: empty optional fields are left out (they read back as none).
fn without_nulls(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(fields) => serde_json::Value::Object(
            fields.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k, without_nulls(v))).collect(),
        ),
        serde_json::Value::Array(items) => serde_json::Value::Array(items.into_iter().map(without_nulls).collect()),
        other => other,
    }
}

impl eframe::App for Tool {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        theme::follow(ctx);
        self.look_at_the_folder(ctx);
        let before = self.config.clone();
        egui::TopBottomPanel::top("cnc-tool-top").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(&self.config.name);
                ui.weak(self.config.machine.label());
                if self.step.is_none() && ui.button(tr("Machine setup …")).clicked() {
                    self.step = Some(0);
                }
                self.export_ui(ui);
            });
            if let Some((ok, text)) = &self.message {
                let color = if *ok { theme::success() } else { theme::error() };
                ui.colored_label(color, text);
            }
        });
        egui::CentralPanel::default().show(ctx, |ui| match self.step {
            Some(step) => {
                egui::ScrollArea::vertical().id_salt("cnc-setup").show(ui, |ui| self.setup_ui(ui, step));
            }
            None => {
                egui::ScrollArea::vertical().id_salt("cnc-preview").show(ui, |ui| {
                    self.preview.show(ui, &mut self.config);
                });
            }
        });
        if self.config != before {
            self.changed = Some(Instant::now());
        }
        self.hand_over(false);
        if self.changed.is_some() {
            ctx.request_repaint_after(SETTLE);
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if self.changed.is_some() {
            self.hand_over(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, data: serde_json::Value) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("procerion-cnc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let given = ToolData { format: project_tool::FORMAT, tool: "org.procerion.cnc/cnc".into(), project: "Shop".into(), data, ..Default::default() };
        project_tool::write(&dir.join(DATA_FILE), &given).unwrap();
        dir
    }

    #[test]
    fn a_new_project_starts_the_setup_and_a_change_reaches_studio_without_nulls() {
        let dir = folder("new", serde_json::Value::Null);
        let mut tool = Tool::open(dir.clone()).unwrap();
        assert_eq!(tool.step, Some(0));
        tool.config.name = "Router".into();
        tool.changed = Some(Instant::now());
        tool.hand_over(true);
        let result: ToolResult = project_tool::read(&dir.join(RESULT_FILE)).unwrap();
        result.check().unwrap();
        assert_eq!(result.data["name"], "Router");
        assert!(result.summary.starts_with("Router · "));
        let back: machine::Configuration = serde_json::from_value(result.data).unwrap();
        assert_eq!(back, tool.config);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stored_data_opens_the_preview_and_unreadable_data_is_never_overwritten() {
        let config = machine::Configuration::for_machine(machine::Machine::Lathe);
        let dir = folder("stored", without_nulls(serde_json::to_value(&config).unwrap()));
        let tool = Tool::open(dir.clone()).unwrap();
        assert_eq!(tool.step, None);
        assert_eq!(tool.config, config);
        std::fs::remove_dir_all(&dir).unwrap();
        let dir = folder("broken", serde_json::json!({"machine": 7}));
        let mut tool = Tool::open(dir.clone()).unwrap();
        assert!(tool.unreadable);
        tool.changed = Some(Instant::now());
        tool.hand_over(true);
        assert!(!dir.join(RESULT_FILE).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

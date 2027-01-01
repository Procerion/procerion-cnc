//! Offline CNC planning and operator preview. This module never sends motion or I/O commands.

const MAX_PROGRAM_BYTES: usize = 512 * 1024;
use crate::theme;
use eframe::egui::{self, RichText, Stroke, Vec2};
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Machine {
    Milling,
    Cutting,
    Lathe,
}
impl Machine {
    pub fn label(self) -> &'static str {
        match self {
            Self::Milling => crate::i18n::tr("3-axis milling"),
            Self::Cutting => crate::i18n::tr("2-axis cutting table"),
            Self::Lathe => crate::i18n::tr("Lathe · X / Z"),
        }
    }
    fn detail(self) -> &'static str {
        match self {
            Self::Milling => crate::i18n::tr("X / Y / Z · spindle layout"),
            Self::Cutting => crate::i18n::tr("X / Y · laser / plasma layout"),
            Self::Lathe => crate::i18n::tr("X / Z · turning layout"),
        }
    }
    fn axes(self) -> &'static [&'static str] {
        match self {
            Self::Milling => &["X", "Y", "Z"],
            Self::Cutting => &["X", "Y"],
            Self::Lathe => &["X", "Z"],
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Visu {
    Standard,
    Compact,
}
impl Visu {
    fn name(self) -> &'static str {
        match self {
            Self::Standard => "CNC Standard",
            Self::Compact => "CNC Compact",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Axis {
    pub name: String,
    pub travel_mm: u32,
    #[serde(default)]
    pub work_zero_mm: u32,
    pub home_positive: bool,
}
impl Axis {
    fn program_limits_mm(&self) -> (f64, f64) {
        let offset = f64::from(self.work_zero_mm);
        (0. - offset, f64::from(self.travel_mm) - offset)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub name: String,
    pub machine: Machine,
    pub visu: Visu,
    pub program: String,
    #[serde(default = "default_rapid_rate")]
    pub rapid_mm_min: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operator_panel: Option<crate::visu::Definition>,
    pub axes: Vec<Axis>,
}
fn default_rapid_rate() -> u32 {
    3000
}

impl Default for Configuration {
    fn default() -> Self {
        Self::for_machine(Machine::Milling)
    }
}
impl Configuration {
    pub fn for_machine(machine: Machine) -> Self {
        Self {name:machine.label().into(),machine,axes:machine.axes().iter().enumerate().map(|(i,n)|Axis{name:(*n).into(),travel_mm:[600,400,300][i],work_zero_mm:0,home_positive:false}).collect(),visu:Visu::Standard,program:match machine {
            Machine::Milling=>"(Pocket outline - offline preview)\nG21 G90\nG0 X20 Y20 Z10\nG1 Z2 F300\nG1 X120 Y20 F1200\nG1 X120 Y80\nG1 X20 Y80\nG1 X20 Y20\nG0 Z10\n",
            Machine::Cutting=>"(Contour - offline preview)\nG21 G90\nG0 X20 Y20\nG1 X140 Y20 F1200\nG1 X140 Y100\nG1 X20 Y100\nG1 X20 Y20\n",
            Machine::Lathe=>"(X/Z contour - offline preview)\nG21 G90\nG0 X20 Z10\nG1 Z100 F600\nG1 X40\nG1 Z10\nG1 X20\n",
        }.into(),rapid_mm_min:default_rapid_rate(),operator_panel:None}
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty()
            || self.name.chars().count() > 128
            || self.name.chars().any(char::is_control)
        {
            return Err(crate::i18n::tr("Enter a project name (1–128 characters).").into());
        }
        if self.axes.len() != self.machine.axes().len()
            || self
                .axes
                .iter()
                .zip(self.machine.axes())
                .any(|(a, n)| a.name != *n || !(1..=100000).contains(&a.travel_mm))
        {
            return Err(crate::i18n::tr("Each machine axis needs a travel of 1–100000 mm.").into());
        }
        if self
            .axes
            .iter()
            .any(|axis| axis.work_zero_mm > axis.travel_mm)
        {
            return Err(crate::i18n::tr("Work zero must be within the axis travel.").into());
        }
        if !(1..=50000).contains(&self.rapid_mm_min) {
            return Err(crate::i18n::tr("Preview rapid rate must be 1–50000 mm/min.").into());
        }
        if self.program.len() > MAX_PROGRAM_BYTES || self.program.contains('\0') {
            return Err(crate::i18n::tr("Preview program exceeds 512 KiB or contains a null character.").into());
        }
        Ok(())
    }
}
use procerion_gcode::{words, Segment, SegmentKind};

#[derive(Clone, Debug)]
pub struct Toolpath {
    pub segments: Vec<Segment>,
    pub seconds: f64,
}
pub fn parse(config: &Configuration) -> Result<Toolpath, String> {
    parse_program(config, true)
}

fn simulation_job(config: &Configuration) -> Result<crate::simulation::Job, String> {
    use crate::simulation::{Job, Move, MAX_JOB_BYTES};
    if config.program.len() > MAX_JOB_BYTES {
        return Err(crate::i18n::tr("Simulation job exceeds 256 KiB.").into());
    }
    for (index, line) in config.program.lines().enumerate() {
        for (letter, value) in words(line).map_err(|error| format!("Line {}: {error}", index + 1))? {
            let supported = match letter {
                'G' => matches!(value, 0. | 1. | 2. | 3. | 4. | 17. | 18. | 19. | 20. | 21. | 49. | 54. | 90. | 91. | 94.),
                'M' => matches!(value, 2. | 30.),
                'X' | 'Y' | 'Z' | 'I' | 'J' | 'K' | 'R' | 'P' | 'F' | 'N' | 'O' => true,
                _ => false,
            };
            if !supported {
                return Err(format!("Line {}: {letter}{value} is unsupported by CNC simulation.", index + 1));
            }
        }
    }
    let path = parse(config)?;
    let mut limits = [[0.; 2]; 3];
    for axis in &config.axes {
        if let Some(index) = ["X", "Y", "Z"].iter().position(|name| axis.name == *name) {
            let (low, high) = axis.program_limits_mm();
            limits[index] = [low, high];
        }
    }
    Job::new(config.name.clone(), config.program.clone(), limits,
        path.segments.into_iter().map(|step| Move {
            to: step.to, seconds: step.seconds, line: step.line, dwell: step.kind == SegmentKind::Dwell,
        }).collect())
}

fn parse_program(config: &Configuration, check_travel: bool) -> Result<Toolpath, String> {
    config.validate()?;
    let axes = ["X", "Y", "Z"].map(|name| {
        config.axes.iter().find(|axis| axis.name == name).map(|axis| {
            let (low, high) = axis.program_limits_mm();
            [low, high]
        })
    });
    let mut segments = Vec::new();
    let seconds = procerion_gcode::interpret(
        config.program.as_bytes(),
        procerion_gcode::Settings {
            axes,
            rapid_mm_min: config.rapid_mm_min,
            check_travel,
            arc_preview_limit: Some(100_000),
        },
        |segment| {
            segments.push(segment);
            Ok(())
        },
    )?;
    Ok(Toolpath { segments, seconds })
}
fn fit_work_offset(config: &mut Configuration) -> Result<bool, String> {
    let path = parse_program(config, false)?;
    let (minimum, maximum) = path.bounds();
    let mut proposed = config.clone();
    for axis in &mut proposed.axes {
        let i = match axis.name.as_str() {
            "X" => 0,
            "Y" => 1,
            _ => 2,
        };
        let lower = (-minimum[i]).ceil().max(0.);
        let upper = (f64::from(axis.travel_mm) - maximum[i]).floor();
        if lower > upper {
            return Err(crate::i18n::format(
                "{} spans {} to {} mm. No whole-millimetre offset fits within {} mm of travel.",
                &[
                    &axis.name,
                    &format!("{:.3}", minimum[i]),
                    &format!("{:.3}", maximum[i]),
                    &axis.travel_mm.to_string(),
                ],
            ));
        }
        axis.work_zero_mm = f64::from(axis.work_zero_mm).clamp(lower, upper) as u32;
    }
    parse(&proposed)?;
    let changed = proposed.axes != config.axes;
    config.axes = proposed.axes;
    Ok(changed)
}

impl Toolpath {
    fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let mut minimum = self.segments[0].from;
        let mut maximum = minimum;
        for segment in &self.segments {
            for axis in 0..3 {
                minimum[axis] = minimum[axis].min(segment.to[axis]);
                maximum[axis] = maximum[axis].max(segment.to[axis]);
            }
        }
        (minimum, maximum)
    }

    fn start_time(&self, index: usize) -> f64 {
        index
            .checked_sub(1)
            .map_or(0., |previous| self.segments[previous].end_seconds)
    }

    fn sample(&self, elapsed: f64) -> ([f64; 3], usize, f64) {
        let index = self
            .segments
            .partition_point(|segment| segment.end_seconds <= elapsed);
        if let Some(segment) = self.segments.get(index) {
            let t = ((elapsed - self.start_time(index)) / segment.seconds).clamp(0., 1.);
            return (
                std::array::from_fn(|axis| {
                    segment.from[axis] + (segment.to[axis] - segment.from[axis]) * t
                }),
                index,
                segment.feed,
            );
        }
        let last = self.segments.len() - 1;
        (self.segments[last].to, last, 0.)
    }
}
fn panel() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::panel())
        .stroke(Stroke::new(1_f32, theme::border()))
        .corner_radius(6)
        .inner_margin(12)
}
fn tag(ui: &mut egui::Ui, text: &str) {
    procerion_ui::pill(ui, text, theme::accent());
}
/// The question a step of the setup asks, and what it is for.
fn step_title(ui: &mut egui::Ui, title: &str, text: &str) {
    ui.label(RichText::new(title).size(18.));
    ui.label(RichText::new(text).color(theme::muted()));
    ui.add_space(6.);
}
pub fn setup(ui: &mut egui::Ui, config: &mut Configuration, step: usize) {
    match step {
        0 => {
            step_title(
                ui,
                crate::i18n::tr("What are you building?"),
                crate::i18n::tr("Choose a machine layout. The preview is offline; the CNC engine on the PLC runs the machine."),
            );
            let count = if ui.available_width() > 650. { 3 } else { 1 };
            for chunk in [Machine::Milling, Machine::Cutting, Machine::Lathe].chunks(count) {
                ui.columns(count, |columns| {
                    for (machine, ui) in chunk.iter().zip(columns) {
                        let selected = config.machine == *machine;
                        let frame = panel()
                            .stroke(Stroke::new(
                                if selected { 2_f32 } else { 1_f32 },
                                if selected {
                                    theme::accent()
                                } else {
                                    theme::border()
                                },
                            ))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.set_min_height(84.);
                                ui.label(
                                    RichText::new(match machine {
                                        Machine::Milling => "X · Y · Z",
                                        Machine::Cutting => "X · Y",
                                        Machine::Lathe => "X · Z",
                                    })
                                    .size(25.)
                                    .color(theme::accent()),
                                );
                                ui.strong(machine.label());
                                procerion_ui::note(ui, machine.detail());
                            });
                        if ui
                            .interact(
                                frame.response.rect,
                                ui.scope_id().with(format!("machine-{machine:?}")),
                                egui::Sense::click(),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            let name = config.name.clone();
                            let old = config.machine.label();
                            *config = Configuration::for_machine(*machine);
                            if name != old {
                                config.name = name;
                            }
                        }
                    }
                });
                ui.add_space(8.);
            }
            name_field(ui, config);
        }
        1 => {
            step_title(
                ui,
                crate::i18n::tr("Give your axes room to move"),
                crate::i18n::tr("Define the planning envelope in millimetres. The axes' speed and acceleration are set up for the CNC engine on the PLC."),
            );
            ui.horizontal_wrapped(|ui| {
                procerion_ui::column(ui, crate::i18n::tr("Preview rapid rate"));
                ui.add(
                    egui::DragValue::new(&mut config.rapid_mm_min)
                        .range(1..=50000)
                        .suffix(" mm/min"),
                )
                .on_hover_text(crate::i18n::tr("Constant G0 rate used to estimate preview time"));
            });
            ui.add_space(6.);
            if ui.available_width() >= 760. {
                ui.columns(2, |columns| {
                    axis_fields(&mut columns[0], config);
                    envelope_preview(&mut columns[1], config);
                });
            } else {
                axis_fields(ui, config);
                ui.add_space(14.);
                envelope_preview(ui, config);
            }
        }
        2 => {
            step_title(
                ui,
                crate::i18n::tr("Your operator workspace"),
                crate::i18n::tr("A virtual operator preview is included. Pick the layout that suits your screen."),
            );
            let count = if ui.available_width() >= 620. { 2 } else { 1 };
            ui.columns(count, |columns| {
                for (index, (style, title, detail)) in [
                    (
                        Visu::Standard,
                        Visu::Standard.name(),
                        crate::i18n::tr("Program, toolpath and axis positions"),
                    ),
                    (
                        Visu::Compact,
                        Visu::Compact.name(),
                        crate::i18n::tr("Toolpath first, program on demand"),
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    let ui = &mut columns[index % count];
                    let selected = config.visu == style;
                    let (width, color) =
                        if selected { (2_f32, theme::accent()) } else { (1_f32, theme::border()) };
                    let frame = panel().stroke(Stroke::new(width, color)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.strong(title);
                        procerion_ui::note(ui, detail);
                        mini_preview(ui, style);
                    });
                    if ui
                        .interact(frame.response.rect, ui.scope_id().with(title), egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        config.visu = style;
                    }
                }
            });
            ui.add_space(6.);
            procerion_ui::note(ui, crate::i18n::tr("Play, pause and inspect the example. The operator panel is a program of its own and can have a pendant."));
        }
        _ => {
            step_title(
                ui,
                crate::i18n::tr("Your CNC workspace is prepared"),
                crate::i18n::tr("Review the setup, then open the operator preview."),
            );
            procerion_ui::card(ui, &config.name, |ui| {
                if config.name != config.machine.label() {
                    ui.label(config.machine.label());
                }
                ui.horizontal_wrapped(|ui| {
                    for axis in &config.axes {
                        tag(ui, &format!("{} · {} mm", axis.name, axis.travel_mm));
                    }
                    tag(ui, config.visu.name());
                });
                ui.add_space(6.);
                ui.label(crate::i18n::tr("Included: machine setup, example G0/G1 program, toolpath preview and virtual position display."));
                procerion_ui::note(ui, crate::i18n::tr("The preview does not control the machine. The CNC engine does; it is set up under the PLC in Studio."));
            });
        }
    }
}
/// Where X, Y and Z stand in a position.
fn axis_index(name: &str) -> usize {
    match name {
        "X" => 0,
        "Y" => 1,
        _ => 2,
    }
}
fn name_field(ui: &mut egui::Ui, config: &mut Configuration) {
    procerion_ui::column(ui, crate::i18n::tr("Project name"));
    let width = ui.available_width().min(460.);
    ui.add(procerion_ui::field(&mut config.name).desired_width(width).char_limit(128));
}
fn axis_fields(ui: &mut egui::Ui, config: &mut Configuration) {
    egui::Grid::new("motion-axes")
        .striped(true)
        .spacing(Vec2::new(18., 10.))
        .show(ui, |ui| {
            procerion_ui::column(ui, crate::i18n::tr("Axis"));
            procerion_ui::column(ui, crate::i18n::tr("Travel (mm)"));
            procerion_ui::column(ui, crate::i18n::tr("Work zero (mm)"))
                .on_hover_text(crate::i18n::tr("Distance from the lower travel limit to program zero"));
            procerion_ui::column(ui, crate::i18n::tr("Planned home"));
            ui.end_row();
            for axis in &mut config.axes {
                ui.label(RichText::new(&axis.name).size(20.).color(theme::axis(axis_index(&axis.name))));
                if ui
                    .add(egui::DragValue::new(&mut axis.travel_mm).range(1..=100000))
                    .changed()
                {
                    axis.work_zero_mm = axis.work_zero_mm.min(axis.travel_mm);
                }
                ui.add(egui::DragValue::new(&mut axis.work_zero_mm).range(0..=axis.travel_mm))
                    .on_hover_text(crate::i18n::tr("Distance from the lower travel limit to program zero"));
                egui::ComboBox::from_id_salt((&axis.name, "home"))
                    .width(95.)
                    .selected_text(if axis.home_positive {
                        crate::i18n::tr("Positive end")
                    } else {
                        crate::i18n::tr("Negative end")
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut axis.home_positive, false, crate::i18n::tr("Negative end"));
                        ui.selectable_value(&mut axis.home_positive, true, crate::i18n::tr("Positive end"));
                    });
                ui.end_row();
            }
        });
}
fn envelope_preview(ui: &mut egui::Ui, config: &Configuration) {
    procerion_ui::card(ui, crate::i18n::tr("Planned working envelope"), |ui| {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 185.), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 6, theme::editor());
        // Normalize the diagram independently of axis travel so long/thin machines remain readable.
        let origin = rect.center() + Vec2::new(0., 55.);
        let x = Vec2::new(rect.width().min(330.) * 0.34, -42.);
        let y = Vec2::new(-rect.width().min(330.) * 0.34, -42.);
        let z = Vec2::new(0., -52.);
        let base = [origin, origin + x, origin + x + y, origin + y];
        for i in 0..4 {
            painter.line_segment(
                [base[i], base[(i + 1) % 4]],
                Stroke::new(1.5_f32, theme::accent()),
            );
            if config.machine == Machine::Milling {
                painter.line_segment([base[i], base[i] + z], Stroke::new(1_f32, theme::border()));
                painter.line_segment(
                    [base[i] + z, base[(i + 1) % 4] + z],
                    Stroke::new(1_f32, theme::border()),
                );
            }
        }
        for axis in &config.axes {
            let direction = match axis.name.as_str() {
                "X" => x,
                "Y" => y,
                _ => {
                    if config.machine == Machine::Lathe {
                        y
                    } else {
                        z
                    }
                }
            };
            let color = theme::axis(axis_index(&axis.name));
            painter.arrow(origin, direction, Stroke::new(2_f32, color));
            painter.text(
                origin + direction * 1.15,
                egui::Align2::CENTER_CENTER,
                &axis.name,
                egui::FontId::proportional(16.),
                color,
            );
        }
        ui.horizontal_wrapped(|ui| {
            for axis in &config.axes {
                tag(ui, &format!("{} · {} mm", axis.name, axis.travel_mm));
            }
        });
        procerion_ui::note(
            ui,
            crate::i18n::tr("Diagram is schematic. Home directions are planning settings, not a homed machine."),
        );
    });
}
fn mini_preview(ui: &mut egui::Ui, style: Visu) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 80.), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 5, theme::editor());
    let rect = if style == Visu::Standard {
        let program = egui::Rect::from_min_max(
            rect.left_top() + Vec2::splat(7.),
            rect.left_bottom() + Vec2::new(rect.width() * 0.26, -7.),
        );
        p.rect_filled(program, 3, theme::border());
        for i in 0..5 {
            let y = program.top() + 9. + i as f32 * 11.;
            p.line_segment(
                [
                    egui::pos2(program.left() + 5., y),
                    egui::pos2(program.right() - 5., y),
                ],
                Stroke::new(
                    1_f32,
                    if i == 2 {
                        theme::accent()
                    } else {
                        theme::muted()
                    },
                ),
            );
        }
        egui::Rect::from_min_max(
            rect.left_top() + Vec2::new(rect.width() * 0.29, 0.),
            rect.right_bottom(),
        )
    } else {
        rect
    };
    let points = vec![
        rect.left_top() + Vec2::new(22., 60.),
        rect.left_top() + Vec2::new(55., 20.),
        rect.right_top() + Vec2::new(-22., 30.),
        rect.right_bottom() + Vec2::new(-55., -12.),
        rect.left_top() + Vec2::new(22., 60.),
    ];
    p.add(egui::Shape::line(
        points,
        Stroke::new(2_f32, theme::accent()),
    ));
}
fn highlight_code(source: &str, font: egui::FontId) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut at = 0;
    while at < source.len() {
        let start = at;
        let c = source[at..].chars().next().unwrap();
        at += c.len_utf8();
        let color = if c == '(' {
            while at < source.len() {
                let next = source[at..].chars().next().unwrap();
                at += next.len_utf8();
                if next == ')' {
                    break;
                }
            }
            theme::muted()
        } else if c == ';' {
            while at < source.len() && !source[at..].starts_with('\n') {
                at += source[at..].chars().next().unwrap().len_utf8();
            }
            theme::muted()
        } else if c.is_ascii_alphabetic() {
            while at < source.len()
                && matches!(source.as_bytes()[at], b'0'..=b'9' | b'.' | b'+' | b'-')
            {
                at += 1;
            }
            match c.to_ascii_uppercase() {
                'G' => theme::accent(),
                'X' | 'Y' | 'Z' => theme::info(),
                'F' => theme::success(),
                'M' | 'S' | 'T' => theme::warning(),
                'N' => theme::muted(),
                _ => theme::text(),
            }
        } else {
            theme::text()
        };
        job.append(
            &source[start..at],
            0.,
            egui::TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
    }
    job
}
fn find_program_lines(program: &str, query: &str) -> Vec<usize> {
    if query.is_empty() {
        return Vec::new();
    }
    let query = query.to_ascii_lowercase();
    program
        .lines()
        .enumerate()
        .filter_map(|(i, line)| line.to_ascii_lowercase().contains(&query).then_some(i + 1))
        .collect()
}
struct ProgramCandidate {
    name: String,
    program: String,
}
fn decode_program(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_PROGRAM_BYTES {
        return Err(
            crate::i18n::tr("Program exceeds the 512 KiB preview limit. The current program was kept.").into(),
        );
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        crate::i18n::tr("Use a UTF-8 or ASCII G-code file. The current program was kept.").to_string()
    })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if text.contains('\0') {
        return Err(crate::i18n::tr("The file contains binary data. The current program was kept.").into());
    }
    if text.trim().is_empty() {
        return Err(crate::i18n::tr("The file is empty. The current program was kept.").into());
    }
    Ok(text.to_string())
}
fn read_program(path: &std::path::Path) -> Result<ProgramCandidate, String> {
    use std::io::Read;
    let file =
        std::fs::File::open(path).map_err(|error| crate::i18n::format("Cannot open program: {}", &[&error.to_string()]))?;
    let mut bytes = Vec::new();
    file.take(MAX_PROGRAM_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| crate::i18n::format("Cannot read program: {}", &[&error.to_string()]))?;
    Ok(ProgramCandidate {
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        program: decode_program(bytes)?,
    })
}
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    #[default]
    Isometric,
    Top,
    Front,
    Side,
}
impl View {
    fn label(self) -> &'static str {
        match self {
            Self::Isometric => crate::i18n::tr("Isometric"),
            Self::Top => crate::i18n::tr("Top · XY"),
            Self::Front => crate::i18n::tr("Front · XZ"),
            Self::Side => crate::i18n::tr("Side · YZ"),
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
struct PathViewport {
    rect: egui::Rect,
    clip: egui::Rect,
    pan: Vec2,
    zoom: f32,
    view: View,
    hide_rapid: bool,
}

struct ScreenPath {
    viewport: PathViewport,
    center: Vec2,
    scale: f32,
    indices: Vec<usize>,
    segments: Vec<(egui::Pos2, egui::Pos2)>,
}

#[derive(Default)]
pub struct Preview {
    screen_path: Option<ScreenPath>,
    parsed_program: Option<(Configuration, std::sync::Arc<Result<Toolpath, String>>)>,

    elapsed: f64,
    playing: bool,
    hide_rapid: bool,
    show_machine_travel: bool,
    move_end: Option<f64>,
    editing: bool,
    speed: f64,
    zoom: f32,
    view: View,
    pan: Vec2,
    pending_program: Option<ProgramCandidate>,
    /// What the preview says of the program under review: its blocks and seconds.
    reviewed: Option<Result<(usize, f64), String>>,
    /// What became of a file: whether it went well, and the text.
    file_message: Option<(bool, String)>,
    jump_line: Option<usize>,
    goto_line: String,
    search: String,
    matched_query: String,
    matched_lines: Vec<usize>,
    program_line_starts: Vec<usize>,
    search_line: Option<usize>,
    inspect_program: bool,
    follow_playback: bool,
    followed_line: Option<usize>,
}
fn project_point(point: [f64; 3], machine: Machine, view: View) -> Vec2 {
    match view {
        View::Top => return Vec2::new(point[0] as f32, -point[1] as f32),
        View::Front => return Vec2::new(point[0] as f32, -point[2] as f32),
        View::Side => return Vec2::new(point[1] as f32, -point[2] as f32),
        View::Isometric => {}
    }
    let (x, y, z) = if machine == Machine::Lathe {
        (point[0], point[2], 0.)
    } else {
        (point[0], point[1], point[2])
    };
    Vec2::new(((x - y) * 0.85) as f32, ((x + y) * 0.4 - z * 0.8) as f32)
}
fn pick_segment(pointer: egui::Pos2, segments: &[(egui::Pos2, egui::Pos2)]) -> Option<usize> {
    let mut best = None;
    let mut distance = 9_f32.powi(2);
    for (i, (start, end)) in segments.iter().enumerate() {
        let delta = *end - *start;
        let fraction = if delta.length_sq() > f32::EPSILON {
            ((pointer - *start).dot(delta) / delta.length_sq()).clamp(0., 1.)
        } else {
            0.
        };
        let squared = pointer.distance_sq(*start + delta * fraction);
        if squared < distance {
            distance = squared;
            best = Some(i);
        }
    }
    best
}
impl ScreenPath {
    fn new(path: &Toolpath, machine: Machine, viewport: PathViewport) -> Self {
        let rect = viewport.rect;
        let origin = project_point(path.segments[0].from, machine, viewport.view);
        let mut min = origin;
        let mut max = origin;
        for segment in &path.segments {
            let point = project_point(segment.to, machine, viewport.view);
            min = min.min(point);
            max = max.max(point);
        }
        let span = (max - min).max(Vec2::splat(50.));
        let scale = ((rect.width() - 70.) / span.x).min((rect.height() - 80.) / span.y)
            * if viewport.zoom == 0. {
                1.
            } else {
                viewport.zoom
            };
        let center = (min + max) * 0.5;
        let pan = viewport.pan;
        let view = viewport.view;
        let map = |point: [f64; 3]| {
            rect.center() + pan + (project_point(point, machine, view) - center) * scale
        };
        // Allow for stroke width and the mouse hit area at the viewport edge.
        let visible_area = rect.intersect(viewport.clip).expand(9.);
        let (visible_indices, screen_segments): (Vec<_>, Vec<_>) = path
            .segments
            .iter()
            .enumerate()
            .filter(|(_, segment)| match segment.kind {
                SegmentKind::Rapid => !viewport.hide_rapid,
                SegmentKind::Feed => true,
                SegmentKind::Dwell => false,
            })
            .filter_map(|(index, segment)| {
                let from = map(segment.from);
                let to = map(segment.to);
                visible_area
                    .intersects(egui::Rect::from_two_pos(from, to))
                    .then_some((index, (from, to)))
            })
            .unzip();
        Self {
            viewport,
            center,
            scale,
            indices: visible_indices,
            segments: screen_segments,
        }
    }

    fn project(&self, point: [f64; 3], machine: Machine) -> egui::Pos2 {
        self.viewport.rect.center()
            + self.viewport.pan
            + (project_point(point, machine, self.viewport.view) - self.center) * self.scale
    }
}

fn toolpath(
    ui: &mut egui::Ui,
    path: Option<&Toolpath>,
    config: &Configuration,
    state: &mut Preview,
    height: f32,
) {
    let size = Vec2::new(ui.available_width().max(1.), height);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4, theme::editor());
    let grid = theme::border().gamma_multiply(if procerion_ui::light() { 0.3 } else { 0.45 });
    for i in -8..=8 {
        let d = i as f32 * 32.;
        if state.view != View::Isometric {
            painter.line_segment(
                [
                    egui::pos2(rect.left(), rect.center().y + d),
                    egui::pos2(rect.right(), rect.center().y + d),
                ],
                Stroke::new(1_f32, grid),
            );
            painter.line_segment(
                [
                    egui::pos2(rect.center().x + d, rect.top()),
                    egui::pos2(rect.center().x + d, rect.bottom()),
                ],
                Stroke::new(1_f32, grid),
            );
            continue;
        }
        painter.line_segment(
            [
                rect.center() + Vec2::new(-rect.width(), d - rect.width() * 0.45),
                rect.center() + Vec2::new(rect.width(), d + rect.width() * 0.45),
            ],
            Stroke::new(1_f32, grid),
        );
        painter.line_segment(
            [
                rect.center() + Vec2::new(-rect.width(), d + rect.width() * 0.45),
                rect.center() + Vec2::new(rect.width(), d - rect.width() * 0.45),
            ],
            Stroke::new(1_f32, grid),
        );
    }
    let Some(path) = path else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            crate::i18n::tr("Preview unavailable"),
            egui::FontId::proportional(14.),
            theme::muted(),
        );
        return;
    };
    if response.hovered() {
        let scroll = ui.input_mut(|input| {
            let scroll = input.smooth_scroll_delta.y;
            // The canvas owns wheel gestures while hovered; do not scroll the surrounding editor.
            input.smooth_scroll_delta = Vec2::ZERO;
            scroll
        });
        if scroll != 0. {
            let anchor = response.hover_pos().unwrap_or(rect.center()) - rect.center();
            state.zoom_at(anchor, (scroll * 0.002).exp());
        }
    }
    if response.dragged() {
        state.pan += response.drag_delta();
    }
    if response.double_clicked() {
        state.fit_view();
    }
    let cursor = if response.dragged() {
        egui::CursorIcon::Grabbing
    } else {
        egui::CursorIcon::Grab
    };
    let response = response.on_hover_cursor(cursor);
    let viewport = PathViewport {
        rect,
        clip: ui.clip_rect(),
        pan: state.pan,
        zoom: state.zoom,
        view: state.view,
        hide_rapid: state.hide_rapid,
    };
    if state
        .screen_path
        .as_ref()
        .is_none_or(|screen| screen.viewport != viewport)
    {
        state.screen_path = Some(ScreenPath::new(path, config.machine, viewport));
    }
    let screen = state.screen_path.as_ref().unwrap();
    let hovered = if !response.dragged() {
        response
            .hover_pos()
            .and_then(|pointer| pick_segment(pointer, &screen.segments))
            .map(|visible| screen.indices[visible])
    } else {
        None
    };
    if let Some(selected) = hovered {
        if response.clicked() && !response.double_clicked() {
            state.inspect_move(path, selected);
            ui.ctx().request_repaint();
        }
    }
    let (position, index, _) = path.sample(state.elapsed);
    let screen = state.screen_path.as_ref().unwrap();
    let mut run = Vec::new();
    let mut run_stroke = Stroke::NONE;
    let flush_run = |run: &mut Vec<egui::Pos2>, stroke: Stroke| {
        if run.len() == 2 {
            painter.line_segment([run[0], run[1]], stroke);
            run.clear();
        } else if !run.is_empty() {
            painter.add(egui::Shape::line(std::mem::take(run), stroke));
        }
    };
    for (&i, &(from, to)) in screen.indices.iter().zip(&screen.segments) {
        let rapid = path.segments[i].kind == SegmentKind::Rapid;
        let color = if hovered == Some(i) {
            theme::info()
        } else if i < index {
            theme::success()
        } else if rapid {
            theme::muted()
        } else {
            theme::accent()
        };
        let width = if hovered == Some(i) {
            5_f32
        } else if i == index {
            3_f32
        } else {
            1.8_f32
        };
        let stroke = Stroke::new(width, color);
        if !rapid && i != index && hovered != Some(i) && from != to {
            if run_stroke != stroke || run.last() != Some(&from) {
                flush_run(&mut run, run_stroke);
                run_stroke = stroke;
                run.push(from);
            }
            run.push(to);
            continue;
        }
        flush_run(&mut run, run_stroke);
        if rapid {
            // Bound the number of dashes per move at high zoom.
            let period = (from.distance(to) / 128.).max(10.);
            painter.extend(egui::Shape::dashed_line(
                &[from, to],
                stroke,
                period * 0.6,
                period * 0.4,
            ));
        } else {
            painter.line_segment([from, to], stroke);
        }
    }
    flush_run(&mut run, run_stroke);
    let tool = screen.project(position, config.machine);
    painter.circle_filled(tool, 6., theme::accent());
    painter.circle_stroke(tool, 11., Stroke::new(1.5_f32, theme::accent()));
    painter.line_segment(
        [tool - Vec2::new(0., 45.), tool - Vec2::new(0., 10.)],
        Stroke::new(7_f32, theme::muted()),
    );
    painter.circle_filled(tool, 2., theme::text());
    painter.text(
        rect.left_top() + Vec2::splat(12.),
        egui::Align2::LEFT_TOP,
        crate::i18n::format("TOOLPATH / {}", &[&state.view.label().to_uppercase()]),
        egui::FontId::proportional(11.),
        theme::muted(),
    );
    painter.text(
        rect.left_bottom() + Vec2::new(12., -12.),
        egui::Align2::LEFT_BOTTOM,
        crate::i18n::format(
            "Line {}   ·   {} segments   ·   mm",
            &[
                &path.segments[index].line.to_string(),
                &path.segments.len().to_string(),
            ],
        ),
        egui::FontId::monospace(11.),
        theme::muted(),
    );
    if let Some(selected) = hovered {
        let segment = &path.segments[selected];
        response.on_hover_ui(|ui| {
            ui.strong(crate::i18n::format(
                "Line {} · {}",
                &[&segment.line.to_string(), crate::i18n::tr(segment.kind.label())],
            ));
            for axis in &config.axes {
                let i = match axis.name.as_str() {
                    "X" => 0,
                    "Y" => 1,
                    _ => 2,
                };
                ui.monospace(format!(
                    "{}: {:.3} → {:.3} mm",
                    axis.name, segment.from[i], segment.to[i]
                ));
            }
            ui.label(crate::i18n::format(
                "Preview rate: {} mm/min · {} s",
                &[
                    &format!("{:.0}", segment.feed),
                    &format!("{:.2}", segment.seconds),
                ],
            ));
            ui.small(crate::i18n::tr("Click to inspect this move. Drag to pan."));
        });
    }
    if rect.width() > 400. {
        painter.text(
            rect.right_bottom() + Vec2::new(-12., -12.),
            egui::Align2::RIGHT_BOTTOM,
            crate::i18n::tr("Click move · Drag to pan · Wheel to zoom · Double-click to fit"),
            egui::FontId::proportional(10.),
            theme::muted(),
        );
    }
}
impl Preview {
    fn inspect_move(&mut self, path: &Toolpath, index: usize) -> bool {
        let Some(segment) = path.segments.get(index) else {
            return false;
        };
        self.elapsed = path.start_time(index);
        self.playing = false;
        self.move_end = None;
        self.editing = false;
        self.inspect_program = true;
        self.jump_line = Some(segment.line);
        true
    }
    fn fit_view(&mut self) {
        self.zoom = 1.;
        self.pan = Vec2::ZERO;
    }
    fn zoom_at(&mut self, anchor: Vec2, factor: f32) {
        let old = if self.zoom == 0. { 1. } else { self.zoom };
        let next = (old * factor).clamp(0.5, 6.);
        self.pan = anchor - (anchor - self.pan) * (next / old);
        self.zoom = next;
    }
    fn parsed_program(
        &mut self,
        config: &Configuration,
    ) -> std::sync::Arc<Result<Toolpath, String>> {
        if let Some((previous, result)) = &self.parsed_program {
            if previous == config {
                return result.clone();
            }
        }
        if self
            .parsed_program
            .as_ref()
            .is_none_or(|(previous, _)| previous.program != config.program)
        {
            self.program_line_starts.clear();
            let mut start = 0;
            for line in config.program.split_inclusive('\n') {
                self.program_line_starts.push(start);
                start += line.len();
            }
            self.matched_query.clear();
            self.matched_lines.clear();
        }
        let result = std::sync::Arc::new(parse(config));
        self.screen_path = None;
        self.parsed_program = Some((config.clone(), result.clone()));
        result
    }

    pub fn show(&mut self, ui: &mut egui::Ui, config: &mut Configuration) -> bool {
        let before = config.clone();
        if self.speed == 0. {
            self.speed = 5.;
        }
        self.commands(ui, config);
        if let Some((ok, text)) = &self.file_message {
            let color = if *ok { theme::success() } else { theme::warning() };
            if procerion_ui::message(ui, color, text, Some(crate::i18n::tr("Close"))) {
                self.file_message = None;
            }
        }
        self.review(ui.ctx(), config);
        let cached = self.parsed_program(config);
        let parsed = cached.as_ref();
        if let Err(error) = parsed {
            self.playing = false;
            self.move_end = None;
            procerion_ui::message(ui, theme::warning(), error, None);
            if let Some(line) = error
                .strip_prefix("Line ")
                .and_then(|s| s.split(':').next())
                .and_then(|s| s.parse::<usize>().ok())
            {
                if ui.button(crate::i18n::format("Show line {}", &[&line.to_string()])).clicked() {
                    self.jump_line = Some(line);
                    self.inspect_program = true;
                }
            }
        }
        if let Ok(path) = parsed {
            if self.playing {
                let end = self.move_end.unwrap_or(path.seconds);
                self.elapsed = (self.elapsed
                    + ui.input(|i| i.stable_dt as f64).clamp(0., 0.1) * self.speed)
                    .min(end);
                if self.elapsed >= end {
                    self.playing = false;
                    self.move_end = None;
                }
                ui.ctx().request_repaint();
            }
        }
        let path = parsed.as_ref().ok();
        let width = ui.available_width();
        if width > 850. && config.visu == Visu::Standard {
            // The path and its playback to the left, where the machine stands and the program
            // to the right, so the line is seen while it runs.
            const GAP: f32 = 10.;
            let left = (width - GAP) * 0.62;
            let column = |width| Vec2::new(width, 0.);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                let down = egui::Layout::top_down(egui::Align::Min);
                ui.allocate_ui_with_layout(column(left), down, |ui| {
                    self.canvas(ui, path, config, 400.);
                });
                ui.allocate_ui_with_layout(column(width - GAP - left), down, |ui| {
                    ui.spacing_mut().item_spacing.y = GAP;
                    self.positions(ui, config, path);
                    self.program(ui, config, parsed, &before, None);
                });
            });
        } else {
            let top = ui.allocate_space(Vec2::ZERO).1;
            self.canvas(ui, path, config, 330.);
            self.positions(ui, config, path);
            self.program(ui, config, parsed, &before, Some(top));
        }
        procerion_ui::card(ui, "", |ui| {
            if let Some(path) = path {
                self.overview(ui, config, path);
            }
            self.panel_editor(ui, config);
            self.work_offset(ui, config);
            supported_commands(ui);
            ui.collapsing(crate::i18n::tr("Machine setup"), |ui| {
                name_field(ui, config);
                ui.add_space(6.);
                setup(ui, config, 1);
            });
        });
        let changed = before != *config;
        if changed {
            self.playing = false;
            self.elapsed = 0.;
        }
        changed
    }
    /// The commands over the preview: the program's files and the layout.
    fn commands(&mut self, ui: &mut egui::Ui, config: &mut Configuration) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(crate::i18n::tr("Open G-code…"))
                .on_hover_text(crate::i18n::tr("Review a local program before replacing this example"))
                .clicked()
            {
                self.playing = false;
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("G-code", &["nc", "tap", "gcode", "ngc", "txt"])
                    .pick_file()
                {
                    match read_program(&path) {
                        Ok(candidate) => {
                            self.pending_program = Some(candidate);
                            self.reviewed = None;
                            self.file_message = None;
                        }
                        Err(error) => {
                            self.file_message = Some((false, error));
                            self.pending_program = None;
                        }
                    }
                }
            }
            if ui.button(crate::i18n::tr("Export simulation job…")).clicked() {
                self.file_message = match simulation_job(config).and_then(|job| {
                    let bytes = serde_json::to_vec(&job).map_err(|error| error.to_string())?;
                    if bytes.len() > crate::simulation::MAX_JOB_BYTES {
                        return Err(crate::i18n::tr("Simulation job exceeds 256 KiB.").into());
                    }
                    let Some(path) = rfd::FileDialog::new().set_file_name("program.cnc-sim.json")
                        .add_filter("CNC simulation job", &["json"]).save_file() else { return Ok(None) };
                    std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
                    Ok(Some(crate::i18n::format("Simulation job saved to {}", &[&path.display().to_string()])))
                }) {
                    Ok(message) => message.map(|text| (true, text)),
                    Err(error) => Some((false, error)),
                };
            }
            ui.separator();
            for style in [Visu::Standard, Visu::Compact] {
                ui.selectable_value(&mut config.visu, style, style.name());
            }
            tag(ui, crate::i18n::tr("OFFLINE PREVIEW"));
        });
    }
    /// A program file that was opened: looked at before it replaces the project's.
    fn review(&mut self, ctx: &egui::Context, config: &mut Configuration) {
        let Some(candidate) = &self.pending_program else { return };
        let mut import = false;
        let mut cancel = false;
        let title = crate::i18n::format("Review {}", &[&candidate.name]);
        cancel |= procerion_ui::dialog(ctx, &title, 560., |ui| {
            procerion_ui::note(
                ui,
                crate::i18n::format(
                    "{} lines · {} bytes",
                    &[&candidate.program.lines().count().to_string(), &candidate.program.len().to_string()],
                ),
            );
            let mut proposed = config.clone();
            proposed.program = candidate.program.clone();
            match self.reviewed.get_or_insert_with(|| parse(&proposed).map(|path| (path.segments.len(), path.seconds))) {
                Ok((blocks, seconds)) => {
                    ui.label(crate::i18n::format(
                        "Preview available · {} motion blocks · {} s",
                        &[&blocks.to_string(), &format!("{seconds:.1}")],
                    ));
                }
                Err(error) => {
                    ui.colored_label(
                        theme::warning(),
                        crate::i18n::format("Preview unavailable: {}", &[error]),
                    );
                    procerion_ui::note(ui, crate::i18n::tr("You can keep the code in this project and edit it. Playback stays disabled until the program is supported."));
                }
            }
            egui::Frame::new().fill(theme::editor()).corner_radius(4).inner_margin(8).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::both().id_salt("motion-import-review").max_height(200.).show(ui, |ui| {
                    for line in candidate.program.lines().take(12) {
                        ui.monospace(line);
                    }
                });
            });
            ui.label(crate::i18n::tr("Replace the current program? Unsaved edits to that program will be replaced."));
            procerion_ui::dialog_buttons(ui, |ui| {
                import = procerion_ui::primary(ui, true, crate::i18n::tr("Use this program")).clicked();
                cancel = ui.button(crate::i18n::tr("Keep current program")).clicked();
            });
        });
        if import {
            if let Some(candidate) = self.pending_program.take() {
                config.program = candidate.program;
                self.elapsed = 0.;
                self.playing = false;
                self.editing = false;
                let text = crate::i18n::format(
                    "Opened {}. Save the project to keep this program.",
                    &[&candidate.name],
                );
                self.file_message = Some((true, text));
            }
        } else if cancel {
            self.pending_program = None;
        }
    }
    /// The toolpath with its view and its playback.
    fn canvas(&mut self, ui: &mut egui::Ui, path: Option<&Toolpath>, config: &Configuration, height: f32) {
        procerion_ui::card(ui, crate::i18n::tr("Toolpath visualization"), |ui| {
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("motion-camera")
                    .selected_text(self.view.label())
                    .show_ui(ui, |ui| {
                        for view in [View::Isometric, View::Top, View::Front, View::Side] {
                            if ui
                                .selectable_value(&mut self.view, view, view.label())
                                .changed()
                            {
                                self.fit_view();
                            }
                        }
                    });
                if ui.button(crate::i18n::tr("Fit view")).clicked() {
                    self.fit_view();
                }
                ui.checkbox(&mut self.hide_rapid, crate::i18n::tr("Hide rapid moves"));
                procerion_ui::note(ui, crate::i18n::tr("Solid feed lines · Dashed rapid lines"));
            });
            toolpath(ui, path, config, self, height);
            let Some(path) = path else { return };
            let (_, index, _) = path.sample(self.elapsed);
            ui.horizontal_wrapped(|ui| {
                let (state, color) = if self.playing {
                    (crate::i18n::tr("PLAYING"), theme::success())
                } else if self.elapsed >= path.seconds {
                    (crate::i18n::tr("COMPLETE"), theme::success())
                } else if self.elapsed > 0. {
                    (crate::i18n::tr("PAUSED"), theme::warning())
                } else {
                    (crate::i18n::tr("READY TO PREVIEW"), theme::muted())
                };
                procerion_ui::pill(ui, state, color);
                ui.label(crate::i18n::format(
                    "Line {} · {}",
                    &[
                        &path.segments[index].line.to_string(),
                        crate::i18n::tr(path.segments[index].kind.label()),
                    ],
                ));
            });
            ui.horizontal(|ui| {
                let time = format!("{:.1} / {:.1} s", self.elapsed, path.seconds);
                ui.spacing_mut().slider_width = (ui.available_width() - 110.).max(60.);
                let timeline = ui
                    .add(egui::Slider::new(&mut self.elapsed, 0. ..=path.seconds).show_value(false))
                    .on_hover_text(crate::i18n::tr("Preview time (s)"));
                if timeline.changed() && self.move_end.take().is_some() {
                    self.playing = false;
                }
                ui.monospace(time);
            });
            ui.horizontal_wrapped(|ui| {
                let label = if self.playing {
                    crate::i18n::tr("Pause preview")
                } else {
                    crate::i18n::tr("Play preview")
                };
                if procerion_ui::primary(ui, true, label).clicked() {
                    if self.elapsed >= path.seconds {
                        self.elapsed = 0.;
                    }
                    self.move_end = None;
                    self.playing = !self.playing;
                }
                if ui
                    .add_enabled(index > 0, egui::Button::new(crate::i18n::tr("Previous move")))
                    .on_hover_text(crate::i18n::tr("Pause at the start of the previous movement"))
                    .clicked()
                {
                    self.inspect_move(path, index - 1);
                    ui.ctx().request_repaint();
                }
                if ui
                    .add_enabled(
                        index + 1 < path.segments.len(),
                        egui::Button::new(crate::i18n::tr("Next move")),
                    )
                    .on_hover_text(crate::i18n::tr("Pause at the start of the next movement"))
                    .clicked()
                {
                    self.inspect_move(path, index + 1);
                    ui.ctx().request_repaint();
                }
                if ui
                    .button(crate::i18n::tr("Play move"))
                    .on_hover_text(crate::i18n::tr("Play the selected move from start to finish"))
                    .clicked()
                {
                    self.inspect_move(path, index);
                    self.move_end = Some(path.segments[index].end_seconds);
                    self.playing = true;
                    ui.ctx().request_repaint();
                }
                if ui.button(crate::i18n::tr("Reset preview")).clicked() {
                    self.playing = false;
                    self.move_end = None;
                    self.elapsed = 0.;
                }
                // A wrapping row does not know how wide the slider and its value are.
                if ui.available_size_before_wrap().x < 215. {
                    ui.end_row();
                }
                procerion_ui::column(ui, crate::i18n::tr("Playback"));
                ui.spacing_mut().slider_width = 90.;
                ui.add(egui::Slider::new(&mut self.speed, 0.25..=20.).suffix("×"));
            });
        });
    }
    /// What the whole program and the chosen move span and take.
    fn overview(&mut self, ui: &mut egui::Ui, config: &Configuration, path: &Toolpath) {
        ui.collapsing(crate::i18n::tr("Program overview"), |ui| {
            let (minimum, maximum) = path.bounds();
            let mut distance = [0.; 2];
            let mut duration = [0.; 3];
            for segment in &path.segments {
                match segment.kind {
                    SegmentKind::Rapid => {
                        distance[0] += segment.length();
                        duration[0] += segment.seconds;
                    }
                    SegmentKind::Feed => {
                        distance[1] += segment.length();
                        duration[1] += segment.seconds;
                    }
                    SegmentKind::Dwell => duration[2] += segment.seconds,
                }
            }
            procerion_ui::note(ui, crate::i18n::tr("Axis positions and clearances in mm"));
            egui::Grid::new("motion-program-travel")
                .striped(true)
                .show(ui, |ui| {
                    procerion_ui::column(ui, crate::i18n::tr("Axis"));
                    procerion_ui::column(ui, crate::i18n::tr("Program min"));
                    procerion_ui::column(ui, crate::i18n::tr("Program max"));
                    procerion_ui::column(ui, crate::i18n::tr("Span"));
                    procerion_ui::column(ui, crate::i18n::tr("Lower clearance")).on_hover_text(
                        crate::i18n::tr("Distance from the lower travel limit to the minimum program position"),
                    );
                    procerion_ui::column(ui, crate::i18n::tr("Upper clearance")).on_hover_text(
                        crate::i18n::tr("Distance from the maximum program position to the upper travel limit"),
                    );
                    ui.end_row();
                    for axis in &config.axes {
                        let i = match axis.name.as_str() {
                            "X" => 0,
                            "Y" => 1,
                            _ => 2,
                        };
                        ui.label(&axis.name);
                        ui.monospace(format!("{:.3}", minimum[i]));
                        ui.monospace(format!("{:.3}", maximum[i]));
                        ui.monospace(format!("{:.3}", maximum[i] - minimum[i]));
                        let (lower, upper) = axis.program_limits_mm();
                        ui.monospace(format!("{:.3}", minimum[i] - lower));
                        ui.monospace(format!("{:.3}", upper - maximum[i]));
                        ui.end_row();
                    }
                });
            ui.label(crate::i18n::format(
                "Total path {} mm · {} s",
                &[
                    &format!("{:.3}", distance.iter().sum::<f64>()),
                    &format!("{:.2}", path.seconds),
                ],
            ));
            ui.label(crate::i18n::format(
                "Rapid {} mm · {} s  |  Feed {} mm · {} s",
                &[
                    &format!("{:.3}", distance[0]),
                    &format!("{:.2}", duration[0]),
                    &format!("{:.3}", distance[1]),
                    &format!("{:.2}", duration[1]),
                ],
            ));
            if duration[2] > 0. {
                ui.label(crate::i18n::format("Programmed dwell {} s", &[&format!("{:.2}", duration[2])]));
            }
            procerion_ui::note(ui, crate::i18n::tr("Preview timing assumes constant speed."));
        });
        let selected = path.sample(self.elapsed).1;
        let segment = &path.segments[selected];
        egui::CollapsingHeader::new(crate::i18n::format("Move details · line {}",&[&segment.line.to_string()])).id_salt("motion-selected-move").show(ui, |ui| {
            egui::Grid::new("motion-move-details").striped(true).show(ui,|ui| {
                procerion_ui::column(ui, crate::i18n::tr("Axis"));procerion_ui::column(ui, crate::i18n::tr("From (mm)"));procerion_ui::column(ui, crate::i18n::tr("To (mm)"));procerion_ui::column(ui, crate::i18n::tr("Change (mm)"));ui.end_row();
                for axis in &config.axes {
                    let i=match axis.name.as_str() {"X"=>0,"Y"=>1,_=>2};
                    ui.label(&axis.name);ui.monospace(format!("{:.3}",segment.from[i]));ui.monospace(format!("{:.3}",segment.to[i]));ui.monospace(format!("{:+.3}",segment.to[i]-segment.from[i]));ui.end_row();
                }
            });
            if segment.kind == SegmentKind::Dwell {
                ui.label(crate::i18n::format("Programmed dwell · {} s", &[&format!("{:.2}", segment.seconds)]));
            } else {
                ui.label(crate::i18n::format(
                    "{} · {} mm · {} s · preview rate {} mm/min",
                    &[
                        crate::i18n::tr(segment.kind.label()),
                        &format!("{:.3}", segment.length()),
                        &format!("{:.2}", segment.seconds),
                        &format!("{:.0}", segment.feed),
                    ],
                ));
            }
            procerion_ui::note(ui, crate::i18n::tr("Timing assumes constant speed. Acceleration and machine dynamics are not simulated."));
        });
    }
    fn panel_editor(&mut self, ui: &mut egui::Ui, config: &mut Configuration) {
        ui.collapsing(crate::i18n::tr("Visu editor"), |ui| {
            use crate::visu::{PositionSignal, SpindleSignal};
            if let Some(screen) = &mut config.operator_panel {
                egui::Grid::new("cnc-visu-fields").num_columns(2).spacing([16., 6.]).show(ui, |ui| {
                    procerion_ui::column(ui, crate::i18n::tr("Panel title"));
                    ui.add(procerion_ui::field(&mut screen.title).char_limit(100).desired_width(272.));
                    ui.end_row();
                for (index, binding) in screen.positions.iter_mut().enumerate() {
                        procerion_ui::column(ui, &crate::i18n::format("DRO field {}", &[&(index + 1).to_string()]));
                        egui::ComboBox::from_id_salt(("cnc-visu-position", index))
                            .selected_text(crate::i18n::tr(binding.label()))
                            .show_ui(ui, |ui| {
                                for signal in PositionSignal::ALL {
                                    ui.selectable_value(binding, signal, crate::i18n::tr(signal.label()));
                                }
                            });
                        ui.end_row();
                }
                    procerion_ui::column(ui, crate::i18n::tr("Spindle field"));
                    egui::ComboBox::from_id_salt("cnc-visu-spindle")
                        .selected_text(crate::i18n::tr(screen.spindle.label()))
                        .show_ui(ui, |ui| {
                            for signal in SpindleSignal::ALL {
                                ui.selectable_value(&mut screen.spindle, signal, crate::i18n::tr(signal.label()));
                            }
                        });
                    ui.end_row();
                });
                ui.collapsing(crate::i18n::tr("PLC Watch bindings"), |ui| {
                    procerion_ui::note(ui, crate::i18n::tr("Use full symbol paths from Watch. Positions must be in mm, spindle speed in rpm, commanded steps an integer, axis stage an integer (0–6), and fault and STEP readback BOOL."));
                    if let Some(bindings) = &mut screen.watch {
                        let [x, y, z] = &mut bindings.positions;
                        let fields = [x, y, z, &mut bindings.spindle, &mut bindings.fault, &mut bindings.commanded_steps, &mut bindings.step_readback, &mut bindings.axis_stage, &mut bindings.program_line];
                        egui::Grid::new("cnc-watch-bindings").show(ui, |ui| {
                            for (label, field) in crate::visu::WatchBindings::LABELS.into_iter().zip(fields) {
                                procerion_ui::column(ui, crate::i18n::tr(label));
                                ui.add(procerion_ui::field(field).char_limit(256).desired_width(272.));
                                ui.end_row();
                            }
                        });
                        if ui.button(crate::i18n::tr("Clear PLC Watch bindings")).clicked() {
                            screen.watch = None;
                        }
                    } else if ui.button(crate::i18n::tr("Configure PLC Watch bindings")).clicked() {
                        screen.watch = Some(Default::default());
                    }
                });
                if ui.button(crate::i18n::tr("Save panel file…")).clicked() {
                    let result = screen.validate().and_then(|()| {
                        let Some(path) = rfd::FileDialog::new()
                            .set_file_name("cnc-panel.visu.json")
                            .add_filter(crate::i18n::tr("Visu screen"), &["json"])
                            .save_file()
                        else {
                            return Ok(None);
                        };
                        let text =
                            serde_json::to_vec_pretty(screen).map_err(|error| error.to_string())?;
                        std::fs::write(&path, text).map_err(|error| error.to_string())?;
                        Ok(Some(path))
                    });
                    self.file_message = match result {
                        Ok(Some(path)) => Some((true, crate::i18n::format("Panel file saved to {}", &[&path.display().to_string()]))),
                        Ok(None) => None,
                        Err(error) => Some((false, error)),
                    };
                }
            } else if ui.button(crate::i18n::tr("Create CNC panel")).clicked() {
                config.operator_panel = Some(crate::visu::Definition::default());
            }
        });
    }
    fn work_offset(&mut self, ui: &mut egui::Ui, config: &mut Configuration) {
        ui.collapsing(crate::i18n::tr("Work offset"), |ui| {
            procerion_ui::note(ui, crate::i18n::tr("Set the distance from the lower travel limit to program zero on each axis."));
            if ui
                .button(crate::i18n::tr("Fit work offset"))
                .on_hover_text(crate::i18n::tr("Fit the whole program within the configured axis travel"))
                .clicked()
            {
                match fit_work_offset(config) {
                    Ok(changed) => {
                        self.file_message = None;
                        if changed {
                            self.playing = false;
                            self.move_end = None;
                            self.elapsed = 0.;
                        }
                    }
                    Err(error) => self.file_message = Some((false, error)),
                }
            }
            egui::Grid::new("motion-work-offset")
                .striped(true)
                .show(ui, |ui| {
                    procerion_ui::column(ui, crate::i18n::tr("Axis"));
                    procerion_ui::column(ui, crate::i18n::tr("Offset (mm)"));
                    procerion_ui::column(ui, crate::i18n::tr("Allowed program coordinates (mm)"));
                    ui.end_row();
                    for axis in &mut config.axes {
                        ui.label(&axis.name);
                        if ui
                            .add(
                                egui::DragValue::new(&mut axis.work_zero_mm)
                                    .range(0..=axis.travel_mm),
                            )
                            .changed()
                        {
                            self.playing = false;
                            self.move_end = None;
                            self.elapsed = 0.;
                        }
                        let (minimum, maximum) = axis.program_limits_mm();
                        ui.monospace(crate::i18n::format("{} to {}", &[&format!("{minimum:.0}"), &format!("{maximum:.0}")]));
                        ui.end_row();
                    }
                });
        });
    }
    /// The program: found in, read beside the path or edited. `before` is what the project had
    /// this frame; `toolpath` is where the path stands when it is above the program.
    fn program(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut Configuration,
        parsed: &Result<Toolpath, String>,
        before: &Configuration,
        toolpath: Option<egui::Rect>,
    ) {
        procerion_ui::card(ui, crate::i18n::tr("Program"), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.selectable_label(self.editing, crate::i18n::tr("Edit program")).clicked() {
                    self.editing = !self.editing;
                    self.playing = false;
                }
                if !self.editing {
                    ui.checkbox(&mut self.follow_playback, crate::i18n::tr("Follow playback"));
                }
                if config.visu == Visu::Compact
                    && self.inspect_program
                    && ui.button(crate::i18n::tr("Hide program")).clicked()
                {
                    self.inspect_program = false;
                }
                if let Some(toolpath) = toolpath {
                    if ui.button(crate::i18n::tr("Back to toolpath")).clicked() {
                        ui.scroll_to_rect(toolpath, Some(egui::Align::Min));
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                let changed = ui
                    .add(
                        procerion_ui::field(&mut self.search)
                            .hint_text(procerion_ui::hint(crate::i18n::tr("Find a command, coordinate or comment…")))
                            .desired_width(242.)
                            .char_limit(128),
                    )
                    .changed();
                if self.matched_query != self.search {
                    self.matched_lines = find_program_lines(&config.program, &self.search);
                    self.matched_query.clone_from(&self.search);
                }
                let hits = &self.matched_lines;
                if changed {
                    self.search_line = hits.first().copied();
                    self.jump_line = self.search_line;
                    if !self.search.is_empty() {
                        self.editing = false;
                    }
                }
                let current = self
                    .search_line
                    .and_then(|line| hits.iter().position(|hit| *hit == line));
                if !self.search.is_empty() {
                    ui.label(if hits.is_empty() {
                        crate::i18n::tr("No matching lines").into()
                    } else {
                        crate::i18n::format(
                            "{} / {} matching lines",
                            &[
                                &current.map(|i| i + 1).unwrap_or(0).to_string(),
                                &hits.len().to_string(),
                            ],
                        )
                    });
                    let previous = ui
                        .add_enabled(!hits.is_empty(), egui::Button::new(crate::i18n::tr("Previous")))
                        .clicked();
                    let next = ui
                        .add_enabled(!hits.is_empty(), egui::Button::new(crate::i18n::tr("Next")))
                        .clicked();
                    if previous || next {
                        let index = match current {
                            Some(i) if previous => (i + hits.len() - 1) % hits.len(),
                            Some(i) => (i + 1) % hits.len(),
                            None if previous => hits.len() - 1,
                            None => 0,
                        };
                        self.search_line = Some(hits[index]);
                        self.jump_line = self.search_line;
                        self.editing = false;
                    }
                    if ui.button(crate::i18n::tr("Clear")).clicked() {
                        self.search.clear();
                        self.search_line = None;
                    }
                }
            });
            let line_count = if self.editing {
                config.program.split('\n').count()
            } else {
                self.program_line_starts.len()
            };
            ui.horizontal_wrapped(|ui| {
                let field = ui.add(
                    procerion_ui::field(&mut self.goto_line)
                        .hint_text(procerion_ui::hint(crate::i18n::tr("Line number")))
                        .desired_width(104.)
                        .char_limit(8),
                );
                let line = self
                    .goto_line
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|line| (1..=line_count).contains(line));
                let enter =
                    field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui
                    .add_enabled(line.is_some(), egui::Button::new(crate::i18n::tr("Go to line")))
                    .clicked()
                    || enter
                {
                    if let Some(line) = line {
                        self.jump_line = Some(line);
                        self.inspect_program = true;
                    }
                }
                procerion_ui::note(
                    ui,
                    crate::i18n::format(
                        "{} lines · {} bytes",
                        &[&line_count.to_string(), &config.program.len().to_string()],
                    ),
                );
            });
            if self.editing {
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let mut layouter = |ui: &egui::Ui, source: &dyn egui::TextBuffer, width: f32| {
                    let mut job = highlight_code(source.as_str(), font.clone());
                    job.wrap.max_width = width;
                    ui.fonts_mut(|fonts| fonts.layout_job(job))
                };
                let jump = self.jump_line.take();
                let gutter_width = (line_count.to_string().len() as f32 + 2.) * font.size;
                let response = egui::ScrollArea::vertical()
                    .id_salt("motion-code-editor-scroll")
                    .min_scrolled_height(240.)
                    .max_height(240.)
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            let gutter = ui.allocate_space(Vec2::new(gutter_width, 0.)).1;
                            let mut edit = egui::TextEdit::multiline(&mut config.program)
                                .id(ui.make_persistent_id("motion-code-edit"))
                                .font(font.clone())
                                .desired_rows(10)
                                .desired_width(ui.available_width())
                                .layouter(&mut layouter)
                                .show(ui);
                            let mut line = 1;
                            let mut first_row = true;
                            for row in &edit.galley.rows {
                                let y = edit.galley_pos.y + row.min_y();
                                if first_row && y + row.size.y >= ui.clip_rect().top() {
                                    if y > ui.clip_rect().bottom() {
                                        break;
                                    }
                                    ui.painter().text(
                                        egui::pos2(gutter.right() - 6., y),
                                        egui::Align2::RIGHT_TOP,
                                        line.to_string(),
                                        font.clone(),
                                        theme::muted(),
                                    );
                                }
                                first_row = row.ends_with_newline;
                                line += usize::from(first_row);
                            }
                            if let Some(line) = jump {
                                let index: usize = config
                                    .program
                                    .split_inclusive('\n')
                                    .take(line.saturating_sub(1))
                                    .map(|part| part.chars().count())
                                    .sum();
                                let cursor = egui::text::CCursor::new(index);
                                edit.state
                                    .cursor
                                    .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
                                edit.state.store(ui.ctx(), edit.response.id);
                                edit.response.request_focus();
                                let caret = edit
                                    .galley
                                    .pos_from_cursor(cursor)
                                    .translate(edit.galley_pos.to_vec2());
                                ui.scroll_to_rect(caret, Some(egui::Align::Center));
                            }
                            edit.response
                        })
                        .inner
                    })
                    .inner;
                if response.changed() {
                    if config.program.len() > MAX_PROGRAM_BYTES {
                        config.program.clone_from(&before.program);
                        self.file_message =
                            Some((false, crate::i18n::tr("Edit exceeds 512 KiB. The previous program was kept.").into()));
                    } else {
                        self.file_message = None;
                        self.playing = false;
                        self.elapsed = 0.;
                    }
                }
            } else if config.visu == Visu::Standard
                || !self.search.is_empty()
                || self.inspect_program
                || self.follow_playback
            {
                let height = ui.text_style_height(&egui::TextStyle::Monospace)
                    + ui.spacing().button_padding.y * 2.;
                let active = parsed
                    .as_ref()
                    .ok()
                    .map(|path| path.segments[path.sample(self.elapsed).1].line);
                let follow = if self.follow_playback && self.playing {
                    active
                } else {
                    None
                };
                let target = self.jump_line.take().or_else(|| {
                    if follow != self.followed_line {
                        follow
                    } else {
                        None
                    }
                });
                self.followed_line = follow;
                let list_height = 240.;
                let mut scroll = egui::ScrollArea::both()
                    .id_salt("motion-program")
                    .min_scrolled_height(list_height)
                    .max_height(list_height);
                if let Some(line) = target {
                    let row =
                        line.saturating_sub(1) as f32 * (height + ui.spacing().item_spacing.y);
                    scroll =
                        scroll.vertical_scroll_offset((row - (list_height - height) / 2.).max(0.));
                }
                let error_line = parsed
                    .as_ref()
                    .err()
                    .and_then(|e| e.strip_prefix("Line "))
                    .and_then(|e| e.split(':').next())
                    .and_then(|e| e.parse::<usize>().ok());
                scroll.show_rows(ui, height, self.program_line_starts.len(), |ui, rows| {
                    for i in rows {
                        let error = error_line == Some(i + 1);
                        let search_hit = self.search_line == Some(i + 1) && !self.search.is_empty();
                        let selected = active == Some(i + 1) || error || search_hit;
                        let start = self.program_line_starts[i];
                        let end = self
                            .program_line_starts
                            .get(i + 1)
                            .copied()
                            .unwrap_or(config.program.len());
                        let line = config.program[start..end].lines().next().unwrap_or("");
                        let mut text = highlight_code(
                            &format!("{:>4}  {line}", i + 1),
                            egui::TextStyle::Monospace.resolve(ui.style()),
                        );
                        if error {
                            for section in &mut text.sections {
                                section.format.color = theme::warning();
                            }
                        }
                        let response =
                            ui.selectable_label(selected, text).on_hover_text(if error {
                                crate::i18n::tr("This line prevents playback. Choose Edit program to correct it.")
                            } else {
                                crate::i18n::tr("Click a motion line to inspect its starting position")
                            });
                        if response.clicked() {
                            if let Ok(path) = parsed {
                                if let Ok(index) = path
                                    .segments
                                    .binary_search_by_key(&(i + 1), |segment| segment.line)
                                {
                                    self.elapsed = path.start_time(index);
                                    self.playing = false;
                                    self.move_end = None;
                                }
                            }
                        }
                    }
                });
            } else {
                procerion_ui::note(ui, crate::i18n::tr("Program collapsed. Choose Edit program to inspect or change it."));
            }
        });
    }
    fn positions(&mut self, ui: &mut egui::Ui, config: &Configuration, path: Option<&Toolpath>) {
        let sample = path.map(|path| path.sample(self.elapsed));
        procerion_ui::card(ui, crate::i18n::tr("Position display · preview coordinates"), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.show_machine_travel, false, crate::i18n::tr("Program zero"))
                    .on_hover_text(crate::i18n::tr("Coordinates relative to program zero"));
                ui.selectable_value(&mut self.show_machine_travel, true, crate::i18n::tr("Machine travel"))
                    .on_hover_text(crate::i18n::tr("Distance from the configured lower travel limit"));
            });
            let draw_axis = |ui: &mut egui::Ui, axis: &Axis| {
                let i = axis_index(&axis.name);
                let name = RichText::new(&axis.name).size(20.).strong().color(theme::axis(i));
                ui.add_sized([22., 34.], egui::Label::new(name));
                let value = sample.map_or_else(
                    || format!("{:>9}", "—"),
                    |(position, _, _)| {
                        let offset = if self.show_machine_travel {
                            f64::from(axis.work_zero_mm)
                        } else {
                            0.
                        };
                        format!("{:>9.3}", position[i] + offset)
                    },
                );
                let size = if config.visu == Visu::Compact { 24. } else { 28. };
                ui.label(RichText::new(value).monospace().size(size));
                procerion_ui::note(ui, "mm");
            };
            if config.visu == Visu::Compact {
                ui.horizontal_wrapped(|ui| {
                    for axis in &config.axes {
                        ui.horizontal(|ui| draw_axis(ui, axis));
                    }
                });
            } else {
                for axis in &config.axes {
                    ui.horizontal(|ui| draw_axis(ui, axis));
                }
            }
            if let (Some(path), Some((_, index, feed))) = (path, sample) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(crate::i18n::format("Program feed   {} mm/min", &[&format!("{feed:.0}")]));
                    ui.separator();
                    ui.label(crate::i18n::format("Block   {} / {}", &[&(index + 1).to_string(), &path.segments.len().to_string()]));
                });
                ui.add(
                    egui::ProgressBar::new((self.elapsed / path.seconds).clamp(0., 1.) as f32)
                        .fill(theme::accent().gamma_multiply(0.55))
                        .text(format!("{:.0}%", self.elapsed / path.seconds * 100.)),
                );
            } else {
                ui.label(crate::i18n::tr("Program feed   —"));
                ui.label(crate::i18n::tr("Block   —"));
            }
        });
    }
}
fn supported_commands(ui: &mut egui::Ui) {
        ui.collapsing(crate::i18n::tr("Supported preview commands"), |ui| {
            procerion_ui::note(ui, crate::i18n::tr("G20/G21 units · G90 absolute positions · G91 relative moves · G0 rapid · G1 linear feed · G2/G3 arcs and helices with I/J/K or R · G4 P dwell in seconds · G94 feed per minute."));
            procerion_ui::note(ui, crate::i18n::tr("G17 XY (I/J) · G18 XZ (I/K) · G19 YZ (J/K) · G40/G49 compensation off · G54 uses the configured work offset · G80 cancels modal motion."));
            procerion_ui::note(ui, crate::i18n::tr("For R arcs, positive radius selects the shorter arc and negative selects the longer arc. Use center offsets for a full turn. P sets the turn count (1–32)."));
            procerion_ui::note(ui, crate::i18n::tr("M3/M4/M5 and S are accepted for path preview. M2/M30 end the program."));
            procerion_ui::note(ui, crate::i18n::tr("Preview coordinates are shown in millimetres. Limits include 512 KiB, configured axis travel and supported commands."));
        });
}
#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;
    #[test]
    fn xy_arcs_share_source_lines_and_check_interior_travel() {
        let mut config = Configuration::for_machine(Machine::Milling);
        config.program = "G21 G90 G17\nG0 X20 Y20\nG3 X40 Y20 I10 J0 F600\nG2 X60 Y20 I10 J0\nM30\n".into();
        let preview = parse(&config).unwrap();
        let job = simulation_job(&config).unwrap();
        let restored = crate::simulation::Job::decode(&serde_json::to_vec(&job).unwrap()).unwrap();
        let first_rapid = preview.segments[0].seconds;
        let half_arc = std::f64::consts::PI / 2.;
        let lower = restored.sample(first_rapid + half_arc);
        let upper = restored.sample(first_rapid + 3. * half_arc);
        assert_eq!(lower.line, Some(3));
        assert_eq!(upper.line, Some(4));
        assert!((lower.position[1] - 10.).abs() < 1e-8);
        assert!((upper.position[1] - 30.).abs() < 1e-8);
        assert_eq!(restored.sample(preview.seconds + 1.).position, [60., 20., 0.]);
        config.program = "G21 G90 G17\nG0 X20 Y0\nG3 X40 I10 F600\n".into();
        assert!(parse(&config).unwrap_err().contains("Line 3: Y arc exceeds travel limits"));
        config.program = "G21 G90 G18\nG0 X20 Y20\nG3 X40 J10 F600\n".into();
        assert!(parse(&config).unwrap_err().contains("requires R or center offsets in the selected plane"));
        config.program = "G21 G90 G17\nG0 X20 Y20\nG3 X43 I10 F600\n".into();
        assert!(parse(&config).unwrap_err().contains("matching start/end radii"));
    }

    #[test]
    fn xz_and_yz_helices_preserve_direction_pitch_and_source_line() {
        let mut config = Configuration::for_machine(Machine::Milling);
        config.program = "G21 G90\nG0 X20 Y20 Z20\nG18 G3 X40 Y30 I10 F600\nG19 G2 X50 Y50 J10\nM30\n".into();
        let preview = parse(&config).unwrap();
        let job = simulation_job(&config).unwrap();
        let restored = crate::simulation::Job::decode(&serde_json::to_vec(&job).unwrap()).unwrap();
        let rapid = preview.segments[0].seconds;
        let helix = (10. * std::f64::consts::PI).hypot(10.) / 10.;
        for (elapsed, line, expected) in [
            (rapid + helix / 2., 3, [30., 25., 30.]),
            (rapid + helix * 1.5, 4, [45., 40., 30.]),
        ] {
            let sample = restored.sample(elapsed);
            assert_eq!(sample.line, Some(line));
            for (actual, expected) in sample.position.into_iter().zip(expected) {
                assert!((actual - expected).abs() < 1e-8, "{actual} versus {expected}");
            }
        }
        assert!((preview.seconds - rapid - helix * 2.).abs() < 1e-8);
        assert_eq!(restored.sample(preview.seconds + 1.).position, [50., 50., 20.]);
        config.axes[2].travel_mm = 25;
        assert!(parse(&config).unwrap_err().contains("Line 3: Z arc exceeds travel limits"));
        config.axes[2].travel_mm = 300;
        config.program = "G21 G90 G19\nG0 X20 Y20 Z20\nG2 X30 R10 F600\n".into();
        assert!(parse(&config).unwrap_err().contains("distinct endpoints"));
    }

    #[test]
    fn radius_sign_selects_short_or_long_arc_and_full_turn_keeps_its_source_line() {
        let mut config = Configuration::for_machine(Machine::Milling);
        for (radius, angle) in [(10., std::f64::consts::PI / 3.), (-10., 5. * std::f64::consts::PI / 3.)] {
            config.program = format!("G21 G90 G17\nG0 X30 Y30\nG3 X40 R{radius} F600\n");
            let path = parse(&config).unwrap();
            let arc_time = path.seconds - path.segments[0].seconds;
            assert!((arc_time - angle).abs() < 1e-8);
            assert_eq!(path.segments.last().unwrap().to, [40., 30., 0.]);
        }

        config.program = "G21 G90 G17\nG0 X30 Y30 Z5\nG3 I5 J0 Z10 F600\n".into();
        let path = parse(&config).unwrap();
        let job = simulation_job(&config).unwrap();
        let restored = crate::simulation::Job::decode(&serde_json::to_vec(&job).unwrap()).unwrap();
        let rapid = path.segments[0].seconds;
        let duration = (std::f64::consts::TAU * 5.).hypot(5.) / 10.;
        let middle = restored.sample(rapid + duration / 2.);
        assert_eq!(middle.line, Some(3));
        for (actual, expected) in middle.position.into_iter().zip([40., 30., 7.5]) {
            assert!((actual - expected).abs() < 1e-8);
        }
        assert_eq!(restored.sample(path.seconds + 1.).position, [30., 30., 10.]);
        for (code, expected) in [
            ("G3 X40 R4 F600", "smaller than half"),
            ("G3 X40 I5 R10 F600", "Choose I/J/K"),
            ("G3 R10 F600", "distinct endpoints"),
            ("G1 X40 R10 F600", "requires a G2/G3"),
        ] {
            config.program = format!("G21 G90 G17\nG0 X30 Y30\n{code}\n");
            assert!(parse(&config).unwrap_err().contains(expected), "{code}");
        }
    }

    #[test]
    fn multi_turn_arcs_and_helices_keep_one_line_and_g4_keeps_seconds() {
        use std::f64::consts::{PI, TAU};
        let mut config = Configuration::for_machine(Machine::Milling);
        config.program = "G21 G90 G17\nG0 X30 Y30\nG3 X40 I5 F600 P2\nG2 I5 Z10 P3\n".into();
        let path = parse(&config).unwrap();
        let job = simulation_job(&config).unwrap();
        let restored = crate::simulation::Job::decode(&serde_json::to_vec(&job).unwrap()).unwrap();
        let rapid = path.segments[0].seconds;
        let partial = 3. * PI / 2.;
        let helix = (3. * TAU * 5.).hypot(10.) / 10.;
        assert_eq!(restored.sample(rapid + partial / 2.).line, Some(3));
        let center = restored.sample(rapid + partial + helix / 2.);
        assert_eq!(center.line, Some(4));
        assert!((center.position[2] - 5.).abs() < 1e-8);
        assert!((path.seconds - rapid - partial - helix).abs() < 1e-8);
        assert_eq!(restored.sample(path.seconds + 1.).position, [40., 30., 10.]);
        for invalid in ["0", "1.5", "33"] {
            config.program = format!("G21 G90 G17\nG0 X30 Y30\nG3 I5 F600 P{invalid}\n");
            assert!(parse(&config).unwrap_err().contains("Line 3: G2/G3 P must be an integer"));
        }
        config.program = "G21 G90 G17\nG0 X30 Y30\nG3 I5 F600\nG4 P0.75\n".into();
        assert_eq!(parse(&config).unwrap().segments.last().unwrap().seconds, 0.75);
    }

    #[test]
    fn g4_dwell_exports_as_a_stationary_runtime_step() {
        let mut config = Configuration::for_machine(Machine::Milling);
        config.program = "G21 G90\nG0 X10\nG4 P1.25\nG1 X20 F600\n".into();
        let job = simulation_job(&config).unwrap();
        assert_eq!(job.moves.len(), 3);
        assert!(job.moves[1].dwell);
        assert_eq!(job.moves[1].line, 3);
        assert_eq!(job.moves[1].seconds, 1.25);
        assert_eq!(job.moves[1].to, job.moves[0].to);
    }

    #[test]
    fn program_number_header_preserves_lines_and_tcp_accepts_g49() {
        let mut config = Configuration::for_machine(Machine::Milling);
        config.program = "%\nO0000 (program number)\nG21 G90 G49\nG0 X1\nM30\n".into();
        assert_eq!(parse(&config).unwrap().segments[0].line, 4);
        assert_eq!(simulation_job(&config).unwrap().moves[0].line, 4);
        for invalid in ["O1.5", "O-1", "O1 G49", "O1\nO2", "G21\nO1"] {
            config.program = format!("{invalid}\nG21 G90\nG0 X1\n");
            assert!(parse(&config).unwrap_err().contains("program number"));
        }
        config.program = "G21 G90\nG43 H4\nG0 X1".into();
        assert!(simulation_job(&config).unwrap_err().contains("G43"));
    }

    #[test]
    fn simulation_job_uses_preview_positions_and_rejects_auxiliary_commands() {
        let mut config = Configuration::for_machine(Machine::Milling);
        let preview = parse(&config).unwrap();
        let job = simulation_job(&config).unwrap();
        let bytes = serde_json::to_vec(&job).unwrap();
        let restored = crate::simulation::Job::decode(&bytes).unwrap();
        assert_eq!(restored.revision, job.revision);
        assert_eq!(job.moves.len(), preview.segments.len());
        assert_eq!(job.moves.last().unwrap().to, preview.segments.last().unwrap().to);
        config.program = "G21 G90\nM3 S2000\nG0 X5".into();
        assert!(simulation_job(&config).unwrap_err().contains("Line 2"));
    }

    #[test]
    fn examples_stay_in_their_machine_envelopes_and_parser_never_approximates_unsupported_code() {
        for machine in [Machine::Milling, Machine::Cutting, Machine::Lathe] {
            let c = Configuration::for_machine(machine);
            let p = parse(&c).unwrap();
            assert!(p.seconds > 0.);
            assert!(p.segments.len() > 3);
            assert_eq!(p.sample(p.seconds + 10.).0, p.segments.last().unwrap().to);
            let encoded = toml::to_string(&c).unwrap();
            assert_eq!(toml::from_str::<Configuration>(&encoded).unwrap(), c);
            for bad in [
                "G21 G90\nG2 X10 Y10",
                "G21 G90\nM3 S6000",
                "G91\nG0 X1",
                "G21 G90 G91\nG0 X1",
                "G21 G90\nG0 X999999",
                "G0 X10",
                "G21 G90\nG1 X10",
                "G21 G90\nG0 X1 X2",
                "G21 G90\nG0 G1 X1 F100",
                "G21 G90\nG1 X1 F100 F200",
            ] {
                let mut c = c.clone();
                c.program = bad.into();
                assert!(parse(&c).is_err(), "accepted {bad}");
            }
        }
    }
    #[test]
    fn operator_and_wizard_layouts_render_without_overflow_at_small_and_large_widths() {
        for width in [640., 1100.] {
            for machine in [Machine::Milling, Machine::Cutting, Machine::Lathe] {
                let ctx = egui::Context::default();
                let mut config = Configuration::for_machine(machine);
                let mut state = Preview::default();
                for step in 0..4 {
                    let _ = procerion_ui::preview::run(&ctx, 
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                Vec2::new(width, 900.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                setup(ui, &mut config, step);
                            });
                        },
                    );
                }
                for style in [Visu::Standard, Visu::Compact] {
                    config.visu = style;
                    let _ = procerion_ui::preview::run(&ctx, 
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                Vec2::new(width, 900.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                state.show(ui, &mut config);
                            });
                        },
                    );
                }
            }
        }
    }
    #[test]
    fn inspecting_a_move_pauses_playback_at_its_start_without_changing_code() {
        let config = Configuration::default();
        let path = parse(&config).unwrap();
        let mut state = Preview::default();
        state.playing = true;
        state.editing = true;
        assert!(state.inspect_move(&path, 2));
        assert!(!state.playing);
        assert!(!state.editing);
        assert!(state.inspect_program);
        assert_eq!(state.jump_line, Some(path.segments[2].line));
        assert_eq!(
            state.elapsed,
            path.segments[0].seconds + path.segments[1].seconds
        );
        assert_eq!(path.sample(state.elapsed).1, 2);
        for (index, segment) in path.segments.iter().enumerate() {
            assert!(state.inspect_move(&path, index));
            let (position, selected, _) = path.sample(state.elapsed);
            assert_eq!(selected, index);
            assert_eq!(position, segment.from);
        }
        let elapsed = state.elapsed;
        assert!(!state.inspect_move(&path, path.segments.len()));
        assert_eq!(state.elapsed, elapsed);
        assert!(state.inspect_move(&path, 0));
        assert_eq!(state.elapsed, 0.);
        assert_eq!(config, Configuration::default());
    }
    #[test]
    fn path_picking_uses_nearest_screen_segment_and_handles_collapsed_projection() {
        use egui::pos2;
        let segments = [
            (pos2(0., 0.), pos2(100., 0.)),
            (pos2(0., 20.), pos2(100., 20.)),
            (pos2(150., 50.), pos2(150., 50.)),
        ];
        assert_eq!(pick_segment(pos2(40., 3.), &segments), Some(0));
        assert_eq!(pick_segment(pos2(40., 18.), &segments), Some(1));
        assert_eq!(pick_segment(pos2(151., 51.), &segments), Some(2));
        assert_eq!(pick_segment(pos2(110., 0.), &segments), None);
        assert_eq!(pick_segment(pos2(40., 10.), &segments), None);
        assert_eq!(pick_segment(pos2(0., 0.), &[]), None);
    }
    #[test]
    fn highlighting_preserves_unicode_comments_whitespace_and_unfinished_input() {
        for source in [
            "N10 G1X20.5 Y-2 F100 ; højde\n",
            "(temperatur °C)\r\nG21 G90",
            "(unfinished ☀",
            "G1 X+",
            "",
        ] {
            let job = highlight_code(source, egui::FontId::monospace(13.));
            assert_eq!(job.text, source);
            let restored: String = job
                .sections
                .iter()
                .map(|section| &job.text[section.byte_range.start.0..section.byte_range.end.0])
                .collect();
            assert_eq!(restored, source);
        }
        let job = highlight_code("G1 X20 F100 ; comment", egui::FontId::monospace(13.));
        assert!(job.sections.iter().any(|s| s.format.color == theme::info()));
        assert!(job
            .sections
            .iter()
            .any(|s| s.format.color == theme::success()));
        assert_eq!(job.sections.last().unwrap().format.color, theme::muted());
    }
    #[test]
    fn program_search_is_literal_case_insensitive_and_reports_original_line_numbers() {
        let code = "(Start X20)\nG21 G90\n\nG1 X20.5 F100\nG1 X200\n; x20.5 comment\n";
        assert_eq!(find_program_lines(code, "x20.5"), vec![4, 6]);
        assert_eq!(find_program_lines(code, "G1"), vec![4, 5]);
        assert_eq!(find_program_lines(code, "START"), vec![1]);
        assert!(find_program_lines(code, "x20.*").is_empty());
        assert!(find_program_lines(code, "").is_empty());
        assert!(find_program_lines(code, "G2").contains(&2));
    }
    #[test]
    fn preview_reuses_parse_results_and_revalidates_when_offset_or_source_changes() {
        let mut config = Configuration::default();
        config.program = "G21 G90 G0 Z-1\n".into();
        let mut preview = Preview::default();
        let invalid = preview.parsed_program(&config);
        assert!(invalid.is_err());
        assert!(std::sync::Arc::ptr_eq(
            &invalid,
            &preview.parsed_program(&config)
        ));
        config.axes[2].work_zero_mm = 1;
        let valid = preview.parsed_program(&config);
        assert!(valid.is_ok());
        assert!(std::sync::Arc::ptr_eq(
            &valid,
            &preview.parsed_program(&config)
        ));
        config.program.push_str("Z-2\n");
        assert!(preview.parsed_program(&config).is_err());
    }
    #[test]
    fn fitting_work_offset_uses_full_program_and_preserves_setup_on_failure() {
        let mut config = Configuration::default();
        config.program = "G21 G90 G0 Z-0.076\nX-4\nZ290\n".into();
        let program = config.program.clone();
        assert!(fit_work_offset(&mut config).unwrap());
        assert_eq!(config.axes[0].work_zero_mm, 4);
        assert_eq!(config.axes[2].work_zero_mm, 1);
        assert_eq!(config.program, program);
        assert!(parse(&config).is_ok());
        config.program.push_str("X600\n");
        let original = config.clone();
        assert!(fit_work_offset(&mut config).is_err());
        assert_eq!(config, original);
    }
    #[test]
    fn work_zero_permits_negative_program_positions_within_axis_travel() {
        let mut config = Configuration::default();
        config.program = "G20 G90\nG0 Z0.050\nG1 X3.300 Z-0.003 F13\n".into();
        assert!(parse(&config)
            .unwrap_err()
            .starts_with("Line 3: Z -0.076 mm"));
        let legacy = serde_json::to_string(&config)
            .unwrap()
            .replace("\"work_zero_mm\":0,", "");
        assert_eq!(
            serde_json::from_str::<Configuration>(&legacy).unwrap(),
            config
        );
        config.axes[2].work_zero_mm = 1;
        let path = parse(&config).unwrap();
        assert!((path.segments[1].to[2] + 0.0762).abs() < 1e-9);
        config.program.push_str("G21 G0 Z300\n");
        assert!(parse(&config).unwrap_err().contains("outside -1 to 299 mm"));
        config.program = "G21 G90 G0 Z-1.1\n".into();
        assert!(parse(&config).is_err());
    }
    #[test]
    fn dwell_keeps_position_and_motion_mode_and_rejects_invalid_blocks() {
        let mut config = Configuration::default();
        config.program = "G21 G90 G0 X10\nG4 P1.5\nX20\n".into();
        let path = parse(&config).unwrap();
        assert_eq!(path.segments[1].kind, SegmentKind::Dwell);
        assert_eq!(path.segments[2].kind, SegmentKind::Rapid);
        assert_eq!(
            path.sample(path.start_time(1) + 0.75),
            ([10., 0., 0.], 1, 0.)
        );
        assert_eq!(path.sample(path.segments[1].end_seconds).1, 2);
        assert!((path.seconds - 1.9).abs() < 1e-9);
        config.rapid_mm_min = 6000;
        let faster = parse(&config).unwrap();
        assert!((faster.seconds - 1.7).abs() < 1e-9);
        assert_eq!(faster.segments[1].seconds, 1.5);
        let text = toml::to_string(&config).unwrap();
        let legacy = text.replace("rapid_mm_min = 6000\n", "");
        assert_eq!(
            toml::from_str::<Configuration>(&legacy)
                .unwrap()
                .rapid_mm_min,
            3000
        );
        for invalid in ["G4", "G4 P-1", "G4 P1 X20", "G4 P1 P2", "P1"] {
            config.program = format!("G21 G90 G0 X10\n{invalid}\n");
            assert!(parse(&config).is_err(), "accepted {invalid}");
        }
    }
    #[test]
    fn cam_prologue_uses_configured_work_offset_and_g80_cancels_implicit_motion() {
        let mut config = Configuration::default();
        config.axes[2].work_zero_mm = 1;
        config.program =
            "G17 G21 G40 G49 G54 G80 G90 G94\nG0 Z1\nG1 Z-1 F100\nG80\nG0 Z1\nM30\n".into();
        let path = parse(&config).unwrap();
        assert_eq!(path.segments.len(), 3);
        assert_eq!(path.segments[1].to[2], -1.);
        for invalid in ["G80\nZ1", "G80 G0 Z1", "G55", "G41", "G81 X1"] {
            config.program = format!("G21 G90 G0 Z1\n{invalid}\n");
            assert!(parse(&config).is_err(), "accepted {invalid}");
        }
    }
    #[test]
    fn relative_moves_use_current_position_and_respect_axis_limits() {
        let mut config = Configuration::default();
        config.program = "G21 G90 G0 X10 Y5\nG91 G1 X-2 F100\nG20 X1\nG21 G90 X1\n".into();
        // Unit changes require a feed in the new units for a feed move.
        assert!(parse(&config).unwrap_err().starts_with("Line 3:"));
        config.program = config
            .program
            .replace("G20 X1", "G20 X1 F10")
            .replace("G21 G90 X1", "G21 G90 X1 F100");
        let path = parse(&config).unwrap();
        assert_eq!(path.segments[1].to, [8., 5., 0.]);
        assert_eq!(path.segments[2].to, [33.4, 5., 0.]);
        assert_eq!(path.segments[3].to, [1., 5., 0.]);
        config.program.push_str("G91 X-2\n");
        assert!(parse(&config).unwrap_err().contains("X -1.000 mm"));
    }
    #[test]
    fn inch_program_converts_positions_and_feed_after_block_units() {
        let mut config = Configuration::default();
        config.program = "G90\nG20\nG49\nM3 S15000\nG0 X0.001 Y0.001 Z0.050\nG1 Z0.000 F13\nG1 X1 F50\nM5\nM30\nG91\n".into();
        let path = parse(&config).unwrap();
        assert_eq!(path.segments.len(), 3);
        assert_eq!(path.segments[2].to[0], 25.4);
        assert!((path.segments[1].feed - 330.2).abs() < 1e-9);
        assert!((path.segments[2].feed - 1270.).abs() < 1e-9);
        config.program = "G90 G0 X1 G20\nG1 X2 F2 G21\n".into();
        let path = parse(&config).unwrap();
        assert_eq!(path.segments[0].to[0], 25.4);
        assert_eq!(path.segments[1].to[0], 2.);
    }
    #[test]
    fn programs_over_two_thousand_lines_keep_all_moves_and_source_line_numbers() {
        let mut config = Configuration::default();
        config.program = format!("G21 G90 G0\n{}", "X10\nX20\n".repeat(1100));
        let path = parse(&config).unwrap();
        assert_eq!(path.segments.len(), 2200);
        assert_eq!(path.segments.last().unwrap().line, 2201);
        let index = 2100;
        let segment = &path.segments[index];
        let (position, active, _) = path.sample(path.start_time(index) + segment.seconds / 2.);
        assert_eq!(active, index);
        assert!((position[0] - 15.).abs() < 1e-9);
        assert_eq!(path.sample(segment.end_seconds).1, index + 1);
        assert_eq!(path.segments.last().unwrap().to[0], 20.);
    }
    #[test]
    fn long_program_editor_stays_bounded_and_does_not_modify_the_program() {
        let ctx = egui::Context::default();
        let mut config = Configuration::default();
        config.program = "(long program)\n".repeat(1999) + "G92\n";
        let original = config.clone();
        let mut state = Preview::default();
        state.editing = true;
        let output = procerion_ui::preview::run(&ctx, 
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1100., 900.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let content = ui.scope(|ui| {
                        assert!(!state.show(ui, &mut config));
                    });
                    assert!(
                        content.response.rect.height() < 1000.,
                        "editor expanded with the entire program"
                    );
                });
            },
        );
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.job.text.as_str()),
                _ => None,
            })
            .collect();
        assert!(labels.contains(&"Preview unavailable"));
        assert!(labels.contains(&"Position display · preview coordinates"));
        assert!(labels.contains(&"Program feed   —"));
        assert_eq!(config, original);
        assert!(parse(&config).unwrap_err().starts_with("Line 2000:"));
    }
    #[test]
    fn program_file_decoder_accepts_utf8_bom_and_rejects_binary_empty_and_oversized_data() {
        assert_eq!(
            decode_program(b"\xef\xbb\xbfG21 G90\r\nG0 X1".to_vec()).unwrap(),
            "G21 G90\r\nG0 X1"
        );
        assert!(decode_program(vec![b' '; MAX_PROGRAM_BYTES + 1]).is_err());
        assert!(decode_program(vec![0xff]).is_err());
        assert!(decode_program(b"G21\0G90".to_vec()).is_err());
        assert!(decode_program(b" \r\n".to_vec()).is_err());
    }
    #[test]
    fn zoom_keeps_pointer_anchor_and_fit_restores_the_whole_path() {
        let mut state = Preview::default();
        state.pan = Vec2::new(40., -20.);
        let anchor = Vec2::new(100., 60.);
        let before = anchor - state.pan;
        state.zoom_at(anchor, 2.);
        assert_eq!(state.zoom, 2.);
        assert_eq!((anchor - state.pan) / state.zoom, before);
        state.zoom_at(anchor, 100.);
        assert_eq!(state.zoom, 6.);
        state.zoom_at(anchor, 0.001);
        assert_eq!(state.zoom, 0.5);
        state.fit_view();
        assert_eq!(state.zoom, 1.);
        assert_eq!(state.pan, Vec2::ZERO);
    }
    #[test]
    fn orthographic_views_keep_real_axis_coordinates_and_up_direction() {
        let point = [12., 34., 56.];
        for machine in [Machine::Milling, Machine::Cutting, Machine::Lathe] {
            assert_eq!(
                project_point(point, machine, View::Top),
                Vec2::new(12., -34.)
            );
            assert_eq!(
                project_point(point, machine, View::Front),
                Vec2::new(12., -56.)
            );
            assert_eq!(
                project_point(point, machine, View::Side),
                Vec2::new(34., -56.)
            );
        }
    }
    #[test]
    fn preview_respects_modal_feed_compact_words_and_interpolated_positions() {
        let mut c = Configuration::default();
        c.program = "G21G90\nG0X10\nG1X20F60\nX30 (continue)\n".into();
        let p = parse(&c).unwrap();
        assert_eq!(p.segments.len(), 3);
        assert_eq!(p.sample(p.segments[0].seconds).1, 1);
        assert!((p.seconds - 20.2).abs() < 0.00001);
        assert!((p.sample(5.2).0[0] - 15.).abs() < 0.00001);
    }
}

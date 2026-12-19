//! Shared CNC screen definition for Studio and the native panel.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PositionSignal {
    AxisX,
    AxisY,
    AxisZ,
}

impl PositionSignal {
    pub const ALL: [Self; 3] = [Self::AxisX, Self::AxisY, Self::AxisZ];

    pub fn label(self) -> &'static str {
        match self {
            Self::AxisX => "Axis X position",
            Self::AxisY => "Axis Y position",
            Self::AxisZ => "Axis Z position",
        }
    }

    pub fn read(self, sample: &Snapshot) -> f64 {
        sample.position[match self {
            Self::AxisX => 0,
            Self::AxisY => 1,
            Self::AxisZ => 2,
        }]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpindleSignal {
    Actual,
    Reference,
}

impl SpindleSignal {
    pub const ALL: [Self; 2] = [Self::Actual, Self::Reference];

    pub fn label(self) -> &'static str {
        match self {
            Self::Actual => "Actual speed",
            Self::Reference => "Speed reference",
        }
    }

    pub fn read(self, sample: &Snapshot) -> f64 {
        match self {
            Self::Actual => sample.spindle_actual,
            Self::Reference => sample.spindle_reference,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub schema_version: u32,
    pub title: String,
    pub positions: [PositionSignal; 3],
    pub spindle: SpindleSignal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<WatchBindings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openplc: Option<OpenPlcMap>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchBindings {
    pub positions: [String; 3],
    pub spindle: String,
    pub fault: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub commanded_steps: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub step_readback: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub axis_stage: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub program_line: String,
}

impl WatchBindings {
    pub const COUNT: usize = 9;
    pub const FAULT: usize = 4;
    pub const COMMANDED_STEPS: usize = 5;
    pub const STEP_READBACK: usize = 6;
    pub const AXIS_STAGE: usize = 7;
    pub const PROGRAM_LINE: usize = 8;
    pub const LABELS: [&'static str; Self::COUNT] = [
        "X",
        "Y",
        "Z",
        "Spindle",
        "Fault",
        "Commanded steps",
        "STEP readback",
        "Axis stage",
        "G-code line",
    ];

    pub fn diagnostic_value(index: usize, raw: &str) -> Option<&str> {
        match (index, raw) {
            (Self::COMMANDED_STEPS | Self::PROGRAM_LINE, raw) => {
                raw.parse::<u64>().ok().map(|_| raw)
            }
            (Self::STEP_READBACK, "TRUE") => Some("ON"),
            (Self::STEP_READBACK, "FALSE") => Some("OFF"),
            (Self::AXIS_STAGE, "0") => Some("Ready"),
            (Self::AXIS_STAGE, "1") => Some("Homing"),
            (Self::AXIS_STAGE, "2") => Some("Positioning"),
            (Self::AXIS_STAGE, "3") => Some("Jogging"),
            (Self::AXIS_STAGE, "4") => Some("Controlled stop"),
            (Self::AXIS_STAGE, "5") => Some("Complete"),
            (Self::AXIS_STAGE, "6") => Some("Fault"),
            _ => None,
        }
    }

    pub fn paths(&self) -> [&str; Self::COUNT] {
        let [x, y, z] = &self.positions;
        [
            x.trim(),
            y.trim(),
            z.trim(),
            self.spindle.trim(),
            self.fault.trim(),
            self.commanded_steps.trim(),
            self.step_readback.trim(),
            self.axis_stage.trim(),
            self.program_line.trim(),
        ]
    }
}

impl Default for Definition {
    fn default() -> Self {
        Self {
            schema_version: 1,
            title: "CNC operator panel".into(),
            positions: PositionSignal::ALL,
            spindle: SpindleSignal::Actual,
            watch: None,
            openplc: None,
        }
    }
}

impl Definition {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err(format!(
                "Unsupported CNC panel version {}",
                self.schema_version
            ));
        }
        if self.title.trim().is_empty()
            || self.title.chars().count() > 100
            || self.title.chars().any(char::is_control)
        {
            return Err("Enter a panel title with 1–100 printable characters.".into());
        }
        if let Some(map) = &self.openplc {
            map.validate(self.watch.as_ref().ok_or("Watch bindings missing.")?)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenPlcMap {
    pub md5: String,
    pub variables: Vec<plc_studio::watch_data::Variable>,
}

impl OpenPlcMap {
    pub fn resolve(
        md5: &str,
        variables: &[plc_studio::watch_data::Variable],
        bindings: &WatchBindings,
    ) -> Result<Self, String> {
        let mut selected = Vec::new();
        for path in bindings.paths().into_iter().filter(|path| !path.is_empty()) {
            if selected
                .iter()
                .any(|v: &plc_studio::watch_data::Variable| v.path == path)
            {
                continue;
            }
            let mut matches = variables.iter().filter(|variable| variable.path == path);
            let variable = matches
                .next()
                .filter(|_| matches.next().is_none())
                .ok_or_else(|| format!("Watch symbol missing or ambiguous: {path}"))?;
            selected.push(variable.clone());
        }
        let map = Self {
            md5: md5.into(),
            variables: selected,
        };
        map.validate(bindings)?;
        Ok(map)
    }

    fn validate(&self, bindings: &WatchBindings) -> Result<(), String> {
        let paths = bindings.paths();
        if self.md5.len() != 32 || !self.md5.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Invalid OpenPLC build identity.".into());
        }
        if self.variables.is_empty() || self.variables.len() > paths.len() {
            return Err("Configure at least one PLC Watch binding.".into());
        }
        for (index, path) in paths
            .into_iter()
            .enumerate()
            .filter(|(_, path)| !path.is_empty())
        {
            let mut matches = self
                .variables
                .iter()
                .filter(|variable| variable.path == path);
            let valid = matches.next().is_some_and(|variable| {
                plc_studio::watch_data::width(&variable.kind) == Some(variable.size)
                    && match index {
                        WatchBindings::FAULT | WatchBindings::STEP_READBACK => {
                            variable.kind == "BOOL"
                        }
                        WatchBindings::COMMANDED_STEPS
                        | WatchBindings::AXIS_STAGE
                        | WatchBindings::PROGRAM_LINE => matches!(
                            variable.kind.as_str(),
                            "SINT" | "INT" | "DINT" | "LINT" | "USINT" | "UINT" | "UDINT" | "ULINT"
                        ),
                        _ => !matches!(variable.kind.as_str(), "BOOL" | "TIME"),
                    }
            });
            if !valid || matches.next().is_some() {
                return Err(format!("Invalid Watch mapping for {path}"));
            }
        }
        if self
            .variables
            .iter()
            .any(|variable| !paths.contains(&variable.path.as_str()))
        {
            return Err("OpenPLC map contains an unbound symbol.".into());
        }
        Ok(())
    }

    pub fn read(
        &self,
        client: &mut plc_runtime_client::RpcClient,
        bindings: &WatchBindings,
    ) -> Result<[Option<String>; WatchBindings::COUNT], String> {
        let values: Vec<_> = client
            .read(&self.md5, &plc_studio::watch_data::symbols(&self.variables))?
            .iter()
            .map(|value| value.display())
            .collect();
        Ok(bindings.paths().map(|path| {
            self.variables
                .iter()
                .position(|variable| variable.path == path)
                .map(|index| values[index].clone())
        }))
    }
}

pub struct Snapshot {
    pub position: [f64; 3],
    pub spindle_actual: f64,
    pub spindle_reference: f64,
    pub fault: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use plc_studio::watch_data::Variable;

    #[test]
    fn exported_openplc_screen_contains_only_typed_bound_symbols() {
        let bindings = WatchBindings {
            positions: ["Main.X".into(), String::new(), "Main.X".into()],
            spindle: String::new(),
            fault: "Main.Fault".into(),
            step_readback: "Main.Fault".into(),
            ..Default::default()
        };
        let position = Variable {
            address: None,
            array: 1,
            element: 2,
            path: "Main.X".into(),
            kind: "REAL".into(),
            size: 4,
        };
        let fault = Variable {
            address: None,
            array: 2,
            element: 4,
            path: "Main.Fault".into(),
            kind: "BOOL".into(),
            size: 1,
        };
        let unused = Variable {
            address: None,
            path: "Main.Unused".into(),
            ..position.clone()
        };
        let md5 = "0123456789abcdef0123456789abcdef";
        let map = OpenPlcMap::resolve(md5, &[unused, position.clone(), fault.clone()], &bindings)
            .unwrap();
        assert_eq!(map.variables, [position.clone(), fault.clone()]);
        let screen = Definition {
            watch: Some(bindings.clone()),
            openplc: Some(map),
            ..Definition::default()
        };
        let mut restored: Definition =
            serde_json::from_str(&serde_json::to_string(&screen).unwrap()).unwrap();
        assert_eq!(restored, screen);
        assert!(restored.validate().is_ok());
        let mut wrong_type = bindings.clone();
        wrong_type.commanded_steps = "Main.X".into();
        assert!(OpenPlcMap::resolve(md5, &[position.clone(), fault.clone()], &wrong_type).is_err());
        restored.openplc.as_mut().unwrap().variables[1].size = 2;
        assert!(restored.validate().is_err());
        assert!(OpenPlcMap::resolve(md5, &[position.clone(), position, fault], &bindings).is_err());
    }
}

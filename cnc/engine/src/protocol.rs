//! The job port: JSON-RPC 2.0 in frames (as the runtime plugins), on a loopback address. The
//! panel stages a job, starts, pauses, resumes and resets it, and asks for its status. The format
//! is the one of the earlier simulator, with more states and figures.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum RunState {
    /// A job is staged and not running.
    Staged,
    Running,
    /// Slowing down to a stop along the path (a hold).
    Holding,
    /// Stopped along the path; [`Telemetry::reason`] says why.
    Paused,
    Complete,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Telemetry {
    pub revision: String,
    pub state: RunState,
    pub line: Option<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dwell: bool,
    pub position: [f64; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<ProgramProgress>,
    /// The job's move the machine is on (the engine, v0.2.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    /// Why the machine holds or does not start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The speed along the path, mm/min.
    #[serde(default)]
    pub speed_mm_min: f64,
    /// The feed override in effect, %.
    #[serde(default = "hundred")]
    pub override_percent: f64,
}

/// Where the machine stands and whether it is jogged, also without a job (the engine, v0.3.0:
/// `cnc.position`, `cnc.jog`, `cnc.jog_stop`, `cnc.override`).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Position {
    pub position: [f64; 3],
    #[serde(default)]
    pub jogging: bool,
    /// Why the machine cannot be jogged or started now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The panel's own feed override, %.
    #[serde(default = "hundred")]
    pub panel_override_percent: f64,
    /// The feed override in effect (the PLC's times the panel's), %.
    #[serde(default = "hundred")]
    pub override_percent: f64,
    /// The speed of the axes together, mm/min.
    #[serde(default)]
    pub speed_mm_min: f64,
}

fn hundred() -> f64 {
    100.
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProgramProgress {
    /// Plan time: what is done of the program at 100 %, and the whole program.
    pub elapsed_seconds: f64,
    pub total_seconds: f64,
}

pub fn loopback_address(value: &str) -> Result<std::net::SocketAddr, String> {
    let address: std::net::SocketAddr = value
        .parse()
        .map_err(|_| "Enter a numeric loopback address and port, for example 127.0.0.1:8765.")?;
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err("The CNC engine's job port requires a loopback address and nonzero port. Use an SSH tunnel for remote access.".into());
    }
    Ok(address)
}

/// A panel's connection to the job port.
pub struct NetworkClient {
    stream: std::net::TcpStream,
    input: std::io::BufReader<std::net::TcpStream>,
    next_id: u64,
}

impl NetworkClient {
    pub fn connect(address: std::net::SocketAddr) -> Result<Self, String> {
        use std::time::Duration;
        if !address.ip().is_loopback() || address.port() == 0 {
            return Err("The CNC engine's address must be a loopback endpoint.".into());
        }
        let configure = || -> std::io::Result<Self> {
            let stream = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
            stream.set_read_timeout(Some(Duration::from_secs(3)))?;
            stream.set_write_timeout(Some(Duration::from_secs(3)))?;
            stream.set_nodelay(true)?;
            let input = std::io::BufReader::new(stream.try_clone()?);
            Ok(Self { stream, input, next_id: 0 })
        };
        let mut client = configure()
            .map_err(|error| format!("Could not connect to the CNC engine at {address}: {error}"))?;
        let result = client.call(
            "plugin.initialize",
            serde_json::json!({"api":{"major":plc_runtime_client::API_MAJOR,"minor":0}}),
        )?;
        if result.pointer("/api/major").and_then(serde_json::Value::as_u64)
            != Some(plc_runtime_client::API_MAJOR)
        {
            return Err("Incompatible CNC engine API.".into());
        }
        Ok(client)
    }

    pub fn call(&mut self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
        use serde_json::{json, Value};
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        plc_runtime_client::write_frame(&mut self.stream, &request)
            .map_err(|error| format!("Sending to the CNC engine failed: {error}"))?;
        let reply = plc_runtime_client::read_frame(&mut self.input)
            .map_err(|error| format!("Reading from the CNC engine failed: {error}"))?
            .ok_or("The CNC engine closed the connection.")?;
        if reply.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || reply.get("id").and_then(Value::as_u64) != Some(id)
        {
            return Err("Invalid reply identity from the CNC engine.".into());
        }
        if let Some(error) = reply.get("error") {
            return Err(error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("The CNC engine rejected the request.")
                .into());
        }
        reply.get("result").cloned().ok_or("The CNC engine's reply has no result.".into())
    }
}

//! CNC for Procerion (Studio 0.999.321): the machine setup, G-code program and toolpath
//! preview of the CNC tool, the simulated CNC runtime and the operator panel's screen
//! definition. Moved out of Logic Studio, which starts the tool for a project
//! (package org.procerion.cnc, `plc_runtime_client::project_tool`).
pub mod engine_setup;
pub mod pendant;
pub mod i18n;
pub mod machine;
pub mod simulation;
pub mod theme;
pub mod visu;

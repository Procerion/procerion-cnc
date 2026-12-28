# Procerion CNC

CNC for [Procerion](https://github.com/Procerion/procerion): a G-code
interpreter, a CNC engine that runs beside the Procerion Runtime on the PLC, the
CNC tool Logic Studio opens for a project, and an operator panel with support for
an XHC HB04 USB pendant.

> **Status: alpha.** The engine plans and runs jobs against simulated axes and
> has been tried with a pendant; driving real servo axes (EtherCAT CSP) is the
> next step. The pendant is never a safety device: an emergency stop circuit
> must not depend on this software.

## Layout

```text
cnc/gcode/                 G-code interpreter (procerion-gcode)
cnc/engine/                CNC engine (procerion-cnc-engine): planner with acceleration and
                           look-ahead, feed hold and override, jogging, job port
cnc/tools/                 the CNC tool (procerion-cnc) and the operator panel
                           (procerion-cnc-panel)
packages/org.procerion.cnc the package Studio installs
scripts/build-cnc-tools.ps1 builds the package for this computer and, with Zig, the engine for
                           the WAGO PFC200
docs/CNC-SIMULATION-TCP.md the engine's job port, simulation, SSH tunnel
```

The engine and the tools build against the plugin API client
(`plc-runtime-client`) and the translation catalogues (`procerion-i18n`) of the
main repository, as Git dependencies at one of its release tags.

## Building

```sh
cargo test --locked --manifest-path cnc/Cargo.toml --workspace
pwsh scripts/build-cnc-tools.ps1 -NoArm
cnc/target/release/procerion-cnc-engine --simulate --listen 127.0.0.1:8765
```

## Licence

MIT ([LICENSE-MIT](LICENSE-MIT)) or Apache-2.0 ([LICENSE-APACHE](LICENSE-APACHE)), at
your option, as Logic Studio and the runtime; see [LICENSING.md](LICENSING.md).
Contributions are welcome under the same licences ([CONTRIBUTING.md](CONTRIBUTING.md)).

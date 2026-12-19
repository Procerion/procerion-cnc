# Licensing

Copyright (c) 2026 Roy Michelsen

Procerion has one licence model for all of its parts:

| Part | Licence | In short |
| --- | --- | --- |
| ST libraries | MIT License | Free use, modification and distribution. |
| Procerion Runtime | Sustainable Use License 1.0 | Free for your own use. Integration in a commercial product needs a separate licence. |
| Procerion Logic Studio | Sustainable Use License 1.0 | The same model as the runtime. |
| Contributions | Harmony CLA 1.0, Option Five | Contributors keep their copyright. See [CONTRIBUTING.md](CONTRIBUTING.md). |
| OEM and embedded distribution | Commercial OEM agreement | A separate commercial distribution agreement, made case by case. |
| Project server and PAM | Proprietary licence | Not part of this repository. |
| Support and maintenance | Commercial service agreement | |

The text of the Sustainable Use License is in [LICENSE](LICENSE), and the MIT
License is in [LICENSE-MIT](LICENSE-MIT).

## What is under the MIT License

These parts are under the MIT License, so that PLC programs, adapters and
drivers can be written and distributed freely:

- `libraries/`: the ST libraries.
- `templates/`, `examples/` and `crates/help/content/examples/`: ST code and
  projects meant to be copied into your own projects.
- `crates/procerion-runtime/abi/`: the program interface, the standard
  function header and the glue code. They are compiled into your PLC program
  together with the STruC++ runtime headers, whose GPL runtime library
  exception needs a GPL-compatible licence for this code.
- The build scripts that run in the same Node process as the STruC++ compiler:
  `scripts/compile-openplc.mjs`, `compiler-diagnostics.mjs`, `gvl-locations.mjs`,
  `iec-standard-library.mjs`, `openplc-configuration.mjs`, `st-rewrite.mjs`,
  `st-source-scan.mjs`, `st-language-service.mjs` and `iec-probes.mjs`. STruC++
  is GPL-3.0, so code loaded together with it needs a GPL-compatible licence.
  Studio and the runtime only start these scripts as separate processes.
- `crates/runtime/` and `docs/plugin-api/`: the plugin API (client, types and
  JSON schemas) for runtime adapters, compilers and tools, with
  `crates/i18n/`, the translation crate it uses.
- `crates/driver/`: the contract for bus drivers.
- `crates/bus/` and `docs/bus/`: the signal bus format.
- `crates/wago-dal/`: the binding to WAGO's device abstraction layer.
- `crates/studio/src/visu_preview.html`: the web page Studio exports for an HMI
  and the HMI gateway serves.
- `crates/codegen/` (procerion-codegen): the models of the graphical languages
  and the Structured Text Studio generates from them, with the ST lexer they
  share with Studio's language services. They are part of the compilation the
  STruC++ Runtime Library Exception looks at, so they depend on no crate under
  the Sustainable Use License. The editors stay in Studio. So far SFC, FBD (its
  model, the pin values and module ports it uses, and its generator) and
  Ladder (its model, the function block boxes and its generator) are there, and
  so are the ST of the alarm configuration and the declarations Studio puts into
  a program (the control variables of recipes and data sources, and what "Insert
  into Main" adds for KNX and the I/O addresses). So are the task configuration (the
  CONFIGURATION with its TASKs) and the assembly of the build source (the marked
  parts, with methods and properties put inside their blocks).
- The runtime's build steps between the ST source and the C++ compiler:
  `crates/procerion-runtime/src/toolchain.rs` (runs STruC++, writes the glue
  code, adjusts the generated header) and `src/std_calls.rs` (rewrites calls
  of standard functions). They are part of the compilation the STruC++ Runtime
  Library Exception looks at (below).
- Code that Studio or the runtime's tool chain generates into your PLC program
  or project, such as structured text made from FBD, Ladder, SFC, alarms and
  recipes, and the glue code written into the build folder.

Everything else in this repository is under the Sustainable Use License.

## Your own work

Your PLC programs, projects, HMI designs and the files Studio makes from them
are yours. Using Studio or the runtime to make them does not put them under
the Sustainable Use License.

## Your own extensions

A package you make for Procerion (a runtime adapter, compiler, device adapter,
bus driver or tool, with its device descriptions, libraries and help pages) is
yours, and you choose its licence, open or closed, free or paid. This holds
when the package:

- talks to Studio or the runtime only through the plugin API or the bus driver
  contract, as its own process (JSON-RPC over stdio, or the driver's JSON lines
  and shared memory), and
- uses only the parts listed above under the MIT License, for example the crates
  `plc-runtime-client` (`crates/runtime`), `procerion-driver` (`crates/driver`)
  and `procerion-i18n`, and the example in `examples/adapters/example-device`.

Keep the MIT notice of what you copy from those parts. Code copied from the
rest of the repository, for example from the OpenPLC or Procerion adapters,
the bus drivers or Studio, stays under the Sustainable Use License, so read
those for understanding rather than as a template.

Do not present your package as coming from the Procerion project, and give it
a package ID of your own (for example `com.yourcompany.product`), not one
starting with `org.procerion`. Saying that it is "for Procerion" is fine.

## What the Sustainable Use License allows

- Using and changing Studio and the runtime for your own internal business
  purposes, or for non-commercial or personal use.
- Running the runtime on your own PLCs, in your own plant or lab.
- Passing the software on free of charge for non-commercial purposes, with
  the licence text and notices unchanged.

Selling the runtime or Studio as part of a product, shipping the runtime on
hardware you sell (OEM and embedded distribution), or offering it as a paid
service needs a separate commercial licence.

## Third-party components

External runtimes, compilers, libraries and packages keep their own licences.
The licence texts of every Rust crate Procerion is built from are in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md), made with cargo-about by
`node scripts/third-party-notices.mjs`; `deny.toml` lists the licences that are
accepted, and the CI checks them with cargo-deny.
STruC++ is GPL-3.0 with the STruC++ Runtime Library Exception 1.0. It is
downloaded from npm by `scripts/install-strucpp.ps1` (with a fixed SHA-256),
not stored in this repository and not put in Procerion's packages. A package
that includes it must also include its `COPYING` and `COPYING.RUNTIME` and the
way to get its source (the tag in https://github.com/Autonomy-Logic/STruCpp).

The exception lets a PLC program built with STruC++ be passed on under terms
of your choice when every tool that turns its code into machine code is
GPL-compatible. Procerion builds with STruC++, the MIT-licensed scripts and
build steps above, and Zig (Clang and libc++, under MIT and Apache-2.0 with
the LLVM exception), on Windows as well as for the PFC200, or g++ on Linux.
Autonomy Logic, who maintain STruC++, said in December 2026 that STruC++ is to
be treated like GCC: what it generates is not subject to the GPL, and whether a
particular compilation process and toolchain meet every licence involved is for
your own legal counsel to judge. Visual C++ is proprietary, so Procerion does
not depend on it: it is used only when `PROCERION_VCVARS` is set. Check with
your own counsel before you pass on a program built with it.

The OPC UA server `procerion-opcua` is built on async-opcua, under the Mozilla
Public License 2.0, a file-level copyleft: Procerion uses those files
unchanged, and their source is at https://github.com/FreeOpcUa/async-opcua
(version 0.19.0).

The Lucide icons
are under the ISC licence ([visu_lucide.LICENSE](crates/studio/src/visu_lucide.LICENSE)).
No OpenPLC runtime or vendor software is distributed with Studio, and vendor
headers are not copied: bindings to vendor libraries are written from public
documentation.

## Trademarks

Product, company and protocol names used in Procerion and its documentation,
among them WAGO, Beckhoff, Belimo, Phoenix Contact, PLCnext, Siemens, LOGO!,
Saia, Weidmüller, u-remote, CODESYS, OpenPLC, Modbus, PROFINET, EtherNet/IP,
BACnet and KNX, are trademarks or registered trademarks of their owners.
EtherCAT® is a registered trademark and patented technology, licensed by
Beckhoff Automation GmbH, Germany. Procerion is not affiliated with, endorsed
by or sponsored by any of them; the names only say which devices, protocols
and file formats Procerion works with.

Device support, the device catalog and the ST libraries for vendor modules
(for example `libraries/wago-*`, whose MP-Bus blocks speak the MP-Bus
protocol of Belimo actuators through a WAGO 750-643) are written from the
vendors' public manuals and from what the devices report. No vendor code,
headers, libraries or device description files (GSDML, ESI, EDS) are included;
Studio imports such files from the user's own copy.

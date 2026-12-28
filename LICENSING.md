# Licensing

Copyright (c) 2026 Roy Michelsen and the Procerion contributors (https://github.com/Procerion)

Procerion is open source. It is licensed under either of

- the MIT License ([LICENSE-MIT](LICENSE-MIT)), or
- the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)),

at your option (`MIT OR Apache-2.0`). This is the licence of Procerion Logic
Studio, the Procerion Runtime, the adapters, the bus drivers, the extensions, the
CNC parts and the crates and scripts they share.

What is meant to be copied into your own projects is under the MIT License alone:
the ST libraries (`libraries/`), the templates (`templates/`) and the examples
(`examples/`, `crates/help/content/examples/`).

Versions up to and including 0.999.364 were published with Studio, the runtime,
the extensions and CNC under the Sustainable Use License 1.0. The licence here
covers the source from version 0.999.365.

## What you may do

You may use, change and pass on Procerion, also in a commercial or closed
product and on hardware you sell, without asking and without paying. The licences
ask for one thing in return: **keep the copyright line and the licence text** in
every copy, in source and in binary form. For a product, that is usually a file
with the licences of its parts, or a page such as About → Licences. Keep the line
whole, with the name and the address:

> Copyright (c) 2026 Roy Michelsen and the Procerion contributors (https://github.com/Procerion)

If you use Procerion under the Apache License, pass on the text of
[NOTICE](NOTICE) as well, and mark the files you have changed.

## A request: mention Procerion

If you build a product on Procerion, we would be glad if you said so where your
users see it, for example "Based on Procerion (https://github.com/Procerion)" in
the About window or the manual. This is a request, not a condition of the licence.

## The name

The licences cover the code, not the name. Neither gives a right to use the name
Procerion as the name of something else:

- You may say truthfully that your product is "based on Procerion", "made with
  Procerion" or "for Procerion".
- A changed version that you pass on needs a name of its own, and must not look as
  if it comes from the Procerion project or is approved by it. Passing on an
  unchanged version under its own name is fine.
- The logo and the banner in `branding/` (and the icons made from them) stand for
  the project in the same way: use them to point to Procerion, and put your own in
  a changed version that you pass on (`scripts/brand-assets.mjs` makes the icons).
- Package IDs starting with `org.procerion` belong to the project. Use one of your
  own, for example `com.yourcompany.product`.

The runtime takes updates, and Studio its catalog of extensions, only when they are
signed with a key it trusts. A version of your own should have keys of its own
(`crates/procerion-runtime/update-keys.pub`).

## Your own work

Your PLC programs, projects, HMI designs and the files Studio makes from them are
yours, under the terms you choose. That includes the Structured Text Studio makes
from FBD, Ladder, SFC, alarms and recipes. The runtime's glue code and standard
function header (`crates/procerion-runtime/abi/`) are compiled into a program for
the Procerion Runtime; for a compiled program you need not add a notice for them.

A package you make for Procerion (a runtime adapter, compiler, device adapter, bus
driver or tool) is yours as well, and you choose its licence, open or closed, free
or paid. Keep the notice of what you copy from this repository.

## Contributions

Contributions come in under the same licences, without a separate agreement; see
[CONTRIBUTING.md](CONTRIBUTING.md).

## What is not here

A project server and access management for plants are planned as separate products
with licences of their own. They are not part of this repository.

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
GPL-compatible. Procerion builds with STruC++, its own scripts and build steps
(MIT or Apache-2.0, both compatible with GPL-3.0), and Zig (Clang and libc++,
under MIT and Apache-2.0 with the LLVM exception), on Windows as well as for the
PFC200, or g++ on Linux. Autonomy Logic, who maintain STruC++, said in December
2026 that STruC++ is to be treated like GCC: what it generates is not subject to
the GPL, and whether a particular compilation process and toolchain meet every
licence involved is for your own legal counsel to judge. Visual C++ is
proprietary, so Procerion does not depend on it: it is used only when
`PROCERION_VCVARS` is set. Check with your own counsel before you pass on a
program built with it.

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

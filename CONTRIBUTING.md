# Contributing

Thank you for wanting to contribute to Procerion.

## Licence of your contribution

Procerion is under the MIT License or the Apache License 2.0, at your option; the ST
libraries, templates and examples are under the MIT License alone (see
[LICENSING.md](LICENSING.md)). Unless you say otherwise, any contribution you submit
on purpose for inclusion in Procerion is licensed in the same way, without any other
terms or conditions. There is no agreement to sign, and you keep the copyright in
your contribution.

If you contribute as part of your work, make sure your employer allows it.

## Code you do not own

Only submit work you wrote yourself, unless it is clearly marked. If part of a
contribution comes from somebody else (another project, a vendor, a manual or a
generated source), say where it comes from and under which licence in the pull
request, and keep its copyright and licence notices. Code under GPL, vendor
headers, vendor libraries and text copied from vendor manuals are not accepted;
bindings to vendor libraries are written from public documentation.

## Before you submit

- Run the checks the CI runs (see [.github/workflows/ci.yml](.github/workflows/ci.yml)):
  `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`
  and `cargo test --manifest-path crates/studio/Cargo.toml`.
- New integrations need the model, firmware, sources, test date and repeatable
  tests before support is claimed.
- Do not put addresses, names or credentials from a real plant into code, tests
  or documentation.

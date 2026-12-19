# Contributing

Thank you for wanting to contribute to Procerion.

## The contributor licence agreement

Every contribution is made under the Harmony Individual Contributor License
Agreement 1.0 with Option Five, in [CLA.md](CLA.md). You keep the copyright in
your contribution. You give the project a licence to use it, and the project
may license it under other licences as well, including the commercial licences
described in [LICENSING.md](LICENSING.md). The project will always also make it
available under the licence the repository used when you contributed it.

To agree, write this in the pull request (or in the first message with your
contribution), with your name:

> I have read the Harmony Individual Contributor License Agreement in CLA.md
> and I agree to it for this and my later contributions to Procerion.
> Name: …

The date of that comment is the date you agree. You only need to do this once.

If you contribute as part of your work, your employer must approve the
agreement first (section 3 (c)). Ask in an issue if your employer wants to sign
an entity version instead.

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

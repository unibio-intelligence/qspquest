# QSPQuest modeling

Model compiler, simulation, sensitivity and fitting engine for QSPQuest.

Add `qspquest-modeling = "=0.4.0"` to your Cargo dependencies. This crate uses
[Diffsol](https://crates.io/crates/diffsol) 0.20.3 from crates.io.

QSPQuest's CLI, Python, R, WebAssembly and MCP builds pin the upstream Git
revision for that release and record it in `backend_version`. Builds that use
`qspquest-modeling` from crates.io report `crates-io:unlocked`. Both builds
use the QSPQuest callback budget to bound solver work.

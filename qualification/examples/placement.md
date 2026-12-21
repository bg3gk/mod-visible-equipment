# Editing a shield rule

Compare one Wasm package with five independent packages. Measure edits
to one shield rule, a shared dependency and all rules separately. The offline driver checks each
guest's response. Use the live check to verify the corresponding pose.

## Build and compare the guests

Compare one guest against five separately built guests with the same total
number of rules. Use a separate output directory per configuration and
record the same number of rounds. Pass the resulting JSONL files to the
reporter in matching pairs.

~~~text
cargo build --locked --offline --release --manifest-path qualification/Cargo.toml --target-dir target --example placement_report --example placement_scale
target/release/examples/placement_scale.exe NEW_DIRECTORY 100 mono 1
target/release/examples/placement_report.exe mono100.jsonl parts100.jsonl parts200.jsonl mono200.jsonl
~~~

For each cold edit, collect a separate JSONL run with an empty Cargo
target. Start with a single local, shared or broad edit. Include the
corresponding files in the report.
The toolchain, dependency sources and OS file cache remain available.
One measurement per cold case cannot establish a distribution.

## Check the same packages in a running world

Use one placement handler with a shield and two hand crossbows. Enable
layout and socket tracing in a test profile.
In a [developer session](https://github.com/bg3gk/gatekit/blob/main/crates/host/DEVELOPER.md#reload-in-the-running-profile)
subscribe with `:on fit obs`. Keep the connection's JSONL from the first
line. Stage the baseline, a local edit and the baseline again. Wait for
each committed revision and its shield and crossbow observations. For
each revision export a complete layout and the subsequent socket
readbacks to `CLEARANCE.json`. Keep separate transcripts per renderer.

~~~text
target/release/examples/placement_report.exe --live mono100.jsonl DEV.jsonl CLEARANCE.json
~~~

The [live check](placement_report/live.rs) matches each commit to one
shield reply and its offline response digest in the same world. Expect
local Z corrections of 0, 40 and 0 mm. Both timings start when Host queues
the reload of the compiled guest. One ends at the commit receipt, the other
at the matching fit. Neither identifies the first displayed frame. Keep the
offline and live timings separate to avoid counting loading work twice.

## What the clock includes

The [driver](placement_scale.rs) generates exactly 100 or 200 Rust files,
including entry points and a shared policy. Each owner selects a reachable
rule. Each round builds unchanged code, toggles one function, toggles a
shared function, changes every rule and restores the starting state.
The shield receives 0, 40, 0, 40 and 0 mm respectively. Other guests
must skip. Every owner and a separate slot are checked after the first
response. Cargo uses two jobs, incremental development builds, no debug
info and no optimization for the guests.

Save includes replacing each affected source file. Initial generation and
lockfile resolution occur before timing. Build includes Cargo startup.
Package covers changed folders and verification. Load includes staging
and Wasmi instantiation. Answer includes the first call and byte check.
The remaining checks include copying and comparing unchanged packages.
The [report](placement_report.rs) checks package identities, responses,
reuse and monotonic timestamps. Each column has its own median. Read
`First` as the elapsed time in milliseconds from the start of the save
through the first checked answer.

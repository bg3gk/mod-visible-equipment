# Building and testing Visible Equipment

Use Windows x64, the MSVC linker and the [pinned Rust release](rust-toolchain.toml).
Run [gatekit build](docs/distribution.md) to prepare the SDK, then run
these checks from the mod root. The workspace and the separate
[Weapon Position example](docs/api.md#building-and-exercising-the-guest)
share `target/` by default. Set `CARGO_TARGET_DIR` to an absolute directory
to isolate build outputs.

```text
cargo fmt -p visible-equipment -p ve-fit -p ve-placement -p ve-tools -- --check
cargo fmt --manifest-path examples/weapon-position/Cargo.toml -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
cargo test --lib --locked --features fx-trace
gatekit package
```

The optional [qualification suite](qualification/README.md) checks compiled guests, effects and live observations against a full GateKit source checkout.

The [inventory image test](tools/examples/inventory.rs) requires the
[empty Installed panel](tools/tests/fixtures/installed-empty.png) to
check for false positives. Keep the original image dimensions.

## Follow a weapon slot

Start with the [inventory controls](docs/ui.md). The [Noesis adapter](src/engine/ui/noesis.rs)
locates the slot in the current view. The [slot policy](src/ui/slots.rs)
checks the actor and selection before committing a choice. [Settings](src/settings.rs)
resolve the character override against the profile default.
Run `cargo test --locked --lib ui::slots` to exercise the choices without a game.

## Image checks and timing fixtures

Set `BG3_BIN` to the directory containing `bg3_dx11.exe` and `bg3.exe`.
The first command checks both executables without loading them. Run the
timing fixtures separately from game measurements.

~~~text
cargo test --locked --release --lib -- --ignored installed_profiles signatures_and_direct_calls
cargo test --locked --release --lib -- --ignored large_arena_probe --nocapture
cargo test --locked --release -p ve-fit -- --ignored --nocapture --test-threads=1
cargo test --locked --release --lib --features fx-trace -- --ignored measured_garment_reuse --nocapture
~~~

See [packaging](docs/distribution.md) for validation.

## Regression checklist

- Compare manually extracted and imported manifests, DLL hashes and every resource. Remove a required resource, add an extra executable, repeat a package ID and attempt an unsupported build. Each must fail before any affected client runs.
- With disposable profiles, check stock, GateKit and GateKit with VE, both renderers and cold and warm cache states. Test update, interrupted replacement, rollback and removal. Verify the original game and other packages remain unchanged.
- Exercise the four weapon slots in inventory and party view with and without ImpUI, Better Character and Party Panels and Better Inventory UI. Check duplicate controls, drag and drop, cancellation and party member changes. Repeat shields, belts, scroll effects, dialogue, movement, photo mode and clipping tests. Check all fifteen locales, held keys, split-screen ownership, controller navigation, focus return, menu close and stale clicks during load. Keep the actor, equipment and camera fixed for each comparison. Verify [model ownership](docs/architecture.md#checking-private-models-and-shared-shield-names), [socket transforms](docs/api.md), [item selection](docs/belt.md), [camera fades](docs/fade.md) and [Vulkan resource lifetime](docs/vulkan.md).
- Choose a manual mode that matches the default. Change the profile default, switch input devices, return to camp, rehire and load an earlier save. Verify the manual choice persists until explicitly set to Default. Restart both peers, reconnect and compare two campaigns and two profiles. Verify that each LSV carries only explicit actor overrides. Compare A, B and A again, transfer A alone to a different profile and confirm that inherited slots use its defaults. Verify that saving with Host and VE disabled preserves the record.
- Record the tested digest, build, renderer, observed result and limitations. A ZIP validation or unit test cannot verify a live game session.

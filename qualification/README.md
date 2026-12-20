# Visible Equipment qualification

Use a full GateKit source checkout at `.gatekit` for these optional tests.
Normal mod builds only need the SDK. Run from the mod root.

~~~text
cargo test --manifest-path qualification/Cargo.toml --locked --offline --all-targets
~~~

- `effects` checks the nine scroll halos in the package against the BG3 Data directory. Use the [belt fixture](fixtures/scroll-belt/manifest.toml) to exclude the two starter consumables. Check personal rules, wares and capacity. For each camera compare selected roots, models, effect serials and opacity. Confirm that reloading the original save retires the added models and effects.
- `campaigns SETTINGS.toml` prints the campaign IDs for the save comparison. Save stdout as UTF-8 in `campaigns.txt` beside the reference save.
- `belt_order` compares live belt records. See [placement](examples/placement.md) for the scale and recovery checks.
- `shield` stages native candidates under `GATEKIT_SHIELD_RESPONDER`. Run the ignored placement_scale tests individually with `GATEKIT_SHIELD_PROBE` or `GATEKIT_WASM_PACKAGE` set to the corresponding compiled fixtures.

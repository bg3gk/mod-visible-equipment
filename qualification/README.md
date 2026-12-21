# Visible Equipment qualification

Use a full GateKit source checkout at `.gatekit` for these optional tests.
Normal mod builds only need the SDK. Run from the mod root.

~~~text
cargo test --manifest-path qualification/Cargo.toml --locked --offline --all-targets
~~~

- `effects` checks the nine scroll halos in the package against the BG3 Data directory. Use the [belt fixture](fixtures/scroll-belt/gatekit.toml) to exclude the two starter consumables. Check resolved rules, wares and capacity. For each camera compare selected roots, models, effect serials and opacity. Confirm that reloading the original save retires the added models and effects.
- `belt_order` compares live belt records. See [placement](examples/placement.md) for the scale and recovery checks.
- `shield` stages native candidates under `GATEKIT_SHIELD_RESPONDER`. Run the ignored placement_scale tests individually with `GATEKIT_SHIELD_PROBE` or `GATEKIT_WASM_PACKAGE` set to the corresponding compiled fixtures.

## Check Profile and Save on one NPC

Use isolated copies, an `fx-trace` build of VE and a local developer
session with an authoritative world, Save support and an active roster.
Follow GateKit's developer channel guide under **Run a package experiment**.
Discover the native subscriber first.

~~~jsonl
{"op":"call","name":"run","args":["gwynerva/visible-equipment"]}
{"op":"results"}
~~~

Verify the session, package, revision, package generation and world.
For an action, call `run` with the entire returned target object and a
positive numeric selector. Correlate the ticket with `results`. Delivery
confirms only that the callback returned. Read `VE research` in VE's
`client.log` for acceptance. Do not repeat an edit on a lost response.
Discover a fresh target after each load.

| Selector | Owner operation |
|---|---|
| 1 | Report the Profile main melee mode, publication state and up to 64 UUIDs, party first. Each `VE target` line gives four selectors for that actor. |
| 2 | Set the Profile main melee mode to Visible. |
| 3 | Set the Profile main melee mode to Hidden. |
| `inspect` | Read the raw choices and effective modes for the exact listed UUID. |
| `a` | Replace that actor's choices with main ranged Visible and belt on. Other slots inherit. |
| `b` | Replace that actor's choices with main ranged Hidden and belt off. Other slots inherit. |
| `clear` | Remove that actor's overrides. |

Use only the selector numbers in the current listing. A new listing or
edit invalidates the previous numbers. An absent actor or expired world
rejects an edit. Select a stable NPC with a melee weapon, a ranged weapon
and at least one eligible belt item.

1. Set the first profile to Visible. Check selector 1 for
   `profile_published=true` and `save_loaded=true`. Record the UUID.
2. Equip set A, apply `a` and inspect the listing again. Expect
   `raw_ranged=Some(Visible)`, `raw_melee=None`, `belt=true` and
   `save_published=false`. Save A and check the confirmed publication.
3. Equip set B, apply `b` from a fresh listing and save B separately.
   Confirm publication. Load A, B and A again. Compare the same UUID,
   inventory, visible props, belt, raw choices and effective modes at every
   step. A callback or a log line cannot establish the rendered result.
4. In a second profile set the melee default to Hidden and confirm it.
   Transfer only A's LSV. Its ranged and belt choices follow A. The
   inherited melee slot now uses Hidden.
5. With Host active and VE disabled, load an isolated A and save to a
   different slot. Re-enable VE and compare the retained actor choices.
   Test the risk of saving without Host on a separate disposable copy.

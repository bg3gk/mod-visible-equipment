# Belt rules and automatic fitting

Visible Equipment shows up to four distinct items on a character's belt. It considers recently used items first, then visible slots on the automatically selected hotbar, then other eligible items in inventory order. It checks nested bags one level at a time. Marking an item as **Wares** excludes it. Marking a bag excludes its entire contents. Items with the same root template share one position. Drinking the last potion removes it from the belt.

VE keeps the selection with the inventory owner so the character preview and cinematic copy can reuse it. The temporary models exist only on the client. They never enter the inventory or the save. See [Visibility controls](ui.md) for belt visibility and input handling.

## Installing rules

Install the [owner](../gatekit.toml) and a data package in the same profile.
The [potion patch](../examples/belt/gatekit.toml) adds a Potion of Healing
rule, suppresses the Revivify glow and removes one grenade classification.
The [halo patch](../examples/halo/gatekit.toml) selects Evocation for the
same scroll. Use the two patches together to compare the order and a
player selection for the effect field. The scroll qualification fixture
creates its own healing potion rule. Run it separately from the potion patch.

## Writing a rule

The owner declares `gwynerva/visible-equipment/belt` and supplies the
[default rules](../BeltRules/rules.toml). Each record ID is a lowercase
root template UUID. The stat's `RootTemplate` can come from a parent via
`using`. A local instance UUID identifies a particular object in one save.

Copy the sample project, set a unique package ID, retain the dependency and
schema digest, and edit the operations. Run `gatekit package` in the project.
A data patch needs no DLL. For example, to exclude a type of bomb with no
existing record, include this contribution in `gatekit.toml`.

```toml
[[content.operations]]
ordinal = 1
record = { schema = "gwynerva/visible-equipment/belt", id = "278271f9-3fbc-4cf7-a5dc-b36527f521b2" }
action = { action = "create", value = { show = false } }
```

### Supported fields

| Field | Meaning |
|---|---|
| `kind` | A classification such as `Book`, `Gem`, `Coin`, `Consumable`, `Potion`, `Grenade`, `Poison` or `Scroll`. |
| `stat` | Apply the classification only when the stat name matches. Otherwise use automatic classification. |
| `instance` | Require a matching instance UUID for this classification, including when visibility is forced. |
| `show` | False excludes the template. True bypasses the usual weight and type filters. Delete the field for automatic eligibility. |
| `rotation` | Three finite numbers in local XYZ order, in degrees. Reset to [0, 0, 0]. |
| `scale` | Multiply the automatic size by a number from 0.05 to 10. Reset to 1. |
| `effect` | Use `auto` for school-based selection or `none` to suppress the glow. |

### How rules combine

GateKit resolves operations in content order. On an existing record,
`set` targets a field path. Omission leaves other fields intact.
`delete` with a path removes that field. Without a path it removes the
record, so automatic selection applies. Use `create` to restore a deleted
record. A matching player decision overrides the field order.

### Effect names

The [built-in names](../src/equipment/inventory.rs) are case-sensitive. Use `Abjuration`, `Conjuration`, `Divination`, `Enchantment`, `Evocation`, `Illusion`, `Necromancy`, `Transmutation` or `Revivify`. For example, `"Abjuration"` selects `VE_ScrollHalo_Abjuration`. Automatic selection follows the spell school for scrolls and uses a dedicated effect for the Scroll of Revivify. Other items have no automatic glow.

Custom resource names must contain 1–192 ASCII letters, digits, periods, hyphens or underscores. The game or an installed mod must register the resource. If VE cannot start the requested effect, the item model can still appear. See [Belt glow during camera cuts](fade.md) for the visibility checks.

### Troubleshooting

Check the package dependency, the owner's schema digest and the selected
operations. VE validates the entire resolved group before replacing it.
An invalid selector or value leaves the previously accepted group active.
Compare the resource generation in `client.log` with inventory and belt
observations to confirm the change on a character.

### Checking the active belt

In the same log, follow `Belt state` for one world generation, actor, inventory owner and view. A model can arrive several updates after the other models in the same selection. Compare the ordered `roots` after loading and account for changes to the selection. The hexadecimal `sources` are the selected inventory items. The hexadecimal `handles` identify temporary client props. The decimal `serials` identify individual registrations within a world. A replacement can retain the same root template and receive a new serial. Zero means that the corresponding identifier is unavailable.

With `fx-trace`, the first 128 `Belt model` records per process identify each newly published child before placement. `item` is the root template, `source` is the inventory handle, `type` is the selected category and `key` names the requested effect or `-`. `model` and `skeleton` are opaque placement tokens. Join the record to `FX pose` using world, actor, slot, serial and `model_generation`. A logged request alone cannot establish that the effect started.

In a diagnostic build with `fx-trace`, an `Inventory` line records changes to the owner's publication state. `rows` counts distinct items, `bags` counts items with a primary container and `hotbar` counts eligible item slots on the selected panel. `complete` covers the inventory walk and item metadata. `wares` indicates that the Wares query completed or no query was needed. An individual item may have no view model. `marked` counts retained Wares marks, including those on bags. Compare these transitions with `Belt state` for the same world and owner. A replacement can leave the counts unchanged.

The four digits in each mask run from the first slot on the left to the fourth on the right.

| Field | Evidence |
|---|---|
| `selected` | The belt retains an item for this slot. A missing root appears as `-`. |
| `resource` | The child visual supplied a resource during preparation. Mesh refinement can still be pending. |
| `placed` | The placement call confirmed a child in the expected scene with a valid scene index. `props` counts these placements. |
| `requested_fx` | The selection names an effect for this item. |
| `playing` | The effect component and its visual accepted an update. Pending creation, loading and loss keep the bit clear. |

The masks describe client state. Check [camera opacity](fade.md) and captured frames to establish visibility. The periodic `belt_fits` counter includes repeated measurements. Use it to check whether fitting has settled.

Regular builds record changes for party members and their views. The `fx-trace` build includes other actors. The [state reporter](../src/equipment/belt/report.rs) reserves at most 32 KiB per equipment state within the existing client log limit. A budget message marks the end of this coverage. A log that starts after loading or ends during a transition can leave the final selection unknown.

### Checking removal

Record the world, actor and serial before changing the belt. Hide the belt, consume the last item or close a preview. Keep the same world loaded and follow the matching `Belt retired` records in `client.log`. Slots in these records start at zero. A prop and its effect share a registration. Each has its own handle.

- `submitted=true` means VE issued a destruction command. A later `status=Gone` confirms that the original ECS generation expired or a valid lookup established that its component disappeared. The game can also remove an object before VE issues a command.
- `status=Replaced` means ownership or identity no longer matched. VE leaves the replacement alone. This result does not prove that the game released the original allocation.
- `Belt lifetime` reports cumulative counts for the world as prop/effect pairs. `pending` counts retirements awaiting action or confirmation. An unreadable ECS directory keeps the retirement pending. Check the next changed snapshot after the last matching record.

A missing template or effect manager postpones construction. An accepted launch waits for publication. If the engine returns no usable handle after a launch, the outcome remains unknown and VE reserves that actor's slot and source for this world. Replacing the owner or rig cannot bypass a pending retirement. An emitter that disappears before playback consumes one of four launch attempts. Confirmed playback restores this allowance. A replacement waits for the previous lease to finish.

The [provider](../src/engine/belt.rs) logs changes and limits these two record types to a combined 32 KiB per world, separate from the state report. A world change or a log limit can interrupt verification. ECS observations alone cannot establish GPU memory reclamation or pixel visibility.

## How VE selects and fits models

### Inventory and identity

The [classifier](../src/equipment/rules.rs) normally accepts items of
0–2,000 g by inherited potion, poison, grenade or scroll stats, or a
matching use type. `show = true` bypasses those filters without reserving
a slot. Eligibility still requires valid identifiers and stats, a confirmed
owner, an available item, a compatible body and a suitable scene. Wares,
[story instance restrictions](../BeltRules/rules.toml) and
exclusions such as the empty Iron Flask still apply.

The [inventory provider](../src/engine/inventory.rs) reads ancestry and
spell prototypes on the equipment thread after the active world's equipment
pass. A rejected visit preserves the previous owner, pending Wares read
and subscriptions. VE keeps owned data and makes no server requests.

Container, hotbar and Wares changes or confirmed use refresh the snapshot.
VE walks up to 512 containers and 16,384 items breadth first. Cycles,
duplicate edges, missing containers and exceeded limits leave the walk
incomplete. VE can show undisputed entries. Ambiguous item, slot or bag
ownership excludes the disputed branch, so duplicates cannot bypass Wares.

An absent inventory-owner component means a leaf. An unreadable component
or pending primary inventory leaves the branch unresolved. Unstacked items
can qualify. Empty stacks cannot. An unreadable stack establishes neither
availability nor depletion. Publication of missing components, handles,
stacks, containers or identifiers refreshes selection. A busy UI defers
the Wares read without repeating the walk.

Each owner has a separate deck. Local screens share the last unambiguous
keyboard or controller layout selected by the visible HUD. Other player
characters use their replicated keyboard row. NPCs skip the hotbar.

The [selection policy](../src/equipment/inventory.rs) preserves use history
and Wares marks during incomplete replication. Handle reuse cannot transfer
marks to another instance. If an owner UUID disappears, VE separates
provisional selection from history until the same UUID returns in that
world. A spell counts for its owner at cast start. Pending casts keep
observations active. Otherwise, leaving every view drops idle subscriptions
but retains history, marks and pending Wares candidates for revalidation.

### Attachment lifetime

Camera selection retains actor identity and camera bits. VE resolves the
actor before reading the parent pose and after attachment. The model, rig
and bone table must match before reading the light channel. A detached
actor cannot supply an emitter pose.

A hidden Timeline copy can prepare props only while attached with weapon
display enabled and no preview mask. Preparation stops previous effects.
Each pass rechecks the world, owner, displayed model and rig. Missing cast
or directory data withdraws presentation. The original actor can keep
its belt on returning to the world after attachment verification.

The [provider](../src/engine/belt.rs) binds props to the world, actor,
inventory owner, model, rig, scene, source item and slot. Replacing a child
discards its fit, mesh measurements, swing and halo. VE releases the old
borrow before stopping the effect, then rechecks registration, owner rig
and child. A changed candidate receives no generation. One stable sample
supplies bounds, mesh and generation.

A publication gap ends that generation even if the same identifiers return.
Late mesh results and placement targets expire with it. A new registration
opens a fresh fitting window. Delayed publication alone cannot expire an
accepted prop. Confirmed loss, replacement or a change of view or selection
withdraws it.

### Body and clothing clearance

The [body check](../src/equipment/profiles.rs) uses the character's current skeleton and visible model. [natural_forms.csv](../assets/profiles/natural_forms.csv) lists known exclusions. [Rig profiles](../fit/src/profiles.rs) also exclude incompatible families such as driders and Steel Watchers. For shared skeletons the model UUID can determine eligibility. A compatible body needs a pelvis or root, a spine, paired hip landmarks and paired shoulder landmarks. Unknown skeletons receive additional checks for hip spacing, shoulder height and orientation. The game handles incompatible forms. A transformation can therefore change the result for the same character.

VE embeds the [calibration profiles](../assets/profiles) in the DLL. Distances are in metres, angles in degrees and quaternions in XYZW order. Calibration requires the skeleton, attachment name and index to match. [Weapon placement](../src/equipment/models.rs) accounts for occupied sides, shields, long blades, staves and crossbow proportions. [Belt placement](../src/equipment/belt.rs) uses hip and spine positions, item dimensions, surface area when available, clothing profiles and local support points. The [fitting solver](../fit/src/belt.rs) applies [API corrections](api.md) before checking clothing clearance.

A changed equipment set gets an **initial 300 ms fitting window per character**, shared by weapons and belt. VE places the items using landmarks and bounds while the renderer supplies the meshes. It [samples vertices](../fit/src/lib.rs) on the clothing-facing side of each item in a 5 × 5 grid and measures distances to clothing triangles through a [bounding volume hierarchy](../fit/src/contact.rs). The solver checks the area around a potential attachment and tries nearby angles if only a tip touches the garment. A manual rotation keeps its chosen angle.

VE [opens up to three recovery windows](../src/equipment/mod.rs) on new evidence from the geometry provider or restoration of shared editing authority. Time alone cannot trigger another fit. An uncertain contact or a large discrepancy with the initial estimate permits a second measurement of animated clothing after the first mesh arrives. VE keeps the previous mesh while a replacement is pending. Each window has a [300 ms budget](../src/equipment/fit.rs), including 3 ms reserved for applying the pose. A late GPU transfer cannot extend it. A graphics driver or another mod's callback may take longer.

In a [diagnostic build](distribution.md#diagnostic-builds), `Garment readback` identifies armour parts requested for a contact check. For an unavailable part it reports the first rejection on the primary level of detail, or a missing primary layer, invalid transform or size limit. `NoSimulation` means no simulated stream was available for that part. A positive source count indicates eligible inputs. Confirmation of a surface still requires a completed transfer, a valid mesh and a measured contact. `quality=Estimate` with `hits=0` describes landmark placement only.

The rendered garment can be offset from the skeleton in a particular pose. VE checks the front, back and both sides of the waist at three heights. If at least two cross sections agree, VE aligns the measured surface to the line from the pelvis to the lower spine. It preserves the garment's measured thickness. A single plate cannot establish an offset. Additional checks look for a continuous layer of clothing behind a passing arm or sleeve.

Each attachment follows its own area of the waist. VE estimates the contribution of the nearer hip and the lower spine from the contact area. When two captures of the same garment show consistent movement, VE refines those weights by tracking the same point on a triangle. Turning off motion disables item swing and preserves this local attachment. Shield intersections have a separate check. Sampling cannot guarantee clearance between samples, on coarse custom models or during every phase of cloth deformation. For an individual template, start with a small scale or rotation adjustment in TOML.

## Reproducing the checks

Use the [build and test guide](../DEV.md). The
[matrix tests](../src/equipment/matrix.rs) cover placement, attachment
identity, rotations and [cinematic roles](../src/equipment/fixtures/roles.csv).
The [belt tests](../src/equipment/belt.rs) use synthetic clothing and
moving joints. The [architecture test](../tests/architecture.rs) checks
that application modules keep native memory access inside the provider.

## Check selection and retirement in the game

Use an isolated copy of a save with the [trace build](distribution.md#diagnostic-builds).
For a four-scroll loadout, use selector 1 of the
[scroll check](fade.md#comparing-all-nine-scroll-effects). Confirm ownership
of Revivify, Fireball, Ray of Sickness and Feather Fall. Keep one instance of
each, with no other eligible items. Do not save.

Compare the world actor and inventory preview separately. Require complete
inventory and Wares observations. Match the owner, ordered roots and source
instances in both views. Each view requires its own props and emitters.
Check the [retirement records](#checking-removal) before treating a
disappearance as confirmed.

### Hotbar priority

Start without recent use of the test items. Choose an empty visible keyboard
hotbar slot ahead of an existing eligible scroll and drag Feather Fall onto
it. Check the tooltip. Require the new hotbar order in both views, with all
four source instances unchanged and all four effects playing. Remove the
shortcut, restore the hotbar lock and verify the original order. A repeated
shortcut to the same template must not consume a second belt slot.

### Wares, nested bags and ownership

Mark Fireball as Wares. It must leave the belt while remaining in the
inventory. Remove the mark and verify its return. Track displaced scrolls
by source and registration, since a moved item can require a new prop.

With two compatible characters, place an eligible item inside a nested bag.
Mark the outer bag as Wares. Neither a hotbar shortcut nor recent use should
expose the item. Remove the mark, verify the branch is available again and
transfer the item to the second character. Check both inventories and
displayed actors. The old owner must release the item, and the new owner
must rank it using their own history and hotbar. A pending Wares lookup
or incomplete container walk leaves this comparison inconclusive.

### Depletion and replacement

Use the last Feather Fall scroll. Confirm the inventory change and the
retirement of the corresponding world prop and effect. Reopen the preview
and check that the root is absent. Close the preview and verify that only
the world registrations remain. Repeat with a stack of two consumables.
The first use should promote the remaining template, and the last should
remove it if no other instance is available. A newly acquired item of that
template must not inherit a depleted stack's priority.

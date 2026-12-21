# Visibility controls

In the inventory (**I**) or party view (**Tab**), hover over any of the four weapon slots. Left-click the square button in its upper-left corner and choose a visibility mode. A check mark identifies the current mode. The menu stays open as you move the pointer to an option. Press **Esc** or click outside the menu to leave the setting unchanged.

| Mode | When the item is visible |
|---|---|
| Default | Follow this slot’s profile setting |
| Always show | In both sets |
| Show with current set | Only while its set is active |
| Hide in dialogues | Outside dialogue and cinematic scenes |
| Always hide | Only when drawn |

The game controls items in hand. A scripted scene can hide equipment even with **Always show** selected.

On a controller, open the equipment options next to the set switch. Move to a row and press **A** to cycle through its modes. In split screen, each panel controls its own player's settings. Holding the button changes the mode only once. Release the button first if you just connected the controller.

## Installed mods

Open **Mod Manager → Installed** and scroll to the end of the list. Select **Visible Equipment** to open its details panel. **Native · Active** means the native client is loaded. The row stays available when no packages are installed. Selecting a regular package restores its controls.

The game retains its current package selection while VE shows its own details. On keyboard and mouse, the last package may still have a thin outline. Enabling or disabling all packages leaves VE running. To remove the client, close the game and follow the [uninstall instructions](../README.md). When an alternative interface lacks a compatible list or actions panel, the entry may be unavailable. **Shift+F11** works independently.

## Additional settings

Choose **Additional settings** below the five quick choices or in the controller options. **Shift+F11** requests the same native menu while a compatible inventory, HUD or Installed view is visible. The first row switches between character and general settings. Move the selection with the arrow keys or the D-pad. Activate it with **Enter** or **A**. Choose **Close** or press **B** to dismiss the menu.

On the character page select the name to open the roster. Switch between **Party** and **Other NPCs** and use the page counter to move forward. A dot marks a saved choice. Characters already configured remain available by UUID fragment when their names are unavailable. The picker checks world visuals, camera masks and fading before listing a new NPC. Verify visibility on each supported build before relying on it for spoiler protection.

The general page controls the profile belt, four weapon defaults and sway. The active input device determines hotbar priority automatically. Character settings independently override the belt and each slot. Choosing a specific mode keeps it even if it matches the current profile default. Returning all five controls to **Default** removes the record. Press a reset action twice to confirm its scope.

## Storage

GateKit stores the belt, motion and four general weapon defaults in the
selected **Profile**. Factory values come from the installed package.
Character overrides use **Save** and follow the exact LSV revision.
Loading an earlier save restores its choices. Copying only the LSV to
another profile preserves explicit choices. Inherited slots follow the
destination profile's defaults.

An edit remains temporary until Host confirms publication. Save after
editing a character. Guest edits remain temporary when Host cannot
establish authority. An unreadable or incompatible record prevents VE
from writing that scope. Resetting characters clears only the active
world's overrides. Other saved branches remain independent.

The package profile directory contains diagnostic logs. VE rotates
`client.log` into `previous.log` between records, with a 1 MiB limit per
file. Use the run ID and segment number to follow a session.

## Implementation

[Controls](../src/ui/controls.rs) and the [settings menu](../src/ui/controls/preferences.rs) use the game's Noesis context-menu scope. The [UI callback](../src/engine/ui/noesis.rs) resolves elements on the active thread. The [SDL adapter](../src/engine/ui/pad.rs) samples devices opened by the game. A [controller action](../src/ui/slots/gamepad.rs) requires one focused, visible control on the player's visible `CharacterPanel_c`. Its presentation includes the complete user ID, actor, world and preferences revision. The shared HUD layout selects [hotbar priority](belt.md) independently of panel focus.

An SDL press and a simultaneous Noesis toggle count once. Held buttons, chords and reconnections cannot supply additional SDL presses. A quiet or unavailable controller permits a distinct Noesis toggle. Such a toggle establishes a widget event only. Split-screen actions on different characters are checked against one revision before either edit. Two focused rows for one player, simultaneous changes to the same character slot and simultaneous requests for the single settings menu remain uncommitted.

With `fx-trace`, the first 48 `Slot input` records per local controller player and 48 for the keyboard layout identify focus changes, settings requests and quick choices. Player zero denotes the keyboard layout. A `widget` event can come from keyboard, mouse or controller interaction. The `sdl` and `sdl+widget` sources indicate an observed controller edge. Confirm physical or virtual hardware separately. On a commit, compare the reported slot, revision, raw preference and effective mode with the next visible state. `temporary=true` indicates that the change may be lost on exit.

[Quick choices](../src/ui/slots.rs) check the actor, world and settings revision before applying a change. [Menu state](../src/ui/preferences.rs) owns navigation, roster selection, reset confirmation and localized rows. The application ignores ambiguous clicks and closes a stale selection when the roster changes. The [test guide](../DEV.md) lists live checks still required on both renderers.

The UI callback consumes keyboard input for the visible settings page. It combines arrow presses before one Enter and skips empty rows. Another key after Enter in the same update, competing keyboard and gamepad actions or a concurrent click cancel the selection and any pending reset. A second reset press requires the confirmation page to have been published. A closed menu, a different owner or a load discards outstanding input.

With `fx-trace`, the first 96 `Settings state` changes report the cursor, scope, revision, character UUID when selected, raw character choices, effective modes, belt, motion and persistence. Slots use melee main, melee off, ranged main and ranged off order. A profile or roster page has no personal target. Check `open=true`, `status_match=true` and `rows_match=true` for Noesis readback after the change. This verifies the control values. Check a captured frame for rendering and a saved copy for durability.

## Translations

The [catalogs](../package/Locales) cover all fifteen game languages. GateKit resolves the language when launching the profile. Manager uses its own language for the same `mod.title` and `mod.description` displayed on the in-game card. Restart BG3 after changing the game language.

Use the [English catalog](../package/Locales/en.json) as the contract for keys and named parameters. Keep `{slot}`, `{origin}` and `{value}` in the inherited weapon label. Their order can vary by language. Supply plain text. The client escapes XML when building Noesis controls.

For a partial translation, create a GateKit package with `[resources]` and `locales = "Locales"`. Place it after Visible Equipment in the profile. For example, `Locales/ru.json` can replace only the belt caption.

```json
{
  "overrides": {
    "gwynerva/visible-equipment": {
      "belt": { "title": "Снаряжение на поясе" }
    }
  }
}
```

After opening settings, inspect `client.log` in the [mod settings folder](#storage). The open event records the game language, status and tabs read back from the native controls. Check the rendered text separately for missing glyphs and wrapping.

In automatic input mode, pressing Shift+F11 can replace the controller HUD with the keyboard HUD. VE waits for a visible parent grid. An unopened request on the single-player controller HUD can follow the transition within the same world. A visible menu, character edits and split-screen input stay bound to their original owner.

## Inspect visible pages

Launch with `--develop` and connect `gatekit-dev PROFILE` to the same profile.
Send one JSON request per line. Request one observation and keep the exact
string in `result.sample`.

```json
{"op":"call","name":"ui","args":[{"op":"sample","player":"shared"}]}
```

Inspect the surfaces published for that sample.

```json
{"op":"call","name":"ui","args":[{"op":"surfaces","player":"shared"}]}
```

In the `result` array, find the row with both `surface` and `provider` equal
to `gwynerva/visible-equipment`. Require the matching `sample` and
`available=true`. Substitute its `stamp` below to read `result.nodes`.
An error, missing row or changed sample leaves the page list unconfirmed.

```json
{"op":"call","name":"ui","args":[{"op":"list","player":"shared","surface":"gwynerva/visible-equipment","stamp":"<stamp from surfaces>"}]}
```

The provider copies names of visible direct `FrameworkElement` children of
`ContentRoot` during its existing traversal under the engine's UI lock.
Two pages can have the same name. The provider matches only consecutive
complete observations by a local digest of the element address, parent ID
and name. It sends opaque serials that survive sibling insertion and
reordering. A changed root, a missing page or a failed sample breaks the
match. Address reuse between observations can be indistinguishable from a
continuing element. These IDs never authorize an action.
Never infer local player ownership, active input mode or
successful interaction from those names. A missing root or incomplete
collection reports `available=false`. The service publishes no UI pointers,
localized captions or user input. Ordinary sessions skip sampling.

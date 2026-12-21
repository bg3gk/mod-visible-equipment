# Visible Equipment - Weapons, Shields and Belt Items

An official mod for the [GateKit ecosystem](https://github.com/bg3gk/gatekit). Use GateKit Manager 0.1.0-alpha.2 for Windows x64.

Draw your sword and keep your bow in sight. Carry your shield on your back and hang potions and scrolls from your belt. With Visible Equipment for Baldur’s Gate 3, you decide what shows on each party member right from the inventory.

![Inventory and belt items in the Act 1 Magic Mirror](package/banner.webp)

**1.0.0-alpha.2 · Windows x64 · [GateKit](https://github.com/bg3gk/gatekit) API 2 · Steam build 27290467 · DX11 and Vulkan**

## What you see

- **Weapons and shields.** Show both weapon sets at once or keep only the active set visible. The mod adjusts weapon placement around your shield to reduce clipping.
- **A belt that changes as you play.** Up to four items move with your character. Recently used items take priority. Drink your last healing potion and the bottle disappears.
- **A choice for every slot.** Keep a companion’s bow visible on the road and hide it during dialogue. Set each of the four weapon slots independently in the inventory (**I**) or party view (**Tab**).

These changes are cosmetic. Character preferences travel with the save. The mod leaves equipment and combat stats unchanged.

## Install

**Back up your profile and saves first.** Data from earlier draft builds is incompatible with this alpha. Use a separate profile and copies of your saves for testing.

1. Close the game in the target profile. Use the [player build](docs/distribution.md) of `Gwynerva_VisibleEquipment-1.0.0-alpha.2.gkm`.
2. Select your profile in GateKit Manager. Open **Mods → Install**, choose a GateKit package and select the GKM. You can also place the file in the selected profile under `Mods`.
3. Enable Visible Equipment in the selected profile. Choose DX11 or Vulkan and press **Play**.
4. In the inventory, open the control at a weapon slot. Choose **Default**, a specific mode or **Additional settings**. On a controller, use the equipment options near the weapon set selector. **Shift+F11** requests the same settings in a supported game view.

See [controls and data scopes](docs/ui.md), [belt rules](docs/belt.md) and the [placement API](docs/api.md). Each mode and the belt can inherit a profile default. General preferences belong to the profile. Explicit character choices belong to each save. Save the game to keep them. Loading a different revision restores its own choices. **Temporary** means the selection cannot currently be saved.

## Update or remove

Close the game using that profile. In **Mods**, check the replacement package for compatibility, then install the complete update. Keep the previous GKM to restore that version. To stop using the mod, clear its checkbox or remove the managed package. Your profile's saves, personal rules and preferences are separate from the installed package.

## Development

The mod uses GateKit’s equipment events, profile storage and localization. See the [build and test guide](DEV.md), [package contract](docs/distribution.md) and [architecture](docs/architecture.md).

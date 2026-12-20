use std::{fs, path::Path};

#[test]
fn player_manifest_matches_the_workspace_and_assets() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let manifest = fs::read_to_string(root.join("package/manifest.toml"))
        .unwrap()
        .parse::<toml::Table>()
        .unwrap();
    for (field, expected) in [
        ("id", "gwynerva/visible-equipment"),
        ("author", "Gwynerva"),
        ("entry", "Gwynerva_VisibleEquipment.dll"),
        ("version", env!("CARGO_PKG_VERSION")),
    ] {
        assert_eq!(manifest[field].as_str(), Some(expected));
    }
    for (field, folder) in [
        ("effects", "Effects"),
        ("belt_rules", "BeltRules"),
        ("defaults", "Defaults"),
        ("locales", "Locales"),
    ] {
        assert_eq!(manifest["resources"][field].as_str(), Some(folder));
    }
}

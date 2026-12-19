//! Keep native access inside the provider, including in new policy modules.
use std::{fs, path::Path};

fn code(source: &str) -> String {
    source
        .lines()
        .map(|line| line.split("//").next().unwrap())
        .flat_map(str::split_whitespace)
        .collect()
}

fn inspect(path: &Path) {
    if path.is_dir() {
        if path != Path::new("src/engine") {
            for entry in fs::read_dir(path).unwrap() {
                inspect(&entry.unwrap().path());
            }
        }
        return;
    }
    if path.extension().is_none_or(|ext| ext != "rs") {
        return;
    }
    let source = fs::read_to_string(path).unwrap();
    let body = code(&source);
    let reject = |patterns: &str| {
        for pattern in patterns.split_whitespace() {
            assert!(
                !body.contains(pattern),
                "{} uses {pattern} outside the provider",
                path.display()
            );
        }
    };
    reject(
        r#"windows_sys:: windows:: extern"C" extern"system" allow(unsafe_code) unsafe{
        transmute engine::* .component::< field::< .socket_mut( .equipment_data(
        .mark_changed( .collect_visibility_queue( .read_unaligned( .write_unaligned(
        .bones.add( .methods.add( watch("ecl:: world:usize system:usize resources:usize"#,
    );
    if path.starts_with("src/equipment")
        || path.starts_with("src/occlusion")
        || path.ends_with("occlusion.rs")
    {
        reject(
            "&Visual &Rig as*mut as*const .rig_key( .displayed( .lit_prop( .skeleton(
            .local_box bone_world( bone_pose( inventory::template w.ptr w.get( DrawPart
            model:usize visual:usize rig:usize resource:usize",
        );
    }
    if path.starts_with("src/settings")
        || path.starts_with("src/ui")
        || path.ends_with("settings.rs")
        || path.ends_with("profile.rs")
    {
        reject("AsRawHandle sdk::Event as*const as*mut FILE_FLAG_");
    }
}

#[test]
fn application_does_not_bind_game_memory() {
    assert!(code(include_str!("../src/lib.rs")).contains("#![deny(unsafe_code)]"));
    inspect(Path::new("src"));
}

#[test]
fn queued_computations_exclude_native_inputs_and_outputs() {
    const SCENE: &str = include_str!("../src/engine/render/clip/scene.rs");
    const FRAGMENTS: &str = include_str!("../src/engine/render/clip/fragments.rs");
    const GEOMETRY: &str = include_str!("../src/engine/render/geometry/mod.rs");
    for (source, types) in [
        (SCENE, &["Shield", "Task", "Work", "Cut"][..]),
        (FRAGMENTS, &["Layout", "Vertices"][..]),
        (GEOMETRY, &["Layout", "Decoded", "Batch"][..]),
    ] {
        for name in types {
            let body = source
                .split_once(&format!("struct {name} {{"))
                .unwrap()
                .1
                .split_once('}')
                .unwrap()
                .0;
            let body = code(body);
            for binding in [
                "*mut",
                "*const",
                "World",
                "Visual",
                "DrawPart",
                "Identity",
                "Recipient",
                "Plan",
                "Fragments",
                "ID3D",
                "VkBuffer",
                "drawable:",
                "vertex:usize",
                "index:usize",
                "model:usize",
            ] {
                assert!(!body.contains(binding), "worker {name} contains {binding}");
            }
        }
    }
}

#[test]
fn rendering_a_native_menu_cannot_apply_or_reset_a_preference() {
    for source in [
        include_str!("../src/engine/ui/noesis.rs"),
        include_str!("../src/engine/ui/noesis/preferences.rs"),
    ] {
        let code = code(source);
        for write in [
            ".edit_actor(",
            ".reset_all(",
            ".reset_defaults(",
            ".reset_campaign(",
            ".settings.modes[",
            ".settings.belt=",
        ] {
            assert!(!code.contains(write), "Move policy {write} to ui");
        }
    }
    for source in [
        include_str!("../src/ui/slots.rs"),
        include_str!("../src/ui/preferences.rs"),
    ] {
        for native in ["engine::", "Element", "*const ", "*mut "] {
            assert!(
                !source.contains(native),
                "Native dependency {native} in preference logic"
            );
        }
    }
}

//! Check local scroll halos against the verified stock material.
use gatekit_game::content::{Archive, lsf};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{env, io, path::Path};

type Fields = std::collections::BTreeMap<String, String>;

fn digest(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}

fn need<'a>(fields: &'a Fields, key: &str) -> io::Result<&'a str> {
    fields
        .get(key)
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| io::Error::other(format!("Missing {key}")))
}
fn require(check: bool, error: &str) -> io::Result<()> {
    if check {
        Ok(())
    } else {
        Err(io::Error::other(error.to_owned()))
    }
}

use std::{fs::File, io::Read};

const MATERIALS: &str = "7ba8492a0c8ae180b61ce3941895bc68515cc3c266f0c377f8a8d15dc824892d";
const EFFECT_BANK: &str =
    "Public/Shared/Content/Assets/Effects/Effects/[PAK]_VE_ScrollHalo/_merged.lsf";
const MATERIAL_BANK: &str =
    "Public/Shared/Content/Assets/Effects/Materials/[PAK]_VE_ScrollHalo/_merged.lsf";
const MATERIAL: &str = "Public/Shared/Assets/Materials/Effects/ParticleSystem/VFX_ParticleSystem_AlphaBlend_Unlit_Emissive_TwoSided_Default_01.lsf";

pub struct Assets {
    effects: Vec<lsf::Node>,
    material: String,
    effect_root: std::path::PathBuf,
    pub stock: Fields,
    pub package: Fields,
}

fn read(root: &Path, path: &str, files: &mut Fields) -> io::Result<Vec<lsf::Node>> {
    let mut data = Vec::new();
    let file = File::open(root.join(path))?;
    file.take((1 << 20) + 1).read_to_end(&mut data)?;
    require(data.len() <= 1 << 20, "Oversized VE effect")?;
    files.insert(path.into(), digest(&data));
    lsf::decode(&data)
}

fn resource<'a>(
    nodes: &'a [lsf::Node],
    key: &str,
    expected: &str,
) -> io::Result<(usize, &'a Fields)> {
    let mut matches = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.name == "Resource" && n.attrs.get(key).is_some_and(|v| v == expected));
    let (i, node) = matches
        .next()
        .ok_or_else(|| io::Error::other(format!("Missing resource {expected}")))?;
    require(matches.next().is_none(), "Duplicate resource")?;
    Ok((i, &node.attrs))
}

fn material_link(nodes: &[lsf::Node], effect: Option<usize>, material: &str) -> io::Result<()> {
    let mut links = nodes.iter().filter(|n| {
        n.name == "DependentResource"
            && n.parent
                .and_then(|p| nodes.get(p))
                .is_some_and(|p| p.name == "Dependencies" && p.parent == effect)
    });
    let link = links
        .next()
        .ok_or_else(|| io::Error::other("Missing material dependency"))?;
    require(
        links.next().is_none() && need(&link.attrs, "Object")? == material,
        "Wrong material dependency",
    )
}

impl Assets {
    pub fn open(data: &Path, ve: &Path) -> io::Result<Self> {
        let mut stock = Fields::new();
        let mut package = Fields::new();
        let effect_root = ve.join("Effects");
        let effects = read(&effect_root, EFFECT_BANK, &mut package)?;
        let materials = read(&effect_root, MATERIAL_BANK, &mut package)?;
        let (_, local) = resource(&materials, "Name", "VE_Scroll_LocalHalo_Material")?;
        let material = need(local, "ID")?.to_owned();
        require(
            need(local, "SourceFile")? == MATERIAL,
            "Wrong VE source material",
        )?;
        let mut materials = Archive::verified_stock_index(&data.join("Materials.pak"), MATERIALS)?;
        let bytes = materials.read(MATERIAL)?;
        require(
            bytes.starts_with(b"LSOF"),
            "Expected a stock material resource",
        )?;
        stock.insert(MATERIAL.into(), digest(&bytes));
        Ok(Self {
            effects,
            material,
            effect_root,
            stock,
            package,
        })
    }

    pub fn effect(&mut self, school: &str) -> io::Result<Value> {
        let name = format!("VE_ScrollHalo_{school}");
        let (owner, fields) = resource(&self.effects, "Name", &name)?;
        let path = format!("Public/Gwynerva_VisibleEquipment/Assets/Effects/{name}.lsfx");
        let id = need(fields, "ID")?;
        require(
            need(fields, "SourceFile")? == path
                && need(fields, "EffectName")? == name
                && need(fields, "Looping")? == "1",
            "Wrong VE effect registration",
        )?;
        require(
            resource(&self.effects, "ID", id)?.0 == owner,
            "Mismatched VE effect",
        )?;
        material_link(&self.effects, Some(owner), &self.material)?;
        let file = read(&self.effect_root, &path, &mut self.package)?;
        material_link(&file, None, &self.material)?;
        Ok(json!({"name":name,"id":id,"path":path,"material":self.material,"base":MATERIAL}))
    }
}
fn main() -> io::Result<()> {
    let data = env::args_os()
        .nth(1)
        .ok_or_else(|| io::Error::other("Expected BG3 Data"))?;
    let mut assets = Assets::open(
        Path::new(&data),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../package"),
    )?;
    let mut effects = std::collections::BTreeMap::new();
    for school in [
        "Abjuration",
        "Conjuration",
        "Divination",
        "Enchantment",
        "Evocation",
        "Illusion",
        "Necromancy",
        "Transmutation",
        "Revivify",
    ] {
        effects.insert(school, assets.effect(school)?);
    }
    require(
        assets
            .package
            .values()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == 11,
        "Expected distinct VE effect and registration files",
    )?;
    println!(
        "{}",
        json!({"stock_sha256":assets.stock,"ve_sha256":assets.package,"effects":effects})
    );
    Ok(())
}

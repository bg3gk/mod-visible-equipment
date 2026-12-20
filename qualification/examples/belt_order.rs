//! Compare published inventory and belt order and mark the snapshot in the inspector.
use gatekit_game::inspector::{Channel, Client, connect};
use gatekit_session::{hold_route, validate_private_handle};
use serde_json::{Value, json};
use std::{env, fs::File, io::Read, os::windows::fs::OpenOptionsExt};
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn field<'a>(line: &'a str, name: &str) -> Result<&'a str> {
    line.split_ascii_whitespace()
        .find_map(|s| s.strip_prefix(name))
        .ok_or_else(|| format!("Missing {name}").into())
}

fn sources(line: &str) -> Result<[u64; 4]> {
    let (_, tail) = line.split_once(" sources=[").ok_or("Missing sources")?;
    let (list, _) = tail.split_once(']').ok_or("Incomplete sources")?;
    let mut slots = [0; 4];
    let mut values = list.split(',');
    for slot in &mut slots {
        let item = values.next().ok_or("Too few slots")?;
        *slot = u64::from_str_radix(item.trim(), 16)?;
    }
    if values.next().is_some() || (0..4).any(|i| slots[i] == 0 || slots[..i].contains(&slots[i])) {
        return Err("Expected four distinct items".into());
    }
    Ok(slots)
}

fn compare(text: &str, world: u64) -> Result<Value> {
    let mut views = [None; 2];
    let mut inventory = None;
    for line in text.lines() {
        if line.contains("Belt state log budget reached") {
            return Err("Incomplete belt trace".into());
        }
        let belt = line.contains(" Belt state ");
        if !belt && !line.contains(" Inventory world=") {
            continue;
        }
        if field(line, "world=")?.parse::<u64>()? != world {
            views = [None; 2];
            inventory = None;
        } else if belt {
            match field(line, "view=")? {
                "World" => views[0] = Some(line),
                "Inventory" => views[1] = Some(line),
                _ => {}
            }
        } else {
            inventory = Some(line);
        }
    }
    let [Some(actor), Some(preview)] = views else {
        return Err("Both views are required".into());
    };
    let row = inventory.ok_or("Missing inventory")?;
    let owner = field(row, "owner=")?;
    let items = sources(actor)?;
    let roots = field(actor, "roots=")?;
    let inventory_frame = field(row, "frame=")?.parse::<u64>()?;
    if roots.split(',').count() != 4 || roots.split(',').any(|id| id.is_empty() || id == "-") {
        return Err("Expected four item templates".into());
    }
    if field(row, "complete=")? != "true"
        || field(actor, "actor=")? != owner
        || field(preview, "actor=")? == owner
        || sources(preview)? != items
        || field(preview, "roots=")? != roots
    {
        return Err("Inventory and belt identities disagree".into());
    }
    for line in [actor, preview] {
        if field(line, "owner=")? != owner
            || field(line, "frame=")?.parse::<u64>()? < inventory_frame
            || ["selected=", "placed=", "playing="]
                .iter()
                .any(|k| field(line, k).ok() != Some("1111"))
        {
            return Err("Incomplete belt view".into());
        }
    }
    Ok(json!({
        "owner":owner, "hotbar":field(row,"hotbar=")?.parse::<u32>()?,
        "rows":field(row,"rows=")?.parse::<u32>()?,
        "frames":[field(row,"frame=")?,field(actor,"frame=")?,field(preview,"frame=")?],
        "sources":items.map(|i| format!("{i:x}")), "roots":roots.split(',').collect::<Vec<_>>()
    }))
}

fn check(
    client: &mut Client,
    session: &str,
    epoch: u64,
    world: u64,
    equipment: u64,
) -> Result<Value> {
    let scope =
        |v: &Value| v["epoch"] == epoch && v["world"] == world && v["equipmentWorld"] == equipment;
    let before = client.request(&json!({"op":"results"}))?;
    if !scope(&before)
        || client.identity.session != session
        || before["identity"] != json!(client.identity)
    {
        return Err("Session or world changed".into());
    }
    let dir = client.state.join("Mods/gwynerva/visible-equipment");
    let _route = hold_route(&dir)?;
    let path = dir.join("client.log");
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    validate_private_handle(&file, &path)?;
    let mut text = String::new();
    file.take(1024 * 1024 + 1).read_to_string(&mut text)?;
    if text.len() > 1024 * 1024 || !text.ends_with('\n') {
        return Err("Incomplete or oversized trace segment".into());
    }
    let header = text.lines().next().ok_or("Missing journal header")?;
    let (pid, started) = field(header, "run=")?
        .split_once('-')
        .ok_or("Invalid run")?;
    let created = client
        .identity
        .created
        .checked_sub(116_444_736_000_000_000)
        .ok_or("Invalid process time")?;
    if pid.parse::<u32>()? != client.identity.pid
        || started.parse::<u128>()? < u128::from(created) * 100
    {
        return Err("Trace belongs to another process lifetime".into());
    }
    let snapshot = compare(&text, equipment)?;
    let current = client.request(&json!({"op":"results"}))?;
    if !scope(&current) || current["identity"] != before["identity"] || !client.is_running() {
        return Err("World changed while reading the belt".into());
    }
    let label = format!(
        "Belt order at frame {}, hotbar entries {}",
        snapshot["frames"][0].as_str().ok_or("Missing frame")?,
        snapshot["hotbar"]
    );
    let mark = client.request(&json!({"op":"call","name":"mark","args":[label]}))?;
    if !scope(&mark) || mark["event"] != "mark" || mark["details"]["label"] != label {
        return Err("Mark not confirmed in the selected world".into());
    }
    Ok(json!({"identity":client.identity,"snapshot":snapshot,"mark":mark}))
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [profile, session, epoch, world, equipment] = args.as_slice() else {
        return Err("belt_order PROFILE SESSION EPOCH WORLD EQUIPMENT_WORLD".into());
    };
    let (epoch, world, equipment) = (epoch.parse()?, world.parse()?, equipment.parse()?);
    if epoch == 0 || world == 0 || equipment == 0 {
        return Err("Expected a loaded world".into());
    }
    let root = gatekit_manager::resolve_profile(profile)?;
    let mut client = connect(root.to_str().ok_or("Invalid profile")?, Channel::Developer)?;
    let result = check(&mut client, session, epoch, world, equipment);
    client.request(&json!({"op":"disconnect"}))?;
    println!("{}", result?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_or_reordered_views_do_not_certify_the_inventory() {
        let rows = concat!(
            "1 Inventory world=4 frame=8 owner=ab complete=true hotbar=3 rows=12\n",
            "2 Belt state world=4 frame=9 owner=ab actor=ab view=World selected=1111 placed=1111 playing=1111 roots=a,b,c,d sources=[ffffffffffffffff, 2, 3, 4]\n",
            "3 Belt state world=4 frame=10 owner=ab actor=cd view=Inventory selected=1111 placed=1111 playing=1111 roots=a,b,c,d sources=[ffffffffffffffff, 2, 3, 4]\n"
        );
        assert_eq!(compare(rows, 4).unwrap()["sources"][0], "ffffffffffffffff");
        assert!(compare(rows, 5).is_err());
        for (from, to) in [
            ("frame=10", "frame=7"),
            ("actor=cd", "actor=ab"),
            ("complete=true", "complete=false"),
            ("2, 3", "3, 2"),
            ("playing=1111", "playing=0111"),
            ("3, 4", "3, 3"),
        ] {
            assert!(compare(&rows.replacen(from, to, 1), 4).is_err());
        }
    }
}

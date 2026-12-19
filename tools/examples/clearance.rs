//! Compare complete published layouts in isolated sections of an FX trace.
//! A socket installation cannot establish a rendered pose or a reload ticket.
use serde_json::{Value, json};
use std::{env, fs, io, ops::RangeInclusive};

#[path = "clearance/receipts.rs"]
mod receipts;

type Point = [f64; 3];
type Rotation = [f64; 4];

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut values = line
        .split_ascii_whitespace()
        .filter_map(|s| s.strip_prefix(key));
    let value = values.next()?;
    (!value.is_empty() && values.next().is_none()).then_some(value)
}
fn token<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let value = field(line, key)?;
    let number = value.parse::<u64>().ok()?;
    (number != 0 && !value.starts_with(['0', '+'])).then_some(value)
}
fn array<const N: usize>(line: &str, key: &str) -> Option<[f64; N]> {
    field(line, key)?;
    let s = line.split_once(key)?.1;
    if s.contains(key) {
        return None;
    }
    let end = s.find(']')? + 1;
    if s.as_bytes()
        .get(end)
        .is_some_and(|c| !c.is_ascii_whitespace())
    {
        return None;
    }
    let data: Vec<f64> = serde_json::from_str(&s[..end]).ok()?;
    if !data.iter().all(|v| v.abs() <= f32::MAX as f64) {
        return None;
    }
    data.try_into().ok()
}
fn rotation(line: &str, key: &str) -> Option<Rotation> {
    let q = array::<4>(line, key)?;
    let n = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    ((n - 1.).abs() < 0.001).then(|| q.map(|v| v / n))
}
fn offset([x, y, z, w]: Rotation) -> Point {
    [
        2. * (x * z + w * y),
        2. * (y * z - w * x),
        1. - 2. * (x * x + y * y),
    ]
}
fn delta(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| (a[i] - b[i]) * 1000.)
}
fn length(v: Point) -> f64 {
    v.iter().map(|n| n * n).sum::<f64>().sqrt()
}
fn angle(a: Rotation, b: Rotation) -> f64 {
    2. * a
        .iter()
        .zip(b)
        .map(|(a, b)| a * b)
        .sum::<f64>()
        .abs()
        .min(1.)
        .acos()
        .to_degrees()
}

struct Layout<'a> {
    number: u64,
    total: usize,
    rows: Vec<(usize, &'a str)>,
}

fn layouts<'a>(
    lines: &[&'a str],
    span: RangeInclusive<usize>,
) -> Result<Vec<Layout<'a>>, &'static str> {
    if *span.start() == 0 || *span.end() > lines.len() || span.is_empty() {
        return Err("Invalid layout range");
    }
    let mut layouts: Vec<Layout<'a>> = Vec::new();
    for line in span {
        let Some((_, s)) = lines[line - 1].split_once(" VE fit ") else {
            continue;
        };
        if !matches!(field(s, "role="), Some("hand" | "shield" | "other")) {
            return Err("Missing or unknown attachment role");
        }
        let number = token(s, "layout=")
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or("Missing layout")?;
        let index = field(s, "index=")
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or("Missing index")?;
        let total = field(s, "total=")
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or("Missing total")?;
        if index == 0 {
            if layouts
                .last()
                .is_some_and(|last| number <= last.number || last.total != last.rows.len())
            {
                return Err("Incomplete, duplicate or reordered layout");
            }
            layouts.push(Layout {
                number,
                total,
                rows: Vec::new(),
            });
        }
        let current = layouts.last_mut().ok_or("Missing beginning of layout")?;
        if number != current.number
            || total != current.total
            || index != current.rows.len()
            || index >= total
        {
            return Err("Misaligned layout row");
        }
        current.rows.push((line, s));
    }
    if layouts
        .last()
        .is_some_and(|last| last.total != last.rows.len())
    {
        return Err("Missing end of layout");
    }
    Ok(layouts)
}

fn interrupted(line: &str) -> bool {
    [
        " Campaign enter ",
        " Campaign leave ",
        " GateKit profile selected",
        " Visible Equipment ",
        " Journal ",
    ]
    .iter()
    .any(|key| line.contains(key))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key<'a> {
    owner: &'a str,
    world: &'a str,
    entity: &'a str,
    item: &'a str,
    display: &'a str,
    skeleton: &'a str,
    generation: &'a str,
    rig: &'a str,
    model: &'a str,
    bone: &'a str,
    sheath: &'a str,
}
impl Key<'_> {
    fn identity(&self) -> Value {
        json!({"world":self.world,"entity":self.entity,"item":self.item,
               "display":self.display,"skeleton":self.skeleton,"generation":self.generation})
    }
}
struct Pose<'a> {
    line: usize,
    text: &'a str,
    revision: &'a str,
    mesh: &'a str,
    key: Key<'a>,
    position: Point,
    rotation: Rotation,
}
fn fit<'a>((line, s): (usize, &'a str), slot: &str, frame: &str, role: &str) -> Option<Pose<'a>> {
    if field(s, "slot=")? != slot
        || field(s, "frame=")? != frame
        || field(s, "role=")? != role
        || field(s, "view=")? != "World"
        || field(s, "published=")? != "true"
        || field(s, "installed=")? != "true"
    {
        return None;
    }
    let key = Key {
        owner: field(s, "owner=")?,
        world: token(s, "world=")?,
        entity: token(s, "entity=")?,
        item: token(s, "item=")?,
        display: token(s, "display=")?,
        skeleton: token(s, "skeleton=")?,
        generation: token(s, "generation=")?,
        rig: field(s, "rig=")?,
        model: field(s, "model=")?,
        bone: field(s, "bone=")?,
        sheath: field(s, "sheath=")?,
    };
    let mesh = field(s, "mesh=")?;
    mesh.parse::<u64>().ok()?;
    Some(Pose {
        line,
        text: s,
        revision: token(s, "revision=")?,
        mesh,
        key,
        position: array(s, "position=")?,
        rotation: rotation(s, "rotation=")?,
    })
}

struct Pass<'a> {
    layout: u64,
    first: usize,
    owner: &'a str,
    poses: [Pose<'a>; 3],
    anchor: Point,
    axis: Point,
    outcomes: [&'a str; 2],
}
impl Pass<'_> {
    // With only the shield on the back, parallel() preserves its in-plane
    // coordinates and placement() supplies depth independently of the bone.
    fn shield_relative(&self) -> Point {
        let [x, y, z] = self.poses[0].position;
        [x - self.anchor[0], y - self.anchor[1], z]
    }
}
fn matching(a: &Pose, b: &Pose) -> bool {
    let (x, y) = (a.key, b.key);
    x.world == y.world
        && x.entity == y.entity
        && x.owner == y.owner
        && x.rig == y.rig
        && a.revision == b.revision
        && x.item != y.item
        && x.display != y.display
        && x.generation != y.generation
}

fn hands<'a>(layout: &Layout<'a>) -> Option<[Pose<'a>; 2]> {
    let mut rows = layout.rows.iter().copied().filter(|(_, s)| {
        matches!(field(s, "slot="), Some("2" | "3")) || field(s, "role=") == Some("hand")
    });
    let main = fit(rows.next()?, "2", "joint", "hand")?;
    let off = fit(rows.next()?, "3", "joint", "hand")?;
    (rows.next().is_none() && matching(&main, &off)).then_some([main, off])
}

fn same_publication(layout: &Layout<'_>, pose: &Pose<'_>) -> bool {
    layout.rows.iter().all(|&(_, line)| {
        field(line, "published=") == Some("true")
            && field(line, "view=") == Some("World")
            && field(line, "owner=") == Some(pose.key.owner)
            && token(line, "revision=") == Some(pose.revision)
            && token(line, "world=") == Some(pose.key.world)
            && token(line, "entity=") == Some(pose.key.entity)
    })
}

fn pass<'a>(layout: &Layout<'a>) -> Option<Pass<'a>> {
    let mut shields = layout.rows.iter().copied().filter(|(_, s)| {
        field(s, "slot=") == Some("1")
            || field(s, "frame=") == Some("back")
            || field(s, "role=") == Some("shield")
    });
    let shield = fit(shields.next()?, "1", "back", "shield")?;
    let [main, off] = hands(layout)?;
    if shield.key.sheath != "Shield"
        || !same_publication(layout, &shield)
        || shields.next().is_some()
        || shield.line >= main.line
        || !matching(&shield, &main)
        || !matching(&shield, &off)
    {
        return None;
    }
    let axis = offset(rotation(shield.text, "orientation=")?);
    let outcomes = [
        main.text.split_once("selection=")?.1,
        off.text.split_once("selection=")?.1,
    ];
    Some(Pass {
        layout: layout.number,
        first: shield.line,
        owner: shield.key.owner,
        anchor: array(shield.text, "anchor=")?,
        poses: [shield, main, off],
        axis,
        outcomes,
    })
}

// Match the optional control to one publication. Neither a nearby layout
// nor the same contributor revision in another world is interchangeable.
fn paired(lines: &[&str], pass: &Pass<'_>) -> Result<Option<Value>, &'static str> {
    let last = pass.poses[2].line;
    let mut found = None;
    for line in lines[last..].iter().take_while(|line| !interrupted(line)) {
        let Some((_, record)) = line.split_once(" VE paired ") else {
            continue;
        };
        let (header, data) = record
            .split_once(" data=")
            .ok_or("Incomplete paired trace")?;
        let id = token(header, "layout=").ok_or("Missing paired layout")?;
        if id.parse::<u64>().ok() != Some(pass.layout) {
            continue;
        }
        if found.is_some() {
            return Err("Duplicate paired trace");
        }
        let data: Value = serde_json::from_str(data).map_err(|_| "Malformed paired trace")?;
        match (data["status"].as_str(), data["verified"].as_bool()) {
            (Some("ok"), Some(true)) => {
                check_pair(&data, pass).ok_or("Paired control differs from the published fit")?
            }
            (Some(status), Some(false))
                if !status.is_empty() && status != "ok" && data.get("hands").is_none() => {}
            _ => return Err("Inconsistent paired outcome"),
        }
        found = Some(data);
    }
    Ok(found)
}

fn check_pair(data: &Value, pass: &Pass<'_>) -> Option<()> {
    let hands = data["hands"].as_array()?;
    if hands.len() != 2
        || data["shield_mm"].as_f64()? != 40.
        || data["carrier_scale"].as_f64()? <= 0.
        || pass.poses.iter().any(|p| p.mesh == "0")
    {
        return None;
    }
    for (i, hand) in hands.iter().enumerate() {
        let pose = &pass.poses[i + 1];
        let applied = &hand["offset"];
        let xyz: Point = serde_json::from_value(applied["xyz"].clone()).ok()?;
        let original: Point = serde_json::from_value(hand["neutral"]["xyz"].clone()).ok()?;
        let q: Rotation = serde_json::from_value(applied["q"].clone()).ok()?;
        let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
        if hand["slot"].as_u64()? != i as u64 + 2
            || applied["selection"].as_str()? != field(pose.text, "selection=")?
            || length(delta(xyz, array(pose.text, "baseline=")?)) > 0.001
            || (norm - 1.).abs() > 0.001
            || angle(q.map(|v| v / norm), rotation(pose.text, "facing=")?) > 0.001
            || (length(delta(xyz, original)) - hand["shift_mm"].as_f64()?).abs() > 0.001
        {
            return None;
        }
        for result in [applied, &hand["neutral"]] {
            let main = result["main_mm"].as_f64()?;
            let shield = result["shield_mm"].as_f64()?;
            let other = result["other_mm"].as_f64()?;
            if !matches!(result["selection"].as_str()?, "contact" | "crowded")
                || main.min(shield).min(other) < 0.
                || (i == 0 && main != 0.)
                || (main.max(shield).max(other) - result["overlap_mm"].as_f64()?).abs() > 0.001
            {
                return None;
            }
        }
    }
    Some(())
}

fn range(text: &str) -> Option<RangeInclusive<usize>> {
    let (a, b) = text.split_once(':')?;
    let (a, b) = (a.parse().ok()?, b.parse().ok()?);
    (a > 0 && b >= a).then_some(a..=b)
}
fn compare(
    log: &str,
    ranges: [RangeInclusive<usize>; 3],
    require_socket: bool,
    receipts: Option<&str>,
) -> Result<Value, &'static str> {
    let lines = log.lines().collect::<Vec<_>>();
    if ranges.iter().any(|r| *r.start() == 0 || r.is_empty())
        || ranges.windows(2).any(|p| p[0].end() >= p[1].start())
        || *ranges[2].end() > lines.len()
    {
        return Err("Expected ordered, disjoint line numbers inside the trace");
    }
    for line in &lines[*ranges[0].start() - 1..*ranges[2].end()] {
        if interrupted(line) {
            return Err("The comparison crosses a world, profile or session boundary");
        }
    }
    let mut sections = Vec::new();
    let mut placements = Vec::new();
    let mut previous = 0;
    for (stage, r) in ranges.into_iter().enumerate() {
        let mut records = Vec::new();
        let mut revision = None;
        for layout in layouts(&lines, r)? {
            if !layout
                .rows
                .iter()
                .any(|(_, s)| matches!(field(s, "role="), Some("shield" | "hand")))
            {
                continue;
            }
            let sample =
                pass(&layout).ok_or("Missing or mismatched published shield and hand crossbows")?;
            if sample.layout <= previous
                || *revision.get_or_insert(sample.poses[0].revision) != sample.poses[0].revision
            {
                return Err("Mixed revisions or reordered layouts inside one stage");
            }
            previous = sample.layout;
            for (index, pose) in sample.poses.iter().enumerate() {
                let expected = if stage == 1 && index == 0 { 40. } else { 0. };
                let record = placement(&lines, &layout, pose, expected)?;
                if require_socket && record["socket_readback"].is_null() {
                    return Err("Missing shield or crossbow socket observation");
                }
                placements.push(record);
            }
            records.push(sample);
        }
        if records.is_empty() {
            return Err("Missing a world shield followed by both hand crossbow fits");
        }
        sections.push(records);
    }
    let a = sections[0].last().unwrap();
    let b = sections[1].last().unwrap();
    let c = sections[2].last().unwrap();
    let revisions = [a, b, c].map(|p| p.poses[0].revision.parse::<u64>().unwrap());
    if revisions.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err("Expected a new contributor revision at each stage boundary");
    }
    if sections
        .iter()
        .flatten()
        .any(|p| p.owner != a.owner || p.poses.iter().zip(&a.poses).any(|(p, q)| p.key != q.key))
    {
        return Err(
            "Different actor, item, attachment generation, rig, model or socket across fits",
        );
    }
    let reported = [a, b, c].map(|p| p.outcomes.iter().all(|s| s.contains(" result=Some(")));
    let confirmed = [a, b, c].map(|p| {
        p.outcomes
            .iter()
            .all(|s| s.starts_with("contact ") && s.contains(" result=Some("))
    });
    let same_measured_meshes = sections.iter().flatten().all(|sample| {
        sample
            .poses
            .iter()
            .zip(&a.poses)
            .all(|(p, q)| p.mesh != "0" && p.mesh == q.mesh)
    });
    let observations = [a, b, c].map(|p| {
        json!({
            "layout":p.layout.to_string(), "revision":p.poses[0].revision,
            "meshes":p.poses.each_ref().map(|m|m.mesh),
            "shield_line":p.first, "solver":[p.outcomes[0],p.outcomes[1]],
            "shield_plane_mm":delta(p.poses[0].position,[0.;3]),
        })
    });
    let controls = delta(a.poses[0].position, c.poses[0].position);
    let expected = b.axis.map(|x| x * 40.);
    let relative = sections
        .iter()
        .enumerate()
        .map(|(section, fits)| {
            fits.iter()
                .map(|p| {
                    let expected = p.axis.map(|v| if section == 1 { v * 40. } else { 0. });
                    let against = [a, c].map(|control| {
                        let observed = delta(p.shield_relative(), control.shield_relative());
                        let residual = std::array::from_fn(|i| observed[i] - expected[i]);
                        json!({"displacement_mm":observed, "residual_mm":length(residual)})
                    });
                    json!({"shield_line":p.first, "layout":p.layout.to_string(),
                    "meshes":p.poses.each_ref().map(|m|m.mesh),
                    "anchor_mm":delta(p.anchor,[0.;3]),
                   "expected_mm":expected, "against_controls":against})
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let shield = [a, c].map(|p| {
        let observed = delta(b.poses[0].position, p.poses[0].position);
        let error = std::array::from_fn(|i| observed[i] - expected[i]);
        json!({"displacement_mm":observed, "residual_mm":length(error)})
    });
    let bows=[1,2].map(|index|{
        let before=&a.poses[index];
        let shifted=&b.poses[index];
        let after=&c.poses[index];
        let distance=|p:&Pose,q:&Pose|length(delta(p.position,q.position));
        json!({
            "slot": index+1, "model":before.key.model, "bone":before.key.bone,
            "delta_mm":[distance(shifted,before),distance(shifted,after)],
            "control_drift_mm":distance(before,after),
            "delta_deg":[angle(shifted.rotation,before.rotation),angle(shifted.rotation,after.rotation)],
            "control_drift_deg":angle(before.rotation,after.rotation),
        })
    });
    let mut report = json!({
        "owner":a.owner,"rig":a.poses[0].key.rig,"shield":a.poses[0].key.model,
        "identities":a.poses.each_ref().map(|p|p.key.identity()),
        "complete_passes":sections.iter().map(Vec::len).collect::<Vec<_>>(),
        "same_measured_meshes":same_measured_meshes,
        "both_solvers_reported":reported,"both_contacts_confirmed":confirmed,
        "paired":paired(&lines,b)?,"observations":observations,"placements":placements,
        "shield_expected_mm":expected, "shield_against_controls":shield,
        "shield_relative_to_anchor_xy":relative,
        "shield_control_drift_mm":length(controls), "crossbows":bows,
    });
    if let Some(lines) = receipts {
        report["shield_deliveries"] = receipts::verify(&sections, lines)?;
    }
    Ok(report)
}
fn corrections(log: &str, span: RangeInclusive<usize>) -> Result<Value, &'static str> {
    let lines: Vec<_> = log.lines().collect();
    let layouts = layouts(&lines, span.clone())?;
    if span.into_iter().any(|n| interrupted(lines[n - 1])) {
        return Err("Expected one uninterrupted world");
    }
    let mut keys = None;
    let mut revision = None;
    let mut samples = [Vec::new(), Vec::new()];
    let mut skipped = [0, 0];
    for layout in layouts {
        if !layout
            .rows
            .iter()
            .any(|(_, s)| field(s, "role=") == Some("hand"))
        {
            continue;
        }
        let pair = hands(&layout).ok_or("Incomplete or unpublished pair of hand crossbows")?;
        let current = pair.each_ref().map(|pose| pose.key);
        if *keys.get_or_insert(current) != current
            || *revision.get_or_insert(pair[0].revision) != pair[0].revision
        {
            return Err("The owner, equipment, attachment lifetime or contributors changed");
        }
        for (i, pose) in pair.into_iter().enumerate() {
            match field(pose.text, "selection=") {
                Some("contact") if pose.text.contains(" result=Some(") => {}
                Some("previous" | "estimate" | "crowded") => {
                    skipped[i] += 1;
                    continue;
                }
                _ => return Err("Missing hip solver outcome"),
            }
            let base = array(pose.text, "baseline=").ok_or("Missing source pose")?;
            let facing = rotation(pose.text, "facing=").ok_or("Missing source rotation")?;
            let mm = delta(pose.position, base);
            let degrees = angle(facing, pose.rotation);
            let expected = if i == 0 { 5. } else { 0. };
            if length([mm[0], mm[1], mm[2] - expected]) > 0.001
                || degrees > 0.001
                || field(pose.text, "scale=").and_then(|s| s.parse::<f64>().ok()) != Some(1.)
            {
                return Err("Unexpected correction or accumulating translation");
            }
            samples[i].push(
                json!({"layout":layout.number.to_string(),"fit":pose.line,"mesh":pose.mesh,
                "translation_mm":mm,"angle_degrees":degrees}),
            );
        }
    }
    let keys = keys.ok_or("No hand crossbows in range")?;
    if samples.iter().any(|v| v.len() < 10) {
        return Err("Need ten published contact fits per hand");
    }
    Ok(
        json!({"owner":keys[0].owner,"rig":keys[0].rig,"revision":revision,
        "identities":keys.map(|k|k.identity()),"unconfirmed_skipped":skipped,
        "passes":[samples[0].len(),samples[1].len()],"main":samples[0],"off":samples[1]}),
    )
}

/// A second actor can publish another layout before the animation callback.
/// Require the matching publication and all its identities in this segment.
fn socket_readback(
    lines: &[&str],
    layout: &Layout<'_>,
    pose: &Pose<'_>,
) -> Result<Option<Value>, &'static str> {
    let end = layout.rows.last().ok_or("Missing layout")?.0;
    let id = layout.number.to_string();
    let mut observed = None;
    let mut superseded = false;
    for (offset, line) in lines[end..]
        .iter()
        .take_while(|line| !interrupted(line))
        .enumerate()
    {
        if let Some((_, fit)) = line.split_once(" VE fit ")
            && field(fit, "world=") == Some(pose.key.world)
            && field(fit, "entity=") == Some(pose.key.entity)
        {
            superseded = true;
        }
        let Some((_, row)) = line.split_once(" VE socket ") else {
            continue;
        };
        if token(row, "layout=") != Some(id.as_str()) {
            continue;
        }
        let slot = field(row, "slot=").ok_or("Missing socket slot")?;
        if field(pose.text, "slot=") != Some(slot) {
            if !layout
                .rows
                .iter()
                .any(|(_, s)| field(s, "slot=") == Some(slot))
            {
                return Err("Socket does not belong to the layout");
            }
            continue;
        }
        if superseded
            || observed.is_some()
            || [
                "revision=",
                "world=",
                "entity=",
                "item=",
                "display=",
                "skeleton=",
                "generation=",
                "bone=",
            ]
            .into_iter()
            .any(|key| field(row, key) != field(pose.text, key))
        {
            return Err("Duplicate or mismatched socket observation");
        }
        let frame = token(row, "frame=").ok_or("Missing socket frame")?;
        let xyz = array::<3>(row, "observed_xyz=").ok_or("Missing observed socket position")?;
        let q = array::<4>(row, "observed_q=").ok_or("Missing observed socket rotation")?;
        let scale = array::<3>(row, "observed_scale=").ok_or("Missing observed socket scale")?;
        let expected = field(pose.text, "scale=")
            .and_then(|v| v.parse::<f32>().ok())
            .ok_or("Missing socket scale")?;
        if Some(xyz) != array(pose.text, "socket_xyz=")
            || Some(q) != array(pose.text, "socket_q=")
            || scale.map(|v| v as f32) != [expected; 3]
        {
            return Err("The held socket differs from the installed transform");
        }
        observed = Some(
            json!({"line":end+offset+1,"frame":frame,"position":xyz,"rotation":q,"scale":scale}),
        );
    }
    Ok(observed)
}

/// A single publication can show how the service changed the bone-local
/// pose even when fitting projects the result into a shared back frame.
fn ranged(log: &str, span: RangeInclusive<usize>, expected_mm: f64) -> Result<Value, &'static str> {
    let lines: Vec<_> = log.lines().collect();
    let layouts = layouts(&lines, span.clone())?;
    let [layout] = layouts.as_slice() else {
        return Err("Select one complete layout");
    };
    if span.into_iter().any(|n| interrupted(lines[n - 1])) {
        return Err("Expected one uninterrupted world");
    }
    let mut main = None;
    for &row @ (_, line) in &layout.rows {
        match field(line, "slot=") {
            Some("2") if main.is_none() => main = Some(row),
            Some("0" | "1" | "3") => {}
            _ => return Err("Ambiguous ranged main hand"),
        }
    }
    let row = main.ok_or("Missing ranged main hand")?;
    let s = row.1;
    let (role, frame) = match (field(s, "role="), field(s, "frame=")) {
        (Some(role @ "other"), Some(frame @ ("back" | "joint")))
        | (Some(role @ "hand"), Some(frame @ "joint")) => (role, frame),
        _ => return Err("Invalid ranged attachment"),
    };
    let pose = fit(row, "2", frame, role).ok_or("Unconfirmed ranged installation")?;
    if !same_publication(layout, &pose) {
        return Err("Revoked or mixed layout");
    }
    placement(&lines, layout, &pose, expected_mm)
}

fn placement(
    lines: &[&str],
    layout: &Layout<'_>,
    pose: &Pose<'_>,
    expected_mm: f64,
) -> Result<Value, &'static str> {
    let s = pose.text;
    let input = array(s, "input_xyz=").ok_or("Missing service input")?;
    let output = array(s, "output_xyz=").ok_or("Missing service output")?;
    let before = rotation(s, "input_q=").ok_or("Missing input orientation")?;
    let after = rotation(s, "output_q=").ok_or("Missing output orientation")?;
    let rest = array(s, "rest_xyz=").ok_or("Missing fitted pose")?;
    let socket = array(s, "socket_xyz=").ok_or("Missing initial socket position")?;
    let facing = rotation(s, "socket_q=").ok_or("Missing initial socket rotation")?;
    let size = |key| {
        field(s, key)?
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.)
    };
    let scale = size("input_size=").ok_or("Invalid input scale")?;
    let mm = delta(output, input);
    let degrees = angle(before, after);
    if length([mm[0], mm[1], mm[2] - expected_mm]) > 0.001
        || degrees > 0.001
        || size("output_size=") != Some(scale)
        || size("scale=") != Some(scale)
    {
        return Err("Unexpected translation, rotation or scale");
    }
    Ok(json!({
        "layout":layout.number.to_string(), "fit":pose.line, "revision":pose.revision,
        "owner":pose.key.owner, "identity":pose.key.identity(), "model":pose.key.model,
        "rig":pose.key.rig, "bone":pose.key.bone, "role":field(s, "role="),
        "slot":field(s, "slot="), "frame":field(s, "frame="), "mesh":pose.mesh,
        "translation_mm":mm, "angle_degrees":degrees, "scale":scale,
        "rest_shift_mm":delta(rest, output), "socket_shift_mm":delta(socket, rest),
        "socket_turn_from_output_deg":angle(after, facing),
        "socket_readback":socket_readback(lines, layout, pose)?
    }))
}

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let usage = "Usage: clearance client.log (A1:A2 B1:B2 C1:C2 [--require-socket] [--receipts FILE] | --weapon-position A1:A2 | (--ranged-fit | --ranged-control) A1:A2 [--require-socket])";
    let err = || io::Error::other(usage);
    let path = args.next().ok_or_else(err)?;
    let mut args = args.peekable();
    if args
        .peek()
        .is_some_and(|s| s.to_str().is_some_and(|arg| arg.starts_with("--")))
    {
        let command = args.next().ok_or_else(err)?;
        let span = args
            .next()
            .as_deref()
            .and_then(|s| s.to_str())
            .and_then(range)
            .ok_or_else(err)?;
        let require_socket = match args.next() {
            None => false,
            Some(arg) if arg == "--require-socket" && command != "--weapon-position" => true,
            _ => return Err(err()),
        };
        if args.next().is_some() {
            return Err(err());
        }
        let log = fs::read_to_string(path)?;
        let value = match command.to_str() {
            Some("--weapon-position") => corrections(&log, span),
            Some("--ranged-fit") => ranged(&log, span, 5.),
            Some("--ranged-control") => ranged(&log, span, 0.),
            _ => return Err(err()),
        }
        .map_err(io::Error::other)?;
        if require_socket && value["socket_readback"].is_null() {
            return Err(io::Error::other(
                "No matching socket observation in the journal segment",
            ));
        }
        println!("{value}");
        return Ok(());
    }
    let ranges = args
        .by_ref()
        .take(3)
        .map(|r| r.to_str().and_then(range).ok_or_else(err))
        .collect::<io::Result<Vec<_>>>()?
        .try_into()
        .map_err(|_| err())?;
    let mut require_socket = false;
    let mut receipts = None;
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--require-socket") if !require_socket => require_socket = true,
            Some("--receipts") if receipts.is_none() => {
                receipts = Some(args.next().ok_or_else(err)?);
            }
            _ => return Err(err()),
        }
    }
    let receipts = receipts.map(fs::read_to_string).transpose()?;
    let value = compare(
        &fs::read_to_string(path)?,
        ranges,
        require_socket,
        receipts.as_deref(),
    )
    .map_err(io::Error::other)?;
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Two copies of the same model, different items and display lifetimes.
    fn stage(layout: u64, revision: u64) -> String {
        let line = |index: u64, slot: u64, role: &str, tail: &str| {
            let z = if slot == 1 && revision == 2 { 0.04 } else { 0. };
            format!(
                "1 VE fit layout={layout} index={index} total=3 published=true installed=true owner=a view=World revision={revision} world=8 entity=7 item={slot} display=4{slot} skeleton=5{slot} generation=1844674407370955161{slot} role={role} mesh=3 rig=r slot={slot} bone=3{slot} input_xyz=[0,0,0] input_q=[0,0,0,1] input_size=1 output_xyz=[0,0,{z}] output_q=[0,0,0,1] output_size=1 rest_xyz=[0,0,{z}] socket_xyz=[0.001,0,{z}] socket_q=[0,0,0,1] {tail}\n"
            )
        };
        let mut s = line(
            0,
            1,
            "shield",
            "model=s sheath=Shield frame=back position=[0,0,0] rotation=[0,0,0,1] scale=1 anchor=[0,0,0] orientation=[0,0,0,1] selection=none",
        );
        for slot in [2, 3] {
            s.push_str(&line(slot-1, slot, "hand","model=m sheath=Ranged frame=joint position=[0,0,0] rotation=[0,0,0,1] scale=1 baseline=[0,0,0] facing=[0,0,0,1] selection=contact reason=surface result=Some(solved)"));
        }
        s
    }

    #[test]
    fn paired_control_belongs_to_the_published_offset() {
        let pose = json!({"xyz":[0,0,0],"q":[0,0,0,1],"selection":"contact",
            "main_mm":0,"other_mm":1,"shield_mm":2,"overlap_mm":2});
        let hands =
            [2, 3].map(|slot| json!({"slot":slot,"offset":pose,"neutral":pose,"shift_mm":0}));
        let mut ok =
            json!({"verified":true,"status":"ok","carrier_scale":1,"shield_mm":40,"hands":hands});
        let report = |id, data: &Value| format!("1 VE paired layout={id} data={data}\n");
        let trace = |tail: String| three(&(stage(2, 2) + &tail));
        assert_eq!(trace(report(2, &ok)).unwrap()["paired"], ok);
        assert!(trace(report(3, &ok)).unwrap()["paired"].is_null());
        assert!(trace(report(2, &ok) + &report(2, &ok)).is_err());
        let unavailable = json!({"verified":false,"status":"deadline"});
        assert_eq!(
            trace(report(2, &unavailable)).unwrap()["paired"],
            unavailable
        );
        ok["hands"][1]["shift_mm"] = json!(0.1);
        assert!(trace(report(2, &ok)).is_err());
        ok["hands"][1]["shift_mm"] = json!(0);
        ok["hands"][0]["offset"]["other_mm"] = json!(5);
        assert!(trace(report(2, &ok)).is_err());
    }

    fn three(b: &str) -> Result<Value, &'static str> {
        let a = stage(1, 1);
        let c = stage(4, 3);
        let end = 3 + b.lines().count();
        compare(
            &format!("{a}{b}{c}"),
            [1..=3, 4..=end, end + 1..=end + 3],
            false,
            None,
        )
    }

    const GENERATION: u64 = 1 << 53;

    fn with_receipts() -> (String, Value) {
        let mut log = String::new();
        let mut events = Vec::new();
        for (i, revision) in [1, 2, 2, 3].into_iter().enumerate() {
            let layout = i as u64 + 1;
            let pass = GENERATION + layout;
            let request = format!("{pass:064x}");
            let response = format!("{:064x}", u64::from(revision == 2));
            log.push_str(&stage(layout, revision).replacen(
                "role=shield",
                &format!("role=shield pass={pass} request_sha256={request} replies=1 response_0_sha256={response}"),
                1,
            ));
            events.push(json!({
                "event":"fit","sequence":GENERATION+layout, "epoch":6, "world":1, "equipmentWorld":8,
                "details":{
                    "phase":"fit","records":1,"revision":revision,"omitted":0,
                    "operation":{"operation":"studio/gear/placement.adjust","generation":1},
                    "provider":{"package":"studio/gear","generation":GENERATION+1},
                    "request_sha256":request,
                    "replies":[{"package":"maker/rule","generation":GENERATION+revision,"response_sha256":response}]
                }
            }));
        }
        let history = json!({"result":{
            "identity":{"session":"d".repeat(32),"pid":90,"created":GENERATION+1},
            "epoch":6,"world":1,"equipmentWorld":8,"sequence":GENERATION+4,
            "omittedThrough":GENERATION,"dropped":0,"events":events
        }});
        (log, history)
    }

    fn matched(log: &str, input: &str) -> Result<Value, &'static str> {
        compare(log, [1..=3, 4..=9, 10..=12], false, Some(input))
    }

    #[test]
    fn receipts_join_every_shield_in_order_without_claiming_socket_readback() {
        let (log, history) = with_receipts();
        let report = matched(&log, &format!("{history}\n{history}\n")).unwrap();
        let result = &report["shield_deliveries"];
        assert_eq!(result["session"], "d".repeat(32));
        assert!(result.get("identity").is_none());
        assert_eq!(result["provider"]["package"], "studio/gear");
        assert_eq!(
            result["provider"]["generation"],
            (GENERATION + 1).to_string()
        );
        assert_eq!(result["handler"], "maker/rule");
        assert_eq!(result["world"], "1");
        assert_eq!(result["equipmentWorld"], "8");
        let rows = result["deliveries"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        for (i, stage) in [1, 2, 2, 3].into_iter().enumerate() {
            assert_eq!(rows[i]["stage"], stage);
            assert_eq!(
                rows[i]["handler_generation"],
                (GENERATION + stage).to_string()
            );
            assert_eq!(rows[i]["sequence"], (GENERATION + 1 + i as u64).to_string());
            assert_eq!(rows[i]["shield_line"], 1 + i * 3);
            assert!(report["placements"][i * 3]["socket_readback"].is_null());
        }
        assert!(
            compare(
                &log,
                [1..=3, 4..=9, 10..=12],
                true,
                Some(&history.to_string())
            )
            .is_err()
        );
    }

    #[test]
    fn shield_receipts_require_an_intact_page_and_disclose_only_the_session_key() {
        let (log, history) = with_receipts();
        let mut page = history.clone();
        let result = &mut page["result"];
        result.as_object_mut().unwrap().remove("omittedThrough");
        result["identity"]["profile"] = json!("private-profile");
        result["gap"] = json!(false);
        result["next"] = json!(GENERATION + 4);
        result["through"] = json!(GENERATION + 6);
        result["sequence"] = json!(GENERATION + 7);
        result["more"] = json!(true);
        let connected =
            json!({"result":{"connected":result["identity"],"staging":{"code":"private-staging"}}});
        let result = matched(&log, &format!("{connected}\n{page}")).unwrap();
        assert_eq!(result["shield_deliveries"]["session"], "d".repeat(32));
        assert!(!result.to_string().contains("private-"));
        for (key, bad) in [
            ("gap", json!(true)),
            ("next", json!(GENERATION + 3)),
            ("next", json!(GENERATION + 7)),
            ("through", json!(GENERATION + 8)),
            ("more", json!(false)),
        ] {
            let mut changed = page.clone();
            changed["result"][key] = bad;
            assert!(matched(&log, &changed.to_string()).is_err(), "{key}");
            changed["result"].as_object_mut().unwrap().remove(key);
            assert!(
                matched(&log, &changed.to_string()).is_err(),
                "missing {key}"
            );
        }
        page["result"]["more"] = json!(false);
        page["result"]["next"] = page["result"]["through"].clone();
        assert_eq!(matched(&log, &page.to_string()).unwrap(), result);
        page["result"]["identity"]["session"] = json!("e".repeat(32));
        assert!(matched(&log, &format!("{connected}\n{page}")).is_err());
    }

    #[test]
    fn receipts_use_only_the_two_console_envelopes_and_results() {
        let (log, history) = with_receipts();
        let result = &history["result"];
        let connected = json!({"result":{"connected":result["identity"]}});
        let rows = result["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| json!({"sequence":e["sequence"],"value":e}))
            .collect::<Vec<_>>();
        let batch =
            json!({"deliveries":rows,"epoch":6,"gap":false,"lost":0,"through":GENERATION+4});
        let notification = |v: &Value| json!({"result":{"event":"rust","result":v}});
        let direct = json!({"result":batch});
        let notice = notification(&batch);
        let expected = matched(&log, &history.to_string()).unwrap();
        for output in [
            format!("{connected}\n{direct}"),
            format!("{connected}\n{notice}"),
            format!("{history}\n{notice}\n{direct}"),
        ] {
            assert_eq!(matched(&log, &output).unwrap(), expected);
        }
        for (path, bad) in [
            ("/gap", json!(true)),
            ("/lost", json!(1)),
            ("/epoch", json!(7)),
            ("/through", json!(GENERATION + 3)),
            ("/deliveries/1/sequence", json!(GENERATION + 1)),
        ] {
            let mut changed = batch.clone();
            *changed.pointer_mut(path).unwrap() = bad;
            assert!(
                matched(&log, &format!("{connected}\n{}", notification(&changed))).is_err(),
                "{path}"
            );
        }
        let hidden = json!({"result":{"event":"other","result":batch,"value":history}});
        assert!(matched(&log, &format!("{connected}\n{hidden}")).is_err());
        assert!(matched(&log, &notice.to_string()).is_err());
    }

    #[test]
    fn receipts_refuse_conflicts_missing_passes_and_truncated_handlers() {
        let (log, history) = with_receipts();
        for (path, value) in [
            ("/event", json!("fitPreview")),
            ("/sequence", json!(GENERATION + 1)),
            ("/epoch", json!(5)),
            ("/world", json!(8)),
            ("/equipmentWorld", json!(1)),
            ("/details/request_sha256", json!("a".repeat(64))),
            (
                "/details/operation/operation",
                json!("studio/gear/belt.adjust"),
            ),
            ("/details/operation/generation", json!(2)),
            ("/details/phase", json!("post")),
            ("/details/records", json!(2)),
            ("/details/revision", json!(1)),
            ("/details/omitted", json!(1)),
            ("/details/replies", json!([])),
            ("/details/provider/package", json!("studio/other")),
            ("/details/provider/generation", json!(GENERATION)),
            ("/details/replies/0/response_sha256", json!("b".repeat(64))),
            ("/details/replies/0/package", json!("maker/other")),
            ("/details/replies/0/generation", json!(GENERATION + 1)),
            ("/details/replies/0/generation", json!(GENERATION + 3)),
        ] {
            let mut changed = history.clone();
            *changed["result"]["events"][1].pointer_mut(path).unwrap() = value;
            assert!(matched(&log, &changed.to_string()).is_err(), "{path}");
        }
        let mut changed = history.clone();
        let replies = changed["result"]["events"][1]["details"]["replies"]
            .as_array_mut()
            .unwrap();
        replies.push(replies[0].clone());
        assert!(matched(&log, &changed.to_string()).is_err());
        let mut changed = history.clone();
        changed["result"]["events"][1]["details"]["replies"][0]["package"] = json!("maker/other");
        for input in [
            format!("{history}\n{changed}"),
            format!("{changed}\n{history}"),
        ] {
            assert!(matched(&log, &input).is_err());
        }
        let mut changed = history.clone();
        changed["result"]["events"][1]["details"]["request_sha256"] = json!("b".repeat(64));
        for input in [
            format!("{history}\n{changed}"),
            format!("{changed}\n{history}"),
        ] {
            assert!(matched(&log, &input).is_err());
        }
        let mut changed = history.clone();
        changed["result"]["omittedThrough"] = json!(GENERATION + 1);
        assert!(matched(&log, &changed.to_string()).is_err());
        let mut changed = history.clone();
        changed["result"]["identity"]["session"] = json!("a".repeat(32));
        assert!(matched(&log, &format!("{history}\n{changed}")).is_err());
        let mut changed = history.clone();
        changed["result"]["events"]
            .as_array_mut()
            .unwrap()
            .remove(1);
        assert!(matched(&log, &changed.to_string()).is_err());
        for bad in [
            log.replacen("replies=1", "replies=0", 1),
            log.replacen("replies=1", "replies=1 exchange=unavailable", 1),
            log.replacen("replies=1", "replies=1 response_1_sha256=ab", 1),
            log.replacen("request_sha256=", "request_sha256=ab request_sha256=", 1),
            log.replacen("response_0_sha256=", "missing=", 1),
            log.replace("pass=9007199254740994", "pass=9007199254740993"),
        ] {
            assert!(matched(&bad, &history.to_string()).is_err());
        }
    }

    #[test]
    fn shield_comparison_matches_three_independent_socket_observations() {
        let stage_with_sockets = |layout: u64| {
            let mut log = stage(layout, layout);
            // The main hand can be observed before the shield.
            for slot in [2, 1, 3] {
                let z = if layout == 2 && slot == 1 { 0.04 } else { 0. };
                log.push_str(&format!(
                    "1 VE socket layout={layout} frame=19 revision={layout} world=8 entity=7 item={slot} display=4{slot} skeleton=5{slot} generation=1844674407370955161{slot} slot={slot} bone=3{slot} observed_xyz=[0.001,0,{z}] observed_q=[0,0,0,1] observed_scale=[1,1,1]\n"
                ));
            }
            log
        };
        let log = (1..=3).map(stage_with_sockets).collect::<String>();
        let check = |log: &str, strict| compare(log, [1..=3, 7..=9, 13..=15], strict, None);
        let value = check(&log, true).unwrap();
        let rows = value["placements"].as_array().unwrap();
        assert_eq!(rows.len(), 9);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row["slot"], (i % 3 + 1).to_string());
            assert_eq!(row["translation_mm"][2], if i == 3 { 40. } else { 0. });
            assert_eq!(row["socket_shift_mm"], json!([1., 0., 0.]));
        }
        assert_eq!(rows[3]["socket_readback"]["line"], 11);
        assert_eq!(rows[4]["socket_readback"]["line"], 10);
        assert_eq!(rows[5]["socket_readback"]["line"], 12);
        let missing = log.replacen("VE socket layout=2", "other", 1);
        assert!(check(&missing, true).is_err());
        assert!(check(&missing, false).unwrap()["placements"][4]["socket_readback"].is_null());
        for bad in [
            log.replace("observed_xyz=[0.001,0,0.04]", "observed_xyz=[0.001,0,0]"),
            log.replace("output_xyz=[0,0,0.04]", "output_xyz=[0,0,0]"),
            log.replace("bone=33 input_xyz=[0,0,0]", "bone=33 input_xyz=[0,0,0.005]"),
            log.replace("slot=3 bone=33 observed", "slot=3 bone=32 observed"),
            log.replace("slot=1 bone=31 observed", "slot=3 bone=33 observed"),
            log.replacen(
                "layout=2 frame=19 revision=2",
                "layout=2 frame=19 revision=1",
                1,
            ),
        ] {
            assert!(check(&bad, true).is_err());
        }
        let crowded = log.replace("selection=contact", "selection=crowded");
        let report = check(&crowded, true).unwrap();
        assert_eq!(report["both_solvers_reported"], json!([true, true, true]));
        assert_eq!(
            report["both_contacts_confirmed"],
            json!([false, false, false])
        );
    }

    #[test]
    fn service_output_is_distinct_from_the_back_frame_and_initial_socket() {
        let log = "1 VE fit layout=7 index=0 total=1 published=true installed=true owner=a view=World revision=3 world=8 entity=7 item=2 display=42 skeleton=52 generation=18446744073709551612 role=other mesh=0 rig=r model=m slot=2 sheath=Upper_R bone=32 frame=back position=[1,2,3] rotation=[0,0,0,1] scale=1 input_xyz=[0, 0, 0.02] input_q=[0,0,0,1] input_size=1 output_xyz=[0,0,0.025] output_q=[0,0,0,1] output_size=1 rest_xyz=[0,0,0.025] socket_xyz=[0.001,0,0.025] socket_q=[0,0,0,1] selection=none";
        let value = ranged(log, 1..=1, 5.).unwrap();
        assert_eq!(value["identity"]["generation"], "18446744073709551612");
        assert_eq!(value["socket_shift_mm"], json!([1., 0., 0.]));
        assert_eq!(value["rest_shift_mm"], json!([0., 0., 0.]));
        assert!(value["socket_readback"].is_null());
        let readback = "1 VE socket layout=7 frame=19 revision=3 world=8 entity=7 item=2 display=42 skeleton=52 generation=18446744073709551612 slot=2 bone=32 observed_xyz=[0.001,0,0.025] observed_q=[0,0,0,1] observed_scale=[1,1,1]";
        let observed = |tail: &str| {
            ranged(&format!("{log}\n{tail}"), 1..=1, 5.).map(|v| v["socket_readback"].clone())
        };
        assert_eq!(observed(readback).unwrap()["line"], 2);
        assert_eq!(
            observed(&format!("1 VE socket layout=8\n{readback}")).unwrap()["frame"],
            "19"
        );
        assert!(
            observed(&readback.replace("layout=7", "layout=6"))
                .unwrap()
                .is_null()
        );
        assert!(
            observed(&format!("1 Campaign leave a\n{readback}"))
                .unwrap()
                .is_null()
        );
        assert!(observed(&format!("{readback}\n{readback}")).is_err());
        assert!(
            observed(&format!(
                "{}\n{readback}",
                log.replace("layout=7", "layout=8")
            ))
            .is_err()
        );
        for (before, after) in [
            ("frame=19", "frame=0"),
            ("revision=3", "revision=2"),
            (
                "generation=18446744073709551612",
                "generation=18446744073709551613",
            ),
            ("item=2", "item=3"),
            ("bone=32", "bone=33"),
            ("world=8", "world=9"),
            ("0.001", "0.002"),
            ("[0,0,0,1]", "[0,0,1,0]"),
            ("[1,1,1]", "[1,1,0.9]"),
        ] {
            assert!(
                observed(&readback.replace(before, after)).is_err(),
                "{before}"
            );
        }
        assert!(ranged(log, 1..=1, 0.).is_err());
        let control = log.replace("0.025]", "0.02]");
        assert!(ranged(&control, 1..=1, 0.).is_ok());
        assert!(ranged(&control, 1..=1, 5.).is_err());
        for (key, replacement) in [
            ("output_xyz=[0,0,0.025]", "output_xyz=[0,0.005,0.02]"),
            ("output_xyz=", "output_xyz=[0,0,0.025] output_xyz="),
            ("input_xyz=", "wrong_input_xyz="),
            ("socket_xyz=", ""),
            ("input_q=", ""),
            ("output_q=[0,0,0,1]", "output_q=[0,0,1,0]"),
            ("input_size=1", "input_size=NaN"),
            ("output_size=1", "output_size=1.01"),
            ("scale=1", "scale=0.99"),
            ("installed=true", "installed=false"),
            ("published=true", "published=false"),
            ("role=other", "role=shield"),
            ("view=World", "view=Inventory"),
            ("total=1", "total=2"),
        ] {
            assert!(
                ranged(&log.replace(key, replacement), 1..=1, 5.).is_err(),
                "{key}"
            );
        }
        let first = log.replace("total=1", "total=2");
        let next = first.replace("index=0", "index=1");
        let pair = format!("{first}\n{next}");
        assert!(ranged(&pair, 1..=2, 5.).is_err());
        let other = next.replace("slot=2", "slot=3");
        assert!(ranged(&format!("{first}\n{other}"), 1..=2, 5.).is_ok());
        for broken in [
            other.replace("world=8", "world=9"),
            other.replace("revision=3", "revision=4"),
            other.replace("owner=a", "owner=b"),
            other.replace("published=true", "published=false"),
        ] {
            assert!(ranged(&format!("{first}\n{broken}"), 1..=2, 5.).is_err());
        }
    }

    fn offset(layout: u64, revision: u64) -> String {
        let base = layout as f64 / 100.;
        let z = base + 0.005;
        stage(layout, revision)
            .replace("baseline=[0,0,0]", &format!("baseline=[0,0,{base}]"))
            .replacen(
                "joint position=[0,0,0]",
                &format!("joint position=[0,0,{z}]"),
                1,
            )
            .replacen(
                "joint position=[0,0,0]",
                &format!("joint position=[0,0,{base}]"),
                1,
            )
    }

    #[test]
    fn a_moving_baseline_is_corrected_once_and_only_on_the_main_hand() {
        let log = (1..=10).map(|n| offset(n, 1)).collect::<String>();
        let result = corrections(&log, 1..=30).unwrap();
        assert_eq!(result["passes"], json!([10, 10]));
        assert_eq!(
            result["identities"][1]["generation"],
            "18446744073709551613"
        );
        for bad in [
            log.replacen("0.015]", "0.02]", 1),
            log.replacen("joint position=[0,0,0.01]", "joint position=[0,0,0.015]", 1),
            log.replacen("owner=a", "owner=b", 2),
            log.replacen("bone=32", "bone=9", 1),
            log.replacen("scale=1", "scale=1.1", 2),
            log.replacen("selection=contact", "selection=previous", 1),
            log.replacen("result=Some(solved)", "result=None", 1),
            log.replacen("facing=[0,0,0,1]", "facing=[0,0,1,0]", 1),
            log.replacen("display=42", "display=43", 1),
            log.replacen("item=3", "item=2", 1),
            log.replacen("18446744073709551613", "18446744073709551614", 1),
            log.replacen("revision=1", "revision=2", 3),
            log.replacen("installed=true", "installed=false", 2),
            log.replacen("published=true", "published=false", 3),
        ] {
            assert!(corrections(&bad, 1..=30).is_err());
        }
        assert!(corrections(&log, 1..=29).is_err());
        assert!(corrections(&log, 2..=30).is_err());
    }

    #[test]
    fn separates_displacement_control_drift_and_missing_measurements() {
        let b = stage(2, 2)
            .replacen("position=[0,0,0]", "position=[0,0,0.04]", 1)
            .replacen("position=[0,0,0]", "position=[0.002,0,0]", 1)
            .replacen(
                "selection=contact reason=surface result=Some(solved)",
                "selection=estimate reason=deadline result=None",
                1,
            );
        let value = three(&b).unwrap();
        assert_eq!(value["shield_against_controls"][0]["residual_mm"], 0.);
        assert_eq!(value["crossbows"][0]["delta_mm"][0], 2.);
        assert_eq!(value["crossbows"][1]["control_drift_mm"], 0.);
        assert_eq!(value["both_solvers_reported"], json!([true, false, true]));
        assert_eq!(angle([0., 0., 0., 1.], [0., 0., 0., -1.]), 0.);
        assert_eq!(value["identities"][1]["item"], "2");
        assert_eq!(value["identities"][2]["item"], "3");
        assert_eq!(value["same_measured_meshes"], true);
        for mesh in ["0", "44"] {
            let sample = b.replacen("mesh=3", &format!("mesh={mesh}"), 1);
            assert_eq!(three(&sample).unwrap()["same_measured_meshes"], false);
        }
    }

    #[test]
    fn moving_anchor_does_not_mask_a_depth_error_or_an_intermediate_bad_fit() {
        let a = stage(1, 1);
        let b = stage(3, 2)
            .replacen("position=[0,0,0]", "position=[0.01,-0.02,0.04]", 1)
            .replace("anchor=[0,0,0]", "anchor=[0.01,-0.02,0.03]");
        let bad = b
            .replace("-0.02,0.04]", "-0.02,0.05]")
            .replace("layout=3", "layout=2");
        let c = stage(4, 3)
            .replacen("position=[0,0,0]", "position=[0.02,0,0]", 1)
            .replace("anchor=[0,0,0]", "anchor=[0.02,0,-0.03]");
        let report = compare(
            &format!("{a}{bad}{b}{c}"),
            [1..=3, 4..=9, 10..=12],
            false,
            None,
        )
        .unwrap();
        assert_eq!(report["shield_control_drift_mm"], 20.);
        let shifted = &report["shield_relative_to_anchor_xy"][1];
        for i in 0..2 {
            let err = shifted[0]["against_controls"][i]["residual_mm"]
                .as_f64()
                .unwrap();
            assert!((err - 10.).abs() < 1e-9);
            assert_eq!(shifted[1]["against_controls"][i]["residual_mm"], 0.);
        }
    }

    #[test]
    fn rejects_mixed_views_equipment_owners_and_reloads() {
        let b = stage(2, 2);
        for bad in [
            b.replace("anchor=", "absent="),
            b.replace("World", "Photo"),
            b.replace("owner=a", "owner=b"),
            b.replace("model=s", "model=t"),
            b.replace("slot=3", "slot=2"),
            b.replace("role=shield", "role=other"),
            b.replace("sheath=Shield", "sheath=Dagger"),
            b.replacen("role=hand", "role=other", 1),
            b.replace("item=3", "item=2"),
            b.replace("item=3", "item=02"),
            b.replace(
                "generation=18446744073709551613",
                "generation=18446744073709551612",
            ),
            b.replace("display=43", "display=42"),
            b.replace("display=43", "display=99"),
            b.replace("skeleton=51", "skeleton=52"),
            b.replace(
                "generation=18446744073709551613",
                "generation=18446744073709551614",
            ),
            b.replace(
                "generation=18446744073709551613",
                "generation=18446744073709551616",
            ),
            b.replace("generation=18446744073709551613", "generation=0"),
            b.replace("world=8", "world=9"),
            b.replace("entity=7", "entity=8"),
            b.replace("revision=2", "revision=1"),
            b.replace("revision=2", "revision=4"),
            b.replacen("revision=2", "revision=5", 1),
            b.replacen("item=1", "item=1 item=2", 1),
            b.replace("index=2", "index=1"),
            b.replace("layout=2", "layout=4"),
            b.replacen("layout=2", "layout=1", 1),
            format!("1 Journal run=4\n{b}"),
            format!("1 Campaign enter generation=3\n{b}"),
        ] {
            assert!(three(&bad).is_err(), "accepted {bad}");
        }
        assert!(compare(&b.repeat(3), [1..=3, 3..=6, 7..=9], false, None).is_err());
        assert!(range("0:1").is_none());
    }

    #[test]
    fn refuses_to_hide_a_lost_row_or_revoked_fit_behind_a_valid_pass() {
        let b = stage(2, 2);
        let valid = stage(3, 2);
        for bad in [
            b.lines().take(2).collect::<Vec<_>>().join("\n") + "\n",
            b.replacen("installed=true", "installed=false", 1),
            b.replace("published=true", "published=false"),
            b.replace("item=2", "item=99"),
            b.replace("revision=2", "revision=5"),
            b.replace("layout=2", "layout=3"),
            b.replace("index=1", "index=0"),
        ] {
            assert!(three(&format!("{bad}{valid}")).is_err(), "accepted {bad}");
        }
    }
}

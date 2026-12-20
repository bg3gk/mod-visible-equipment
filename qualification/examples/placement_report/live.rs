//! Match developer receipts to layout passes selected by the clearance check.
//! Host and provider world counters are independent. Handler generations and
//! service revisions also advance independently.

use super::{Row, Samples, collect, ms, sha256};
use serde_json::{Value, json};
use std::{collections::BTreeMap, ffi::OsString, fs};

type Result<T> = std::result::Result<T, &'static str>;

fn id(v: &Value) -> Result<u64> {
    v.as_u64()
        .filter(|&n| n != 0)
        .ok_or("missing event identifier or clock")
}

fn decimal(v: &Value) -> Result<u64> {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .filter(|&n| n != 0)
        .ok_or("missing clearance identifier")
}

#[derive(Default)]
struct Trace<'a> {
    queued: Vec<&'a Value>,
    receipts: BTreeMap<&'a str, &'a Value>,
    fits: BTreeMap<u64, &'a Value>,
}

fn scope(event: &Value, proof: &Value) -> Result<()> {
    if id(&event["epoch"])? != decimal(&proof["epoch"])?
        || id(&event["world"])? != decimal(&proof["world"])?
        || id(&event["equipmentWorld"])? != decimal(&proof["equipmentWorld"])?
        || id(&event["sequence"])? < id(&event["epoch"])?
        || event["details"].get("truncated").is_some()
    {
        return Err("stale, incomplete or cross-world event");
    }
    Ok(())
}

fn trace<'a>(rows: &'a [Value], proof: &Value) -> Result<Trace<'a>> {
    let session = proof["session"]
        .as_str()
        .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("missing session")?;
    let mut stream = Trace::default();
    let mut identity = None;
    let mut watching = false;
    let mut through = 0;
    for row in rows {
        let result = row.get("result").ok_or("missing developer result")?;
        if row.get("error").is_some() || result.get("error").is_some() {
            return Err("failed developer command");
        }
        if let Some(game) = result.get("connected") {
            if identity.replace(game).is_some()
                || game["session"] != session
                || !game["image"].as_str().is_some_and(sha256)
                || game["renderer"].as_str().is_none_or(str::is_empty)
                || game["profile"].as_str().is_none_or(str::is_empty)
            {
                return Err("incomplete or changed game identity");
            }
            for key in ["pid", "created", "build"] {
                id(&game[key])?;
            }
        }
        if identity.is_none()
            || result
                .get("identity")
                .is_some_and(|game| Some(game) != identity)
        {
            return Err("unbound developer stream");
        }
        if result["event"] == "queued" && result["details"]["operation"] == "reload" {
            scope(result, proof)?;
            let ticket = format!("{session}-{}", id(&result["sequence"])?);
            if !watching
                || result["details"]["ticket"] != ticket
                || result["details"]["target"] != proof["handler"]
            {
                return Err("unobserved or mismatched reload target");
            }
            stream.queued.push(result);
        }
        if result["event"] == "action" && result["receipt"]["event"] == "reload" {
            let receipt = &result["receipt"];
            scope(receipt, proof)?;
            let ticket = receipt["details"]["ticket"]
                .as_str()
                .ok_or("missing reload ticket")?;
            if stream
                .queued
                .last()
                .is_none_or(|q| q["details"]["ticket"] != ticket)
                || receipt["details"]["committed"] != true
                || stream.receipts.insert(ticket, receipt).is_some()
            {
                return Err("failed or duplicate reload");
            }
        }
        let batch = if result["event"] == "rust" {
            &result["result"]
        } else {
            result
        };
        if result["event"] == "rust"
            || batch.get("deliveries").is_some()
            || batch.get("lost").is_some()
        {
            let end = id(&batch["through"])?;
            if batch["lost"] != 0
                || batch["gap"] != false
                || id(&batch["epoch"])? != decimal(&proof["epoch"])?
                || end < through
            {
                return Err("incomplete or stale developer batch");
            }
            if batch["value"]["subscribed"] == "fit" {
                watching = true;
            }
            for delivery in batch["deliveries"]
                .as_array()
                .ok_or("missing developer deliveries")?
            {
                let event = &delivery["value"];
                let seq = id(&delivery["sequence"])?;
                if delivery.get("error").is_some()
                    || seq <= through
                    || seq > end
                    || event["sequence"] != seq
                {
                    return Err("unordered or failed delivery");
                }
                through = seq;
                if event["event"] == "fit" {
                    scope(event, proof)?;
                    if !watching || event["details"]["omitted"] != 0 {
                        return Err("incomplete fit event");
                    }
                    stream.fits.insert(seq, event);
                }
            }
            through = end;
        }
    }
    if stream.queued.len() != 3 || stream.receipts.len() != 3 {
        return Err("expected three queued and committed replacements");
    }
    Ok(stream)
}

// Clearance validates the original transforms, installed sockets and actor.
// Match its selected layout and readbacks to the exact receipt used here.
fn poses(clearance: &Value, pass: &Value, mm: usize) -> Result<()> {
    let placements = clearance["placements"]
        .as_array()
        .ok_or("missing clearance placements")?;
    for (slot, role) in [("1", "shield"), ("2", "hand"), ("3", "hand")] {
        let pose = placements
            .iter()
            .find(|p| p["layout"] == pass["layout"] && p["slot"] == slot)
            .ok_or("missing selected attachment")?;
        if pose["role"] != role
            || pose["revision"] != pass["revision"]
            || pose["identity"]["world"] != clearance["shield_deliveries"]["equipmentWorld"]
            || id(&pose["socket_readback"]["line"])? <= id(&pose["fit"])?
        {
            return Err("missing socket observation for selected pose");
        }
        if slot == "1"
            && (pose["fit"] != pass["shield_line"]
                || pose["translation_mm"][2]
                    .as_f64()
                    .is_none_or(|z| (z - mm as f64).abs() > 0.001))
        {
            return Err("shield pose disagrees with selected pass");
        }
    }
    Ok(())
}

fn verify(driver: &[Row], dev: &[Value], clearance: &Value) -> Result<String> {
    let proof = &clearance["shield_deliveries"];
    if driver.len() < 3
        || driver[0].parts != 1
        || proof["handler"] != driver[0].guests[0].id
        || proof["provider"]["package"] != "gwynerva/visible-equipment"
        || clearance["complete_passes"] != json!([1, 1, 1])
        || clearance["placements"].as_array().map(Vec::len) != Some(9)
    {
        return Err("expected one guest and three complete shield passes");
    }
    let stream = trace(dev, proof)?;
    let passes = proof["deliveries"]
        .as_array()
        .filter(|p| p.len() == 3)
        .ok_or("missing shield deliveries")?;
    let mut report = String::from(
        "Elapsed QPC time in ms from the queued reload to the Host receipt and the selected shield fit. These timestamps leave the commit instant and visible frame unknown.\n\n| Stage | Z mm | Revision | Generation | Fit sequence | Receipt ms | Fit ms |\n|---|---:|---:|---:|---:|---:|---:|\n",
    );
    let mut last_sequence = 0;
    let mut last_time = 0;
    let mut last_revision = 0;
    let mut last_generation = 0;
    for (i, row) in [&driver[0], &driver[2], &driver[0]].into_iter().enumerate() {
        let pass = &passes[i];
        let queue = stream.queued[i];
        let ticket = queue["details"]["ticket"]
            .as_str()
            .ok_or("missing queued ticket")?;
        let receipt = stream
            .receipts
            .get(ticket)
            .ok_or("missing matching commit receipt")?;
        let seq = decimal(&pass["sequence"])?;
        let fit = stream.fits.get(&seq).ok_or("missing selected shield fit")?;
        let details = &fit["details"];
        let revision = decimal(&pass["revision"])?;
        let generation = decimal(&pass["handler_generation"])?;
        let queue_seq = id(&queue["sequence"])?;
        let ack_seq = id(&receipt["sequence"])?;
        let start = id(&queue["qpc_100ns"])?;
        let ack = id(&receipt["qpc_100ns"])?;
        let fitted = id(&fit["qpc_100ns"])?;
        if pass["stage"] != i + 1
            || queue_seq <= last_sequence
            || queue_seq >= seq.min(ack_seq)
            || seq == ack_seq
            || start < last_time
            || start > ack.min(fitted)
            || revision <= last_revision
            || generation <= last_generation
            || receipt["details"]["revision"] != revision
            || details["revision"] != revision
        {
            return Err("mismatched reload revision, generation or event order");
        }
        let expected = &row.guests[0];
        let [reply] = details["replies"]
            .as_array()
            .ok_or("missing replies")?
            .as_slice()
        else {
            return Err("expected one fit handler");
        };
        if details["phase"] != "fit"
            || details["records"] != 1
            || details["operation"]["operation"] != "gwynerva/visible-equipment/placement.adjust"
            || details["operation"]["generation"] != 1
            || details["provider"]["package"] != proof["provider"]["package"]
            || details["provider"]["generation"] != decimal(&proof["provider"]["generation"])?
            || !pass["request_sha256"].as_str().is_some_and(sha256)
            || details["request_sha256"] != pass["request_sha256"]
            || stream
                .fits
                .values()
                .filter(|f| f["details"]["request_sha256"] == pass["request_sha256"])
                .count()
                != 1
            || reply["package"] != expected.id
            || reply["generation"] != generation
            || reply["response_sha256"] != expected.response_sha256
            || pass["response_sha256"] != expected.response_sha256
        {
            return Err("shield delivery does not match the driver and clearance");
        }
        poses(clearance, pass, row.shield_mm)?;
        report.push_str(&format!(
            "| {} | {} | {revision} | {generation} | {seq} | {:.3} | {:.3} |\n",
            row.folder,
            row.shield_mm,
            ms(ack - start),
            ms(fitted - start)
        ));
        last_sequence = seq.max(ack_seq);
        last_time = ack.max(fitted);
        last_revision = revision;
        last_generation = generation;
    }
    Ok(report)
}

pub(super) fn run(args: &[OsString]) -> std::result::Result<(), String> {
    let [driver, dev, clearance] = args else {
        return Err("expected --live DRIVER.jsonl DEV.jsonl CLEARANCE.json".into());
    };
    let read = |path: &OsString| {
        fs::read_to_string(path)
            .map(|s| s.trim_start_matches('\u{feff}').to_owned())
            .map_err(|e| e.to_string())
    };
    let rows = collect(&read(driver)?, &mut Samples::new())?;
    let stream = read(dev)?
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    let report = serde_json::from_str(&read(clearance)?).map_err(|e| e.to_string())?;
    print!("{}", verify(&rows, &stream, &report)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_deliveries_in_the_bound_game_count() {
        let session = "a".repeat(32);
        let proof = json!({"session":session, "epoch":"5", "world":"6", "equipmentWorld":"8", "handler":"example/scale-0"});
        let mut rows = vec![
            json!({"result":{"connected":{"profile":"sample","session":session,"pid":7,"created":u64::MAX,
                "image":"c".repeat(64),"build":1,"renderer":"sample"}}}),
            json!({"result":{"through":9,"epoch":5,"gap":false,"lost":0,"deliveries":[],"value":{"subscribed":"fit"}}}),
        ];
        for seq in [10, 20, 30] {
            let ticket = format!("{session}-{seq}");
            rows.extend([
                json!({"result":{"event":"queued","epoch":5,"world":6,"equipmentWorld":8,"sequence":seq,
                    "details":{"operation":"reload","ticket":ticket,"target":"example/scale-0"}}}),
                json!({"result":{"event":"action","receipt":{"event":"reload","sequence":seq+1,"epoch":5,
                    "world":6,"equipmentWorld":8,"details":{"committed":true,"ticket":ticket}}}}),
                json!({"result":{"event":"rust","result":{"through":seq+2,"epoch":5,"gap":false,"lost":0,
                    "deliveries":[{"sequence":seq+2,"value":{"event":"fit","sequence":seq+2,
                        "epoch":5,"world":6,"equipmentWorld":8,"details":{"omitted":0}}}]}}}),
            ]);
        }
        assert_eq!(trace(&rows, &proof).unwrap().fits.len(), 3);
        for (field, invalid) in [
            ("/3/result/receipt/details/ticket", json!("unrelated")),
            ("/4/result/result/gap", json!(true)),
            ("/4/result/result/lost", json!(1)),
            ("/4/result/result/deliveries/0/sequence", json!(13)),
            ("/4/result/result/deliveries/0/value/world", json!(1)),
            (
                "/4/result/result/deliveries/0/value/equipmentWorld",
                json!(1),
            ),
            (
                "/4/result/result/deliveries/0/value/details/omitted",
                json!(1),
            ),
        ] {
            let mut changed = json!(rows);
            *changed.pointer_mut(field).unwrap() = invalid;
            assert!(
                trace(changed.as_array().unwrap(), &proof).is_err(),
                "{field}"
            );
        }
    }
}

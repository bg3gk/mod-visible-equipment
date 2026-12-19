//! Match the shield request and response bytes at the two ends of a
//! synchronous fit. This cannot establish which proposals were applied.
use super::{Pass, field, token};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, &'static str>;

fn id(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .filter(|n| *n != 0)
        .ok_or("Missing positive receipt identifier")
}

fn digest<'a>(text: &'a str, key: &str) -> Result<&'a str> {
    field(text, key)
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Missing or malformed shield digest")
}

fn package(owner: &Value) -> Result<&str> {
    let name = owner["package"].as_str().ok_or("Missing fit package")?;
    if name.len() > 128
        || name.split('/').count() != 2
        || name.split('/').any(|part| {
            !part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                || part.split('-').any(|word| {
                    word.is_empty()
                        || !word
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                })
        })
    {
        return Err("Invalid fit package");
    }
    Ok(name)
}

// Keep only selected requests. Results windows can overlap each other and
// the deliveries of a live Rust handler. Only the same event may recur.
#[derive(Default)]
struct Evidence<'a> {
    events: BTreeMap<&'a str, Option<Value>>,
    sequences: BTreeMap<u64, Option<&'a str>>,
    identity: Option<Value>,
}

impl Evidence<'_> {
    fn identify(&mut self, value: &Value) -> Result<()> {
        if !value["session"]
            .as_str()
            .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            || self.identity.get_or_insert_with(|| value.clone()) != value
        {
            return Err("Missing or changed Player identity");
        }
        Ok(())
    }

    fn read(&mut self, input: &str) -> Result<()> {
        for line in input.trim_start_matches('\u{feff}').lines() {
            let row: Value = serde_json::from_str(line).map_err(|_| "Invalid gatekit-dev JSONL")?;
            let result = &row["result"];
            if let Some(connected) = result.get("connected") {
                self.identify(connected)?;
            }
            if let Some(events) = result.get("events") {
                self.identify(&result["identity"])?;
                for event in events.as_array().ok_or("Invalid results events")? {
                    self.check(event, result, None)?;
                }
            }
            // Notifications nest the console reply. A command can also
            // drain pending events directly into its own reply.
            let batch = if result["event"] == "rust" {
                &result["result"]
            } else {
                result
            };
            if let Some(deliveries) = batch.get("deliveries") {
                for delivery in deliveries.as_array().ok_or("Invalid Rust deliveries")? {
                    self.check(&delivery["value"], batch, Some(delivery))?;
                }
            }
        }
        Ok(())
    }

    fn check(&mut self, event: &Value, batch: &Value, delivery: Option<&Value>) -> Result<()> {
        if event["event"] != "fit" {
            return Ok(());
        }
        let sequence = id(&event["sequence"])?;
        let selected = event["details"]["request_sha256"]
            .as_str()
            .and_then(|hash| self.events.get_key_value(hash).map(|(&key, _)| key));
        if *self.sequences.entry(sequence).or_insert(selected) != selected {
            return Err("One fit sequence identifies different requests");
        }
        let Some(key) = selected else { return Ok(()) };
        let Some(slot) = self.events.get_mut(key) else {
            return Ok(());
        };
        if event["epoch"] != batch["epoch"] || sequence < id(&event["epoch"])? {
            return Err("Stale fit event");
        }
        if let Some(row) = delivery {
            if row["sequence"] != sequence
                || row.get("error").is_some()
                || sequence > id(&batch["through"])?
                || batch["gap"] != false
                || batch["lost"] != 0
            {
                return Err("Incomplete or mismatched Rust delivery");
            }
        } else if event["world"] != batch["world"]
            || event["equipmentWorld"] != batch["equipmentWorld"]
            || sequence > id(&batch["sequence"])?
            || (!batch["omittedThrough"].is_null() && sequence <= id(&batch["omittedThrough"])?)
        {
            return Err("Fit outside the current results window or world");
        } else if ["gap", "next", "through", "more"]
            .iter()
            .any(|key| batch.get(*key).is_some())
        {
            // A page can end before its pinned upper bound. Only the
            // scanned prefix is evidence for this particular receipt.
            let next = id(&batch["next"])?;
            let through = id(&batch["through"])?;
            if batch["gap"] != false
                || sequence > next
                || next > through
                || through > id(&batch["sequence"])?
                || batch["more"].as_bool() != Some(next < through)
            {
                return Err("Incomplete or inconsistent fit results page");
            }
        }
        if slot.get_or_insert_with(|| event.clone()) != event {
            return Err("Conflicting receipts for one shield request");
        }
        Ok(())
    }
}

pub(super) fn verify(sections: &[Vec<Pass<'_>>], input: &str) -> Result<Value> {
    let mut evidence = Evidence::default();
    for pass in sections.iter().flatten() {
        let request = digest(pass.poses[0].text, "request_sha256=")?;
        if evidence.events.insert(request, None).is_some() {
            return Err("Shield request reused across publications");
        }
    }
    evidence.read(input)?;
    let identity = evidence
        .identity
        .as_ref()
        .ok_or("Include the gatekit-dev connection or results with the Player identity")?;

    let mut scope = None;
    let mut previous_pass = 0;
    let mut previous_event = 0;
    let mut previous_generation = 0;
    let mut deliveries = Vec::new();
    for (stage, passes) in sections.iter().enumerate() {
        let mut generation = None;
        for pass in passes {
            let shield = &pass.poses[0];
            let text = shield.text;
            let request = digest(text, "request_sha256=")?;
            let response = digest(text, "response_0_sha256=")?;
            let serial = token(text, "pass=")
                .and_then(|n| n.parse::<u64>().ok())
                .ok_or("Missing shield pass")?;
            if serial <= previous_pass
                || field(text, "replies=") != Some("1")
                || text.split_ascii_whitespace().any(|s| {
                    s.starts_with("exchange=")
                        || (s.starts_with("response_") && !s.starts_with("response_0_sha256="))
                })
            {
                return Err("Expected a new shield pass and exactly one delivered reply");
            }
            previous_pass = serial;
            let event = evidence.events[request]
                .as_ref()
                .ok_or("Missing shield fit receipt")?;
            let sequence = id(&event["sequence"])?;
            let details = &event["details"];
            let provider = &details["provider"];
            let supplier = package(provider)?;
            let operation = &details["operation"];
            if sequence <= previous_event
                || id(&event["equipmentWorld"])?.to_string() != shield.key.world
                || id(&details["revision"])?.to_string() != shield.revision
                || details["phase"] != "fit"
                || details["records"] != 1
                || details["omitted"] != 0
                || details.get("truncated").is_some()
                || operation["operation"] != format!("{supplier}/placement.adjust")
                || operation["generation"] != 1
            {
                return Err("Shield receipt does not match the world, order, service or revision");
            }
            previous_event = sequence;
            let [reply] = details["replies"]
                .as_array()
                .ok_or("Missing fit replies")?
                .as_slice()
            else {
                return Err("Expected exactly one Host fit reply");
            };
            let handler = package(reply)?;
            let current = id(&reply["generation"])?;
            if reply["response_sha256"] != response
                || current <= previous_generation
                || *generation.get_or_insert(current) != current
            {
                return Err("Unexpected response or handler generation for the shield stage");
            }
            // The Host and equipment provider have independent world counters.
            let identity = (
                id(&event["epoch"])?,
                id(&event["world"])?,
                shield.key.world,
                supplier,
                id(&provider["generation"])?,
                handler,
            );
            if *scope.get_or_insert(identity) != identity {
                return Err("Changed world, provider or handler in shield comparison");
            }
            deliveries.push(json!({
                "stage":stage + 1, "shield_line":shield.line, "layout":pass.layout.to_string(),
                "revision":shield.revision, "pass":serial.to_string(), "sequence":sequence.to_string(),
                "request_sha256":request, "response_sha256":response, "handler_generation":current.to_string()
            }));
        }
        previous_generation = generation.ok_or("Missing shield stage")?;
    }
    let (epoch, world, equipment, provider, generation, handler) =
        scope.ok_or("No shield requests")?;
    Ok(json!({
        "session":identity["session"],
        "epoch":epoch.to_string(), "world":world.to_string(), "equipmentWorld":equipment,
        "provider":{"package":provider,"generation":generation.to_string()},
        "handler":handler, "deliveries":deliveries
    }))
}

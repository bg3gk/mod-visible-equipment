//! Emit one campaign UUID per line for the GateKit save comparison.
use std::{collections::BTreeSet, env, fs, io};

fn uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        && id != "00000000-0000-0000-0000-000000000000"
}

fn campaigns(settings: &str) -> BTreeSet<String> {
    settings
        .split(|c: char| !c.is_ascii_hexdigit() && c != '-' && c != '/')
        .filter_map(|word| word.split_once('/'))
        .filter(|(campaign, actor)| uuid(campaign) && uuid(actor))
        .map(|(campaign, _)| campaign.to_ascii_lowercase())
        .collect()
}

fn main() -> io::Result<()> {
    let settings = env::args_os()
        .nth(1)
        .ok_or_else(|| io::Error::other("Expected settings.toml"))?;
    for id in campaigns(&fs::read_to_string(settings)?) {
        println!("{id}");
    }
    Ok(())
}

#[test]
fn requires_a_campaign_and_actor_pair() {
    let key = "12345678-1234-1234-1234-123456789012";
    assert_eq!(
        campaigns(&format!(
            "[profile.\"{key}/{key}\"]\n\"{key}/invalid\"=true"
        ))
        .len(),
        1
    );
    assert!(!uuid("00000000-0000-0000-0000-000000000000"));
}

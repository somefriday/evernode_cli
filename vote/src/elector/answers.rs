//! The elector's answers in words: each op it sends back, with the reason it gives.

/// An answer in words: its op, the 32 bits after its query id, and whether it bounced. A message with no
/// op is a plain transfer.
pub fn words(op: Option<u32>, arg: Option<u32>, bounced: bool) -> String {
    if bounced {
        return "bounces it".into();
    }
    let Some(op) = op else { return "sends a transfer".into() };
    let reason = |words: &[&str]| arg.and_then(|r| words.get(r as usize).copied()).map(|w| format!(": {w}")).unwrap_or_default();
    match op {
        0xee6f454c => format!(
            "returns the stake{}",
            reason(&["no election open, or not from the masterchain", "a wrong signature", "below 1/4096 of the total", "another election", "the key bid from another wallet", "below the minimum stake", "max_factor below 1"])
        ),
        0xf374484c => "confirms the stake".into(),
        0xf96f7324 => "sends the credit".into(),
        0xfffffffe => "refuses it".into(),
        0xffffffff => "answers unknown or refused".into(),
        0xce436f64 => "confirms the upgrade".into(),
        0xf2676350 => "accepts the complaint".into(),
        0xf2676351..=0xf2676359 => {
            let words = ["", "not from the masterchain", "the election not found", "an invalid complaint", "expired", "not enough money", "no such validator", "the fine above the stake", "the fine not above the price", "already filed"];
            format!("refuses the complaint: {}", words[(op - 0xf2676350) as usize])
        }
        0xd674523d => "ignores the vote: the complaint already decided".into(),
        0xd674523e => "refuses the vote: the election not found".into(),
        0xd674523f => "refuses the vote: the complaint not found".into(),
        0xd6745240 => "answers voted already".into(),
        0xd6745241 => "registers the vote".into(),
        0xd6745242 => "registers the vote and accepts the complaint".into(),
        0x4e565354 => "sends the set to the config contract".into(),
        op => format!("sends op 0x{op:08x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_reads_as_words() {
        assert_eq!(words(Some(0xf2676355), None, false), "refuses the complaint: not enough money");
        assert_eq!(words(Some(0xee6f454c), Some(5), false), "returns the stake: below the minimum stake");
        assert_eq!(words(None, None, false), "sends a transfer");
        assert_eq!(words(Some(0xd6745242), None, true), "bounces it");
    }
}

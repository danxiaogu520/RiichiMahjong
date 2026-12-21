use riichi_mahjong::import;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let record = import::parse(include_bytes!(
        "../tests/fixtures/replay/tenhou-four-player-finished.json"
    ))?;
    // Use the stored rules. Supply Some(config) when you know the exact rules.
    let audit = record.audit(None)?;
    println!(
        "{:?} over {} rounds, {} unchecked decisions",
        audit.verification_status(),
        audit.rounds.len(),
        audit.legality_gaps().count()
    );
    // Missing evidence is acceptable here. Use audit_verified to require full proof.
    record.audit_strict(None)?;
    Ok(())
}

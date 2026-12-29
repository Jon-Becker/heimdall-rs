//! Read one hex runtime per line and emit one JSON layout per line.

use heimdall_layout::analyze;
use std::io::{self, BufRead, Write};

fn main() -> eyre::Result<()> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let bytes = alloy::hex::decode(line?.trim())?;
        writeln!(output, "{}", serde_json::to_string(&analyze(&bytes))?)?;
    }
    Ok(())
}

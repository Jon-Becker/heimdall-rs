//! Read one hex runtime per line and emit one JSON layout per line.

use clap::Parser;
use heimdall_layout::{analyze, LayoutView};
use std::io::{self, BufRead, Write};

#[derive(Parser)]
struct Args {
    #[clap(long, value_enum, default_value_t)]
    view: LayoutView,
}

fn main() -> eyre::Result<()> {
    let args = Args::parse();
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let bytes = alloy::hex::decode(line?.trim())?;
        let result = analyze(&bytes);
        let json = match args.view {
            LayoutView::Observed => serde_json::to_string(&result)?,
            LayoutView::Fields => serde_json::to_string(&result.fields())?,
        };
        writeln!(output, "{json}")?;
    }
    Ok(())
}

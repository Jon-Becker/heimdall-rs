use crate::output::build_output_path;
use alloy::primitives::Address;
use eyre::{Result, WrapErr};
use heimdall_common::utils::io::file::write_file;
use heimdall_core::heimdall_layout::{layout, LayoutArgs, LayoutView};
use std::io::{self, Write};

pub(super) async fn run(args: LayoutArgs, view: LayoutView) -> Result<()> {
    let json = args.json;
    let path = if args.output == "print" {
        None
    } else {
        let extension = if json { "json" } else { "txt" };
        let prefix = if args.name.is_empty() { String::new() } else { format!("{}-", args.name) };
        let filename = format!("{prefix}layout.{extension}");
        // A 32-byte runtime is local bytecode, even though it also parses as a transaction hash.
        let target = if args.target.parse::<Address>().is_ok() { &args.target[..] } else { "" };
        Some(build_output_path(&args.output, target, &args.rpc_url, &filename).await?)
    };
    let result = layout(args).await.wrap_err("failed to infer storage layout")?;
    let output = match view {
        LayoutView::Observed => render(&result, json)?,
        LayoutView::Fields => render(&result.fields(), json)?,
    };
    if let Some(path) = path {
        write_file(&path, &output).wrap_err("failed to write storage layout")?;
    } else {
        writeln!(io::stdout().lock(), "{}", output.trim_end())?;
    }
    Ok(())
}

fn render(result: &(impl serde::Serialize + std::fmt::Display), json: bool) -> Result<String> {
    Ok(if json { serde_json::to_string_pretty(result)? } else { result.to_string() })
}

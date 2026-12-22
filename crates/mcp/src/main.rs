use clap::Parser;
use minductor_mcp::{run, McpOptions};

#[derive(Parser)]
#[command(
    name = "minductor-mcp",
    about = "Minductor MCP server (stdio or Streamable HTTP)"
)]
struct Cli {
    #[command(flatten)]
    opts: McpOptions,
}

fn main() {
    let cli = Cli::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");
    if let Err(err) = runtime.block_on(run(cli.opts)) {
        eprintln!("[minductor-mcp] fatal: {err:#}");
        std::process::exit(1);
    }
}

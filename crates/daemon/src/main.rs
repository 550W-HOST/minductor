use minductor_daemon::{run_daemon, DaemonOptions};
use std::path::PathBuf;

fn main() {
    let mut opts = DaemonOptions::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bind" => {
                if let Some(v) = args.get(i + 1) {
                    opts.bind = v.clone();
                    i += 1;
                }
            }
            "--port" => {
                if let Some(v) = args.get(i + 1) {
                    if let Ok(p) = v.parse() {
                        opts.port = p;
                    }
                    i += 1;
                }
            }
            "--discovery" => {
                if let Some(v) = args.get(i + 1) {
                    opts.discovery_path = PathBuf::from(v);
                    i += 1;
                }
            }
            "--read-only" => {
                opts.read_only = true;
            }
            "--rate-limit" => {
                if let Some(v) = args.get(i + 1) {
                    opts.rate_limit = Some(v.clone());
                    i += 1;
                }
            }
            "--bridges" => {
                if let Some(v) = args.get(i + 1) {
                    opts.bridges = v
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                        .collect();
                    i += 1;
                }
            }
            "--bridges-dir" => {
                if let Some(v) = args.get(i + 1) {
                    opts.bridges_dir = Some(PathBuf::from(v));
                    i += 1;
                }
            }
            "--bridge-refresh-ms" => {
                if let Some(v) = args.get(i + 1) {
                    if let Ok(ms) = v.parse::<u64>() {
                        opts.bridge_refresh_ms = ms.clamp(200, 60000);
                    }
                    i += 1;
                }
            }
            "--scoped-tokens" => {
                if let Some(v) = args.get(i + 1) {
                    opts.scoped_tokens = Some(v.clone());
                    i += 1;
                }
            }
            "--help" | "-h" => {
                println!("Usage: minductord [--bind ADDR] [--port PORT] [--discovery PATH] [--read-only] [--rate-limit N/S] [--bridges A,B] [--scoped-tokens JSON|FILE]");
                return;
            }
            _ => {}
        }
        i += 1;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");
    if let Err(err) = runtime.block_on(run_daemon(opts)) {
        eprintln!("[minductord] fatal: {err:#}");
        std::process::exit(1);
    }
}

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
            "--help" | "-h" => {
                println!("Usage: minductord [--bind ADDR] [--port PORT] [--discovery PATH]");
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

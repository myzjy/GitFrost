//! Throwaway timing harness for the history cache and the commit-graph file.
//!
//! `cargo run --release --example history_bench -- <repo> [pages]`
//! `cargo run --release --example history_bench -- <repo> --deep <offset> <repeats>`

use std::path::Path;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let repo = args.first().cloned().unwrap_or_else(|| ".".to_string());
    let path = Path::new(&repo);

    let status = gitfrost_git::commit_graph_status(path).expect("status failed");
    println!(
        "commit-graph: present={} split={} commits={} size={}",
        status.present, status.split_chain, status.commits, status.size_bytes
    );

    if args.get(1).map(String::as_str) == Some("--deep") {
        let offset: usize = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
        for run in 0..3 {
            let start = Instant::now();
            let page = gitfrost_git::history_page(path, offset, 200).expect("page failed");
            println!(
                "deep {offset} run {run}: {:>7.1} ms  rows={}",
                start.elapsed().as_secs_f64() * 1000.0,
                page.commits.len()
            );
        }
        return;
    }

    let pages: usize = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(100);
    let mut total = std::time::Duration::ZERO;
    for index in 0..pages {
        let start = Instant::now();
        let page = gitfrost_git::history_page(path, index * 200, 200).expect("page failed");
        let elapsed = start.elapsed();
        total += elapsed;
        if index % 10 == 0 || index + 1 == pages {
            println!(
                "page {index:>3} (offset {:>5}): {:>7.1} ms  rows={}",
                index * 200,
                elapsed.as_secs_f64() * 1000.0,
                page.commits.len()
            );
        }
    }
    println!(
        "walked {pages} pages in {:.0} ms, mean {:.1} ms/page",
        total.as_secs_f64() * 1000.0,
        total.as_secs_f64() * 1000.0 / pages as f64
    );
}

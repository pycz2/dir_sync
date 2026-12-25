//! Times a comparison: `cargo run --release --example bench -- LEFT RIGHT`.

use std::path::PathBuf;
use std::time::Instant;

use dir_sync_core::compare::{Mode, Request, compare};
use dir_sync_core::glob::Excludes;
use dir_sync_core::hash::NoStore;
use dir_sync_core::model::Side;
use dir_sync_core::plan::Plan;
use dir_sync_core::progress::Progress;
use dir_sync_core::view::{Filter, Rows};

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (left, right) = (args.next().expect("LEFT"), args.next().expect("RIGHT"));
    let progress = Progress::default();
    let start = Instant::now();
    let tree = compare(&Request {
        left: &left,
        right: &right,
        mode: Mode::Normal,
        excludes: &Excludes::default(),
        store: &NoStore,
        progress: &progress,
    })
    .unwrap();
    println!("compare: {} nodes in {:?}", tree.len(), start.elapsed());
    let mut plan = Plan::new(tree.len());
    let start = Instant::now();
    plan.take_missing(&tree, Side::Left);
    println!("tick everything missing: {:?}", start.elapsed());
    let start = Instant::now();
    let rows = Rows::build(
        &tree,
        &plan,
        Side::Left,
        Filter::default(),
        &vec![true; tree.len()],
    );
    println!("filter: {} rows in {:?}", rows.ids.len(), start.elapsed());
}

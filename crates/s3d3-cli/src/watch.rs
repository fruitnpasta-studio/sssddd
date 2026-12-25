use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use s3d3_core::model::CompactOptions;
use s3d3_core::S3d3Engine;

#[derive(Debug, Clone)]
pub struct WatchOptions {
    pub auto_compact: bool,
    pub use_llm: bool,
    pub compact_interval_secs: u64,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            auto_compact: false,
            use_llm: false,
            compact_interval_secs: 30,
        }
    }
}

fn should_ignore_path(path: &Path) -> bool {
    for comp in path.components() {
        let name = comp.as_os_str().to_string_lossy();
        if matches!(
            name.as_ref(),
            ".git" | ".s3d3" | "target" | "node_modules" | ".godot"
        ) {
            return true;
        }
    }
    if let Some(file_name) = path.file_name().map(|f| f.to_string_lossy()) {
        if file_name == "s3d3.db"
            || file_name == "s3d3.db-journal"
            || file_name == "s3d3.db-wal"
            || file_name == "s3d3.db-shm"
        {
            return true;
        }
    }
    false
}

pub fn spawn_watch_thread(
    root: PathBuf,
    opts: WatchOptions,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        if let Err(err) = run_watch_loop(root, opts, stop) {
            eprintln!("[s3d3 watch] stopped with error: {err}");
        }
    })
}

pub fn run_watch_loop(
    root: PathBuf,
    opts: WatchOptions,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher: RecommendedWatcher = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })?;
    watcher.watch(&root, RecursiveMode::Recursive)?;

    eprintln!(
        "[s3d3 watch] watching {} (auto_compact={}, llm={}, interval={}s)",
        root.display(),
        opts.auto_compact,
        opts.use_llm,
        opts.compact_interval_secs
    );

    let mut dirty = false;
    let mut last_event = Instant::now();
    let mut last_compact = Instant::now();
    let debounce = Duration::from_millis(350);
    let compact_every = Duration::from_secs(opts.compact_interval_secs.max(1));

    while !stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Ok(event)) => {
                if event.paths.iter().any(|p| !should_ignore_path(p)) {
                    dirty = true;
                    last_event = Instant::now();
                }
            }
            Ok(Err(err)) => {
                eprintln!("[s3d3 watch] notify error: {err}");
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if dirty && last_event.elapsed() >= debounce {
            dirty = false;
            match S3d3Engine::open(&root) {
                Ok(engine) => match engine.sync(false) {
                    Ok(rep) => {
                        if rep.indexed_files > 0 || rep.removed_files > 0 {
                            eprintln!(
                                "[s3d3 watch] synced: {} indexed, {} removed ({}ms)",
                                rep.indexed_files, rep.removed_files, rep.duration_ms
                            );
                        }
                    }
                    Err(e) => eprintln!("[s3d3 watch] sync error: {e}"),
                },
                Err(e) => eprintln!("[s3d3 watch] open error: {e}"),
            }
        }

        if opts.auto_compact && last_compact.elapsed() >= compact_every {
            last_compact = Instant::now();
            match S3d3Engine::open(&root) {
                Ok(engine) => {
                    let copts = CompactOptions {
                        spec_id: None,
                        cooldown_secs: None,
                        force: false,
                    };
                    let res = if opts.use_llm {
                        engine.compact_llm(&copts)
                    } else {
                        engine.compact(&copts)
                    };
                    match res {
                        Ok(rep) => {
                            if rep.ops_compacted > 0 || rep.conflicts_found > 0 {
                                eprintln!(
                                    "[s3d3 watch] compact ({}): {} compacted, {} conflict(s)",
                                    rep.mode, rep.ops_compacted, rep.conflicts_found
                                );
                            }
                        }
                        Err(e) => eprintln!("[s3d3 watch] compact error: {e}"),
                    }
                }
                Err(e) => eprintln!("[s3d3 watch] open error: {e}"),
            }
        }
    }

    Ok(())
}

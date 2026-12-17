use chrono::{Duration, Local, NaiveDate};
use std::fs;
use std::path::Path;

fn log_name(date: NaiveDate) -> String {
    date.format("Log_%-d-%-m-%Y.log").to_string()
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fenpos-logging-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn touch(dir: &Path, name: &str) {
    fs::write(dir.join(name), "old").unwrap();
}

#[test]
fn init_writes_todays_file_and_prunes_old_ones() {
    let dir = temp_dir("init");
    let logs = dir.join("logs");
    fs::create_dir_all(&logs).unwrap();
    let today = Local::now().date_naive();
    let stale = log_name(today - Duration::days(36));
    let fresh = log_name(today - Duration::days(34));
    touch(&logs, &stale);
    touch(&logs, &fresh);
    touch(&logs, "notes.txt");

    fenpos_agent::logging::init(&logs, false).unwrap();
    fenpos_agent::logging::info("x-marker");
    fenpos_agent::logging::debug("hidden-debug");
    fenpos_agent::logging::flush();

    let body = fs::read_to_string(logs.join(log_name(today))).unwrap();
    assert!(body.contains("x-marker"), "{body}");
    assert!(body.contains("INFO"), "{body}");
    assert!(!body.contains("hidden-debug"), "{body}");
    assert!(!logs.join(&stale).exists());
    assert!(logs.join(&fresh).exists());
    assert!(logs.join("notes.txt").exists());

    fenpos_agent::logging::init(&logs, true).unwrap();
    fenpos_agent::logging::debug("shown-debug");
    fenpos_agent::logging::flush();
    let body = fs::read_to_string(logs.join(log_name(today))).unwrap();
    assert!(body.contains("shown-debug"), "{body}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prune_keeps_the_retention_boundary_and_ignores_foreign_names() {
    let dir = temp_dir("prune");
    let today = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
    let boundary = log_name(today - Duration::days(35));
    let past = log_name(today - Duration::days(36));
    touch(&dir, &boundary);
    touch(&dir, &past);
    touch(&dir, "Log_99-99-2026.log");
    touch(&dir, "Log_1-1-2020.txt");
    touch(&dir, "other.log");

    fenpos_agent::logging::prune(&dir, today, 35).unwrap();

    assert!(dir.join(&boundary).exists());
    assert!(!dir.join(&past).exists());
    assert!(dir.join("Log_99-99-2026.log").exists());
    assert!(dir.join("Log_1-1-2020.txt").exists());
    assert!(dir.join("other.log").exists());
    let _ = fs::remove_dir_all(&dir);
}

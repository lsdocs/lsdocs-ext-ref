//! The `lsdocs-ext-links` executable.
#![allow(clippy::unwrap_used)]

use std::process::Command;

#[test]
fn executable_reports_its_protocol() {
    let out = Command::new(env!("CARGO_BIN_EXE_lsdocs-ext-links"))
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let out = String::from_utf8(out.stdout).unwrap();
    assert!(out.contains("ext-links"), "{out}");
    assert!(out.contains("protocol 0.10.1"), "{out}");
}

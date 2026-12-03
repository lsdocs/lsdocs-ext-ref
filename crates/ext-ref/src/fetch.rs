//! Reading inventories: local files, and downloads kept in
//! `.lsdocs-cache/ext-ref/` for `refresh_days`.
//!
//! Nothing here fails a build: a problem is a warning, and the inventory
//! falls back to a stale cached copy or to nothing (its references then
//! end up as `missing-reference`).

use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::inventory::{self, Inventory};
use crate::settings::{Settings, Source};

/// Downloads a URL within a timeout.
pub type Fetch = dyn Fn(&str, Duration) -> Result<Vec<u8>, String> + Send + Sync;

/// The real [`Fetch`]: an HTTP(S) GET.
pub fn http_fetch(url: &str, timeout: Duration) -> Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .into();
    let mut response = agent.get(url).call().map_err(|e| e.to_string())?;
    response
        .body_mut()
        .with_config()
        .limit(MAX_INVENTORY)
        .read_to_vec()
        .map_err(|e| e.to_string())
}

/// The largest inventory downloaded (Python's is about 150 kB).
const MAX_INVENTORY: u64 = 64 * 1024 * 1024;

/// Reads the inventory `name`; returns it (empty when there is none to be
/// had) and the warnings to report.
pub fn load(
    name: &str,
    source: &Source,
    root: &Path,
    settings: &Settings,
    fetch: &Fetch,
    now: SystemTime,
) -> (Inventory, Vec<String>) {
    let mut warnings = Vec::new();
    let inv = match &source.inventory {
        Some(path) if !path.contains("://") => {
            match std::fs::read(root.join(path))
                .map_err(|e| e.to_string())
                .and_then(|b| inventory::parse(&b))
            {
                Ok(inv) => inv,
                Err(e) => {
                    warnings.push(format!("inventory `{name}`: cannot read {path}: {e}"));
                    Inventory::default()
                }
            }
        }
        _ => download(name, source, root, settings, fetch, now, &mut warnings),
    };
    match inv.skipped {
        0 => {}
        1 => warnings.push(format!(
            "inventory `{name}`: skipped 1 line that is not an entry"
        )),
        n => warnings.push(format!(
            "inventory `{name}`: skipped {n} lines that are not entries"
        )),
    }
    (inv, warnings)
}

/// A URL's inventory: the cached copy while it is fresh, else a download
/// (cached), else a stale cached copy, else nothing.
fn download(
    name: &str,
    source: &Source,
    root: &Path,
    settings: &Settings,
    fetch: &Fetch,
    now: SystemTime,
    warnings: &mut Vec<String>,
) -> Inventory {
    let cache = cache_file(root, name);
    // The cached copy, if readable, and when it was written. One that is
    // not an inventory is deleted, whatever the download does next.
    let cached = std::fs::read(&cache).ok().and_then(|bytes| {
        let Ok(inv) = inventory::parse(&bytes) else {
            if let Err(e) = std::fs::remove_file(&cache) {
                warnings.push(format!(
                    "inventory `{name}`: cannot delete the unreadable {}: {e}",
                    cache.display()
                ));
            }
            return None;
        };
        let written = std::fs::metadata(&cache).and_then(|m| m.modified()).ok()?;
        Some((inv, written))
    });
    let max_age = Duration::from_secs(settings.refresh_days.saturating_mul(24 * 60 * 60));
    if let Some((inv, written)) = &cached
        && now.duration_since(*written).unwrap_or_default() < max_age
    {
        return inv.clone();
    }

    let url = match &source.inventory {
        Some(url) => url.clone(),
        None => format!("{}/objects.inv", source.url.trim_end_matches('/')),
    };
    let fetched = fetch(&url, Duration::from_secs(settings.timeout_secs))
        .and_then(|bytes| inventory::parse(&bytes).map(|inv| (inv, bytes)));
    match (fetched, cached) {
        (Ok((inv, bytes)), _) => {
            let written = cache
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&cache, &bytes));
            if let Err(e) = written {
                warnings.push(format!(
                    "inventory `{name}`: cannot cache it in {}: {e}",
                    cache.display()
                ));
            }
            inv
        }
        (Err(e), Some((inv, written))) => {
            warnings.push(format!(
                "inventory `{name}`: download failed ({e}); using the cached copy from {}",
                date(written)
            ));
            inv
        }
        (Err(e), None) => {
            warnings.push(format!(
                "inventory `{name}`: download failed ({e}); its references will not resolve"
            ));
            Inventory::default()
        }
    }
}

/// `YYYY-MM-DD` (UTC) of a time.
fn date(t: SystemTime) -> String {
    let days = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400);
    // Howard Hinnant's civil_from_days, for days since 1970-01-01.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Where the inventory named `name` is cached: a file in
/// `.lsdocs-cache/ext-ref/`, named after it with anything but letters,
/// digits, `.`, `-` and `_` replaced by `_`.
fn cache_file(root: &Path, name: &str) -> std::path::PathBuf {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    root.join(".lsdocs-cache/ext-ref")
        .join(format!("{safe}.inv"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::inventory::Entry;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn cache_files_stay_in_the_cache_directory() {
        let root = Path::new("proj");
        let dir = root.join(".lsdocs-cache/ext-ref");
        assert_eq!(cache_file(root, "python"), dir.join("python.inv"));
        // No way out, and no characters Windows refuses.
        assert_eq!(cache_file(root, "../x"), dir.join(".._x.inv"));
        assert_eq!(cache_file(root, "a:b/c"), dir.join("a_b_c.inv"));
    }

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    /// A fresh directory for one test.
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lsdocs-ext-ref-fetch-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An inventory of one `py:function` named `name`.
    fn inv(name: &str) -> Vec<u8> {
        inventory::write(&Inventory {
            project: "P".into(),
            version: "1".into(),
            entries: vec![Entry {
                name: name.into(),
                domain: "py".into(),
                objtype: "function".into(),
                priority: 1,
                uri: format!("api.html#{name}"),
                dispname: None,
            }],
            skipped: 0,
        })
    }

    fn names(inv: &Inventory) -> Vec<&str> {
        inv.entries.iter().map(|e| e.name.as_str()).collect()
    }

    /// A [`Fetch`] that counts its calls and records the last URL.
    struct Fake {
        calls: Arc<AtomicUsize>,
        url: Arc<std::sync::Mutex<String>>,
    }

    fn fake(result: Result<Vec<u8>, String>) -> (Fake, Box<Fetch>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let url = Arc::new(std::sync::Mutex::new(String::new()));
        let (c, u) = (calls.clone(), url.clone());
        let f = move |got: &str, timeout: Duration| {
            assert_eq!(timeout, Duration::from_secs(10));
            c.fetch_add(1, Ordering::SeqCst);
            *u.lock().unwrap() = got.to_owned();
            result.clone()
        };
        (Fake { calls, url }, Box::new(f))
    }

    fn web() -> Source {
        Source {
            url: "https://other.test/docs/".into(),
            inventory: None,
        }
    }

    /// Writes the cache file of `name` with an mtime of `age` ago.
    fn cache(root: &Path, name: &str, bytes: &[u8], now: SystemTime, age: Duration) -> PathBuf {
        let path = root
            .join(".lsdocs-cache/ext-ref")
            .join(format!("{name}.inv"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(now - age)
            .unwrap();
        path
    }

    /// Serves one request on 127.0.0.1 with `response`; returns the URL.
    fn serve_once(response: Vec<u8>) -> String {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(&response);
        });
        format!("http://127.0.0.1:{port}/objects.inv")
    }

    #[test]
    fn http_fetch_downloads_the_body() {
        let body = inv("served.f");
        let mut response = format!(
            "HTTP/1.1 200 OK
Content-Length: {}
Connection: close

",
            body.len()
        )
        .into_bytes();
        response.extend(&body);
        let url = serve_once(response);
        assert_eq!(http_fetch(&url, Duration::from_secs(10)).unwrap(), body);
    }

    #[test]
    fn http_fetch_reports_an_error_status() {
        let url = serve_once(
            b"HTTP/1.1 404 Not Found
Content-Length: 0
Connection: close

"
            .to_vec(),
        );
        let err = http_fetch(&url, Duration::from_secs(10)).unwrap_err();
        assert!(err.contains("404"), "{err}");
    }

    #[test]
    fn fresh_cache_is_used_without_fetching() {
        let root = temp("fresh");
        let now = SystemTime::now();
        cache(&root, "other", &inv("cached.f"), now, DAY);
        let (calls, fetch) = fake(Ok(inv("new.f")));
        let (got, warnings) = load("other", &web(), &root, &Settings::default(), &*fetch, now);
        assert_eq!(names(&got), ["cached.f"]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(calls.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn stale_cache_is_refetched_and_rewritten() {
        let root = temp("stale");
        let now = SystemTime::now();
        let path = cache(&root, "other", &inv("cached.f"), now, 6 * DAY);
        let (calls, fetch) = fake(Ok(inv("new.f")));
        let (got, warnings) = load("other", &web(), &root, &Settings::default(), &*fetch, now);
        assert_eq!(names(&got), ["new.f"]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(calls.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            *calls.url.lock().unwrap(),
            "https://other.test/docs/objects.inv"
        );
        assert_eq!(std::fs::read(&path).unwrap(), inv("new.f"));
    }

    #[test]
    fn missing_cache_is_fetched_from_the_inventory_url() {
        let root = temp("first");
        let source = Source {
            url: "https://other.test/docs".into(),
            inventory: Some("https://cdn.test/other.inv".into()),
        };
        let (calls, fetch) = fake(Ok(inv("new.f")));
        let (got, _) = load(
            "other",
            &source,
            &root,
            &Settings::default(),
            &*fetch,
            SystemTime::now(),
        );
        assert_eq!(names(&got), ["new.f"]);
        assert_eq!(*calls.url.lock().unwrap(), "https://cdn.test/other.inv");
        assert!(root.join(".lsdocs-cache/ext-ref/other.inv").is_file());
    }

    #[test]
    fn inventory_url_joins_with_one_slash() {
        let root = temp("slash");
        let source = Source {
            url: "https://other.test/docs".into(),
            inventory: None,
        };
        let (calls, fetch) = fake(Ok(inv("new.f")));
        load(
            "other",
            &source,
            &root,
            &Settings::default(),
            &*fetch,
            SystemTime::now(),
        );
        assert_eq!(
            *calls.url.lock().unwrap(),
            "https://other.test/docs/objects.inv"
        );
    }

    #[test]
    fn failed_download_falls_back_to_a_stale_cache_with_a_warning() {
        let root = temp("fallback");
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_764_806_400); // 2025-12-04
        cache(&root, "other", &inv("cached.f"), now, 6 * DAY);
        let (_, fetch) = fake(Err("timed out".into()));
        let (got, warnings) = load("other", &web(), &root, &Settings::default(), &*fetch, now);
        assert_eq!(names(&got), ["cached.f"]);
        assert_eq!(
            warnings,
            [
                "inventory `other`: download failed (timed out); using the cached copy from 2025-11-28"
            ]
        );
    }

    #[test]
    fn failed_download_without_cache_warns_and_is_empty() {
        let root = temp("nothing");
        let (_, fetch) = fake(Err("timed out".into()));
        let (got, warnings) = load(
            "other",
            &web(),
            &root,
            &Settings::default(),
            &*fetch,
            SystemTime::now(),
        );
        assert!(got.entries.is_empty());
        assert_eq!(
            warnings,
            ["inventory `other`: download failed (timed out); its references will not resolve"]
        );
    }

    #[test]
    fn corrupt_download_is_not_cached() {
        let root = temp("corrupt-download");
        let (_, fetch) = fake(Ok(b"<html>not found</html>".to_vec()));
        let (got, warnings) = load(
            "other",
            &web(),
            &root,
            &Settings::default(),
            &*fetch,
            SystemTime::now(),
        );
        assert!(got.entries.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].starts_with("inventory `other`: download failed (not a Sphinx inventory"),
            "{warnings:?}"
        );
        assert!(!root.join(".lsdocs-cache/ext-ref/other.inv").exists());
    }

    #[test]
    fn local_inventory_is_read_from_the_project_root() {
        let root = temp("local");
        std::fs::create_dir_all(root.join("inv")).unwrap();
        std::fs::write(root.join("inv/other.inv"), inv("local.f")).unwrap();
        let source = Source {
            url: "https://other.test/".into(),
            inventory: Some("inv/other.inv".into()),
        };
        let (calls, fetch) = fake(Ok(inv("new.f")));
        let (got, warnings) = load(
            "other",
            &source,
            &root,
            &Settings::default(),
            &*fetch,
            SystemTime::now(),
        );
        assert_eq!(names(&got), ["local.f"]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(calls.calls.load(Ordering::SeqCst), 0);

        // A missing local file is a warning and nothing.
        let source = Source {
            inventory: Some("inv/missing.inv".into()),
            ..source
        };
        let (got, warnings) = load(
            "other",
            &source,
            &root,
            &Settings::default(),
            &*fetch,
            SystemTime::now(),
        );
        assert!(got.entries.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].starts_with("inventory `other`: cannot read inv/missing.inv"),
            "{warnings:?}"
        );
    }

    #[test]
    fn unreadable_cached_inventory_is_deleted_and_fetched_again() {
        let root = temp("corrupt-cache");
        let now = SystemTime::now();
        // Fresh, but unreadable: fetched again, and deleted though the
        // download fails.
        let path = cache(&root, "other", b"garbage", now, DAY);
        let (calls, fetch) = fake(Err("offline".into()));
        let (got, warnings) = load("other", &web(), &root, &Settings::default(), &*fetch, now);
        assert!(got.entries.is_empty());
        assert_eq!(calls.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            warnings,
            ["inventory `other`: download failed (offline); its references will not resolve"]
        );
        assert!(!path.exists(), "the unreadable copy is still cached");

        // When the download works, the new copy replaces it.
        cache(&root, "other", b"garbage", now, 6 * DAY);
        let (_, fetch) = fake(Ok(inv("new.f")));
        let (got, warnings) = load("other", &web(), &root, &Settings::default(), &*fetch, now);
        assert_eq!(names(&got), ["new.f"]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(std::fs::read(&path).unwrap(), inv("new.f"));
    }

    #[test]
    fn skipped_lines_are_a_warning() {
        let root = temp("skipped");
        // A local inventory with one good and one bad line.
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut enc, b"a.f py:function 1 a.html#$ -\nbad line\n").unwrap();
        let mut bytes = b"# Sphinx inventory version 2\n# Project: P\n# Version: 1\n\
                          # The remainder of this file is compressed using zlib.\n"
            .to_vec();
        bytes.extend(enc.finish().unwrap());
        std::fs::write(root.join("o.inv"), bytes).unwrap();
        let source = Source {
            url: "https://o.test/".into(),
            inventory: Some("o.inv".into()),
        };
        let (_, fetch) = fake(Err("unused".into()));
        let (got, warnings) = load(
            "o",
            &source,
            &root,
            &Settings::default(),
            &*fetch,
            SystemTime::now(),
        );
        assert_eq!(names(&got), ["a.f"]);
        assert_eq!(
            warnings,
            ["inventory `o`: skipped 1 line that is not an entry"]
        );
    }
}

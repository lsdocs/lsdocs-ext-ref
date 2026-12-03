//! Sphinx inventories (`objects.inv`, version 2): reading and writing.
//!
//! An inventory is four header lines followed by a zlib stream of lines
//! `name domain:objtype priority uri dispname`. In `uri`, a `$` at the end
//! of the anchor stands for the name; a `dispname` of `-` means the name.

/// One object of an inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The object's name, as references give it (may contain spaces).
    pub name: String,
    /// The domain, e.g. `py` or `std`.
    pub domain: String,
    /// The object type within the domain, e.g. `class` or `label`.
    pub objtype: String,
    /// Sphinx's search priority (`-1` hides it from search).
    pub priority: i32,
    /// The object's location relative to the inventory's base URL, with
    /// `$` already expanded.
    pub uri: String,
    /// The text to show, when it is not the name.
    pub dispname: Option<String>,
}

/// A whole inventory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inventory {
    /// The project's name (`# Project:`).
    pub project: String,
    /// The project's version (`# Version:`).
    pub version: String,
    /// The objects, in file order.
    pub entries: Vec<Entry>,
    /// How many lines `parse` skipped because they were not entries.
    pub skipped: usize,
}

/// The most an inventory may hold decompressed (Python's holds a few
/// MiB).
const MAX_SIZE: u64 = 256 << 20;

/// Reads an inventory. A bad header or compressed stream is an error; a
/// line that is not an entry is skipped and counted in `skipped`.
pub fn parse(bytes: &[u8]) -> Result<Inventory, String> {
    parse_limited(bytes, MAX_SIZE)
}

/// [`parse`], refusing more than `limit` bytes of decompressed data.
fn parse_limited(bytes: &[u8], limit: u64) -> Result<Inventory, String> {
    use std::io::Read as _;

    let mut rest = bytes;
    let mut header = || -> Result<String, String> {
        let end = rest
            .iter()
            .position(|&b| b == b'\n')
            .ok_or("not a Sphinx inventory: the header ends early")?;
        let line = String::from_utf8_lossy(&rest[..end]).trim_end().to_owned();
        rest = &rest[end + 1..];
        Ok(line)
    };
    let first = header()?;
    if first == "# Sphinx inventory version 1" {
        return Err("Sphinx inventory version 1 is not supported".into());
    }
    if first != "# Sphinx inventory version 2" {
        return Err(format!("not a Sphinx inventory: {first:?}"));
    }
    let project = header_value(&header()?, "# Project:")?;
    let version = header_value(&header()?, "# Version:")?;
    let note = header()?;
    if !note.contains("zlib") {
        return Err(format!("unknown inventory compression: {note:?}"));
    }

    let mut data = Vec::new();
    flate2::read::ZlibDecoder::new(rest)
        .take(limit.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|e| format!("bad inventory data: {e}"))?;
    if data.len() as u64 > limit {
        return Err(format!(
            "inventory too large: over {limit} bytes decompressed"
        ));
    }
    let text = String::from_utf8(data).map_err(|e| format!("bad inventory data: {e}"))?;

    let mut inv = Inventory {
        project,
        version,
        ..Inventory::default()
    };
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match parse_line(line) {
            Some(entry) => inv.entries.push(entry),
            None => inv.skipped += 1,
        }
    }
    Ok(inv)
}

fn header_value(line: &str, prefix: &str) -> Result<String, String> {
    line.strip_prefix(prefix)
        .map(|v| v.trim().to_owned())
        .ok_or_else(|| format!("bad inventory header: expected {prefix:?}, got {line:?}"))
}

/// Splits `name domain:objtype priority uri dispname` as Sphinx's regex
/// does: the name is the shortest prefix (one char or more) after which
/// the rest fits.
fn parse_line(line: &str) -> Option<Entry> {
    let line = line.trim_end_matches('\r');
    for (at, _) in line.match_indices(' ').filter(|&(at, _)| at > 0) {
        let mut fields = line[at + 1..].splitn(4, ' ');
        let (Some(kind), Some(priority), Some(uri), Some(dispname)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Some((domain, objtype)) = kind.split_once(':') else {
            continue;
        };
        let Ok(priority) = priority.parse::<i32>() else {
            continue;
        };
        if domain.is_empty() || objtype.is_empty() {
            continue;
        }
        let name = &line[..at];
        let uri = match uri.strip_suffix('$') {
            Some(base) => format!("{base}{name}"),
            None => uri.to_owned(),
        };
        let dispname = match dispname.trim_end() {
            "-" => None,
            d => Some(d.to_owned()),
        };
        return Some(Entry {
            name: name.to_owned(),
            domain: domain.to_owned(),
            objtype: objtype.to_owned(),
            priority,
            uri,
            dispname,
        });
    }
    None
}

/// Writes an inventory, as Sphinx does: an anchor ending in the name ends
/// in `$` instead, and a display name equal to the name is `-`.
pub fn write(inv: &Inventory) -> Vec<u8> {
    use std::io::Write as _;

    let mut body = String::new();
    for e in &inv.entries {
        // One line per entry: whitespace in names collapsed, spaces in
        // the URI (`my page.html`) encoded.
        let name = e.name.split_whitespace().collect::<Vec<_>>().join(" ");
        let e = &Entry {
            name,
            uri: e.uri.split_whitespace().collect::<Vec<_>>().join("%20"),
            dispname: e
                .dispname
                .as_ref()
                .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" ")),
            ..e.clone()
        };
        let uri = match e.uri.split_once('#') {
            Some((page, anchor)) if !e.name.is_empty() && anchor.ends_with(&e.name) => {
                format!("{page}#{}$", &anchor[..anchor.len() - e.name.len()])
            }
            _ => e.uri.clone(),
        };
        let dispname = match &e.dispname {
            Some(d) if *d != e.name && !d.is_empty() => d.as_str(),
            _ => "-",
        };
        body.push_str(&format!(
            "{} {}:{} {} {} {}\n",
            e.name, e.domain, e.objtype, e.priority, uri, dispname
        ));
    }
    let mut out = format!(
        "# Sphinx inventory version 2\n# Project: {}\n# Version: {}\n\
         # The remainder of this file is compressed using zlib.\n",
        one_line(&inv.project),
        one_line(&inv.version)
    )
    .into_bytes();
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    // Writing to a Vec cannot fail.
    let _ = enc.write_all(body.as_bytes());
    out.extend(enc.finish().unwrap_or_default());
    out
}

/// A header value on one line.
fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    // tests/fixtures/objects.inv comes from make_objects_inv.py there, with
    // these entries:
    //   example.Widget py:class 1 api.html#$ -
    //   example.Widget.render py:method 1 api.html#$ -
    //   git-commit -m std:cmdoption 1 cli.html#cmdoption-git-commit-m -
    //   getting started std:label -1 guide.html#getting-started Getting Started
    //   index std:doc -1 index.html Example Project
    const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/objects.inv");

    fn entry(name: &str, kind: &str, priority: i32, uri: &str, disp: Option<&str>) -> Entry {
        let (domain, objtype) = kind.split_once(':').unwrap();
        Entry {
            name: name.into(),
            domain: domain.into(),
            objtype: objtype.into(),
            priority,
            uri: uri.into(),
            dispname: disp.map(Into::into),
        }
    }

    #[test]
    fn writer_keeps_each_entry_on_one_line() {
        // A newline would end the entry early; a space in the URI would
        // be read as the start of the display name.
        let inv = Inventory {
            entries: vec![entry(
                "my
label",
                "std:label",
                -1,
                "my page.html#x",
                Some(
                    "Two
lines",
                ),
            )],
            ..Inventory::default()
        };
        let back = parse(&write(&inv)).unwrap();
        assert_eq!(back.skipped, 0);
        assert_eq!(
            back.entries,
            [entry(
                "my label",
                "std:label",
                -1,
                "my%20page.html#x",
                Some("Two lines")
            )]
        );
    }

    #[test]
    fn decompressed_size_is_limited() {
        let inv = Inventory {
            entries: vec![entry("a", "py:function", 1, "a.html", None); 50],
            ..Inventory::default()
        };
        let bytes = write(&inv);
        assert!(parse_limited(&bytes, 1 << 20).is_ok());
        let err = parse_limited(&bytes, 100).unwrap_err();
        assert!(err.contains("too large"), "{err}");
    }

    const HEADER: &str = "# Sphinx inventory version 2\n# Project: P\n# Version: 1\n\
                          # The remainder of this file is compressed using zlib.\n";

    fn compressed(header: &str, body: &str) -> Vec<u8> {
        use std::io::Write as _;
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(body.as_bytes()).unwrap();
        let mut out = header.as_bytes().to_vec();
        out.extend(enc.finish().unwrap());
        out
    }

    #[test]
    fn parses_the_fixture() {
        let inv = parse(FIXTURE).unwrap();
        assert_eq!(inv.project, "Example");
        assert_eq!(inv.version, "1.0");
        assert_eq!(inv.entries.len(), 5);
        assert_eq!(inv.skipped, 0);
        assert_eq!(
            inv.entries[0],
            entry(
                "example.Widget",
                "py:class",
                1,
                "api.html#example.Widget",
                None
            )
        );
        assert_eq!(
            inv.entries[2],
            entry(
                "git-commit -m",
                "std:cmdoption",
                1,
                "cli.html#cmdoption-git-commit-m",
                None
            )
        );
        assert_eq!(
            inv.entries[3],
            entry(
                "getting started",
                "std:label",
                -1,
                "guide.html#getting-started",
                Some("Getting Started")
            )
        );
    }

    #[test]
    fn writes_and_reads_back() {
        let inv = parse(FIXTURE).unwrap();
        let again = parse(&write(&inv)).unwrap();
        assert_eq!(again, inv);
        // The header keeps the project and version.
        let text = String::from_utf8_lossy(&write(&inv)).into_owned();
        assert!(
            text.starts_with("# Sphinx inventory version 2\n# Project: Example\n# Version: 1.0\n")
        );
    }

    #[test]
    fn writer_shortens_as_sphinx_does() {
        let inv = Inventory {
            project: "P".into(),
            version: "1".into(),
            entries: vec![
                entry("a.b", "py:function", 1, "api.html#a.b", Some("a.b")),
                entry("index", "std:doc", -1, "index.html", Some("Home")),
            ],
            skipped: 0,
        };
        let bytes = write(&inv);
        let start = HEADER.len();
        assert_eq!(&bytes[..start], HEADER.as_bytes());
        let mut body = String::new();
        use std::io::Read as _;
        flate2::read::ZlibDecoder::new(&bytes[start..])
            .read_to_string(&mut body)
            .unwrap();
        assert_eq!(
            body,
            "a.b py:function 1 api.html#$ -\nindex std:doc -1 index.html Home\n"
        );
    }

    #[test]
    fn names_with_spaces_round_trip() {
        let inv = Inventory {
            project: "P".into(),
            version: "1".into(),
            entries: vec![entry(
                "my section",
                "std:label",
                -1,
                "guide.html#my-section",
                Some("My Section"),
            )],
            skipped: 0,
        };
        assert_eq!(parse(&write(&inv)).unwrap(), inv);
    }

    #[test]
    fn bad_lines_are_skipped_and_counted() {
        let body = "good py:function 1 a.html#$ -\nno type here\n\nx nocolon 1 a.html -\n";
        let inv = parse(&compressed(HEADER, body)).unwrap();
        assert_eq!(inv.entries.len(), 1);
        assert_eq!(inv.entries[0].name, "good");
        assert_eq!(inv.skipped, 2);
    }

    #[test]
    fn corrupt_inventory_is_an_error_value_not_a_panic() {
        // A wrong header.
        assert!(parse(b"hello\n").is_err());
        assert!(parse(b"").is_err());
        // A truncated zlib stream.
        let truncated = &FIXTURE[..FIXTURE.len() - 20];
        assert!(parse(truncated).is_err());
        // Not zlib at all.
        let mut garbage = HEADER.as_bytes().to_vec();
        garbage.extend(b"definitely not zlib");
        assert!(parse(&garbage).is_err());
    }

    #[test]
    fn v1_inventory_is_rejected() {
        let v1 = b"# Sphinx inventory version 1\n# Project: P\n# Version: 1\nfoo mod foo.html\n";
        let err = parse(v1).unwrap_err();
        assert!(err.contains("version 1"), "{err}");
    }
}

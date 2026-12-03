# lsdocs-ext-ref

Part of [lsdocs](https://github.com/lsdocs), a documentation processor
built on an LSP-style protocol, whose parsers, transformers and renderers
are plugins.

`crates/ext-ref` (`lsdocs-ext-ref`): reads and writes Sphinx inventories
(`objects.inv`, version 2), so references can link to objects of other
projects (Sphinx's or lsdocs') and other projects can link to this one.
So far it holds the inventory format (`inventory`), the settings
(`settings`) and reading inventories (`fetch`): local files, and downloads
cached in `.lsdocs-cache/ext-ref/` for `refresh_days`. A failed download
falls back to a stale cached copy, else to no inventory, with a warning;
it never fails a build.

## Known limitations

- Only version 2 inventories are read (Sphinx has written version 2
  since 1.0); version 1 is an error.

## TODO

- [ ] The `ext-ref` plugin: resolving references and exporting
      `objects.inv`.
- [ ] The `ext-links` plugin (a port of Sphinx's extlinks).
- [ ] Figures' first labels are missing from exported inventories (#1).

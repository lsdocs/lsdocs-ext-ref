# lsdocs-ext-ref

Part of [lsdocs](https://github.com/lsdocs), a documentation processor
built on an LSP-style protocol, whose parsers, transformers and renderers
are plugins.

`crates/ext-ref` (`lsdocs-ext-ref`, builtin `ext-ref` to come): links
references to objects of other projects (Sphinx's or lsdocs') through
their Sphinx inventories (`objects.inv`, version 2).

- `inventory`: reading and writing the format.
- `settings` and `fetch`: the inventories named in the settings, read
  from disk, or downloaded and cached in `.lsdocs-cache/ext-ref/` for
  `refresh_days`. A failed download falls back to a stale cached copy,
  else to no inventory, with a warning; it never fails a build.
- `roles` and `resolve`: which object types each role takes (Sphinx's
  tables) and the lookup. Pending references, and role nodes of the
  domain roles the plugin declares (`py:func`, `cpp:class`, `std:ref`,
  ...), become links; a role node that does not resolve becomes a pending
  reference for the host to report.

## Known limitations

- Only version 2 inventories are read (Sphinx has written version 2
  since 1.0); version 1 is an error.
- Warnings from loading inventories are logged by the first transform of
  a session; a build whose results all come from the cache does not
  repeat them.
- Unprefixed roles (`:func:` for `:py:func:`) are not declared; only
  `<domain>:<role>`.

## TODO

- [ ] Exporting this project's `objects.inv`.
- [ ] The `ext-ref` builtin in the lsdocs CLI.
- [ ] The `ext-links` plugin (a port of Sphinx's extlinks).
- [ ] Figures' first labels are missing from exported inventories (#1).

# lsdocs-ext-ref

Part of [lsdocs](https://github.com/lsdocs), a documentation processor
built on an LSP-style protocol, whose parsers, transformers and renderers
are plugins.

`crates/ext-ref` (`lsdocs-ext-ref`, builtin `ext-ref` in the lsdocs CLI): links
references to objects of other projects (Sphinx's or lsdocs') through
their Sphinx inventories (`objects.inv`, version 2).

- `inventory`: reading and writing the format.
- `settings` and `fetch`: the inventories named in the settings, read
  from disk, or downloaded and cached in `.lsdocs-cache/ext-ref/` for
  `refresh_days`. A failed download falls back to a stale cached copy,
  else to no inventory, with a warning; it never fails a build. The
  warnings are diagnostics of every build (so `-W` counts them).
  Absolute URIs in an inventory are kept only if they are `http` or
  `https` URLs.
- `roles` and `resolve`: the roles declared and the lookup. The plugin
  declares `std:ref`, `std:doc`, `std:term` (written so; the short
  `:ref:`, `:doc:` and `:term:` are sphinx-addons') and a domain pattern
  (`py:*`, `cpp:*`, ...) for each other domain its inventories hold, so
  any role of those domains parses. Sphinx's tables narrow the object
  types its roles take (`py:class` takes classes and exceptions); any
  other role matches an entry of its domain by name. Pending references,
  and role nodes the declarations cover, become links; a role node that
  does not resolve becomes a pending reference for the host to report.
- `export`: with `export = true` (the default), the hooks `objects` and
  `titles` gather every document's objects (`ObjectTarget`s) and title,
  and after rendering the hook `files` writes `objects.inv`: each object at
  `<page>#<id>`, and each document as `std:doc` at its page, named by
  its source without the extension. As Sphinx does, labels and terms
  are lower-cased and get priority -1, as do documents; other objects
  get 1. Documents without a page add nothing.
  The inventory's project name and version are `[project]` `name` and
  `version` in `lsdocs.toml` (empty when unset).
- Put `ext-ref` after `apidoc` and `sphinx-addons` in the project's
  plugins: it takes every role node its declarations cover, including
  those a plugin declared by name (`py:func`), so it must see only what
  they left. (Its `apply` hook is declared after sphinx-addons' hooks,
  so with sphinx-addons the order holds whatever the config says.)
- Hooks, all in stage `resolve` but `files`: `objects` (documents with an
  `object_target` or a `heading`) and `titles` (every document) collect
  for the export; `apply` (documents with a `pending_reference` or a
  role node) resolves references, after `objects` and after
  sphinx-addons; `files` (stage `assemble`) writes `objects.inv` and
  reports the loading warnings.

`crates/ext-links` (`lsdocs-ext-links`, builtin `ext-links` in the lsdocs CLI): a
port of Sphinx's `extlinks`. Each link in the settings is a role:

```toml
[links.issue]
url = "https://github.com/me/project/issues/%s"
caption = "#%s"
```

`` :issue:`12` `` (MyST: `` {issue}`12` ``) links to `.../issues/12`,
showing `#12`; `` :issue:`this one <12>` `` shows `this one`. Without a
`caption`, the URL is shown. A `url` without `%s` fails `initialize`.
The roles are plain names (`issue`, not `std:issue`); if another plugin
declares the same name, the one listed first in the project's plugins
transforms it, except sphinx-addons, which always does (ext-links' hook
is declared after sphinx-addons' hooks).

## Known limitations

- Only version 2 inventories are read (Sphinx has written version 2
  since 1.0); version 1 is an error.
- The project directory is taken to be the parent of the plugin's
  `.config/` directory (the settings loader is not told the project's
  root). `lsdocs build --no-cache` does not bypass the inventory cache:
  delete `.lsdocs-cache/ext-ref/` to download again.
- Unprefixed roles (`:func:` for `:py:func:`) are not declared; only
  `<domain>:<role>` (apidoc's `primary` option declares them for the
  domain it documents).
- Hook declarations cannot depend on the settings, so with
  `export = false` the hooks `objects` and `titles` are still sent
  documents (`titles` every one); they then export nothing.
- `objects` reads the text of a document's first heading (its title
  without `title` metadata), but declares `heading` only, not the inline
  kinds inside it (as transform-links and transform-toc do): a hook of
  another plugin that rewrites only inline nodes may run before or after
  it on a page.
- `files` declares no `writes` (so it writes anything, as far as the
  host knows): the SDK cannot declare a project hook that writes nothing.
  It only orders it with the other `assemble` hooks.
- ext-ref's and ext-links' hooks run before transform-links' whatever
  the config's order: they write the links and pending references that
  transform-links' `collect` reads. A label both defined locally and in
  an inventory (`:ref:`) then links to the inventory's, and
  transform-links sees the links they made (for titles taken from
  headings and for backlinks). Under the transform API, listing
  `transform-links` first ran it first.
- ext-links: a caption without `%s` is shown as is, for every target
  (Sphinx 6 rejects it). An explicit title is plain text, as in Sphinx.
- Domain patterns need parsers that support them (lsdocs-protocol#30).

## TODO

- [ ] Warn when an ext-links role has the name of a role another plugin
  declares.
- [ ] `[doxygen-tags]`: resolving references against Doxygen tag files.
- [ ] Figures' first labels are missing from exported inventories (#1).
- [ ] `c`/`cpp` `expr` and `texpr` roles are taken as references (#15).

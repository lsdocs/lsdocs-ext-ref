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
- `roles`: the roles declared. The plugin declares the domain pattern
  `std:*` (written so: `:std:ref:`; the short `:ref:`, `:doc:` and
  `:term:` are sphinx-addons') and one (`py:*`, `cpp:*`, ...) for each
  other domain its inventories hold, so any role of those domains
  parses. A role another plugin declares by name wins over a pattern,
  so sphinx-addons' `std:ref`, `std:doc` and `std:term` need no
  `overrides`. The hook `roles` turns the role nodes these cover into
  pending references for transform-links to resolve (before its
  `resolve`): `title <target>` split, `~` showing the last name only.
  A role another plugin converted first is left alone. Its domains come
  from the settings, which hook declarations cannot depend on yet
  (lsdocs-plugin-sdk#47), so it reads every node and is sent every
  document.
- `targets`: the hook `targets` writes every inventory object to the
  `link-targets` collection (defined and read by transform-links) as an
  external target (`target.url`), with its priority and, when it has
  one, its display name as `title`. transform-links resolves pending
  references against it: a site's own targets win over an inventory's,
  then the lowest priority, then the first written (inventories in
  settings order). It also writes, for each domain the inventories hold
  (`py`, `c`, `cpp`, `js`, `rst`), Sphinx's roles of that domain to the
  `link-roles` collection (defined and read by transform-links): the
  object types each role takes (`py:meth` takes `method`,
  `classmethod` and `staticmethod`), searching its own domain. A
  language plugin's entry for the same role is united with it, so a
  configured apidoc plugin widens what a role takes instead of hiding
  Sphinx's kinds.
- `export`: with `export = true` (the default), the hooks `objects` and
  `titles` gather every document's objects (`ObjectTarget`s) and title,
  and after rendering the hook `files` writes `objects.inv`: each object at
  `<page>#<id>`, and each document as `std:doc` at its page, named by
  its source without the extension. As Sphinx does, labels and terms
  are lower-cased and get priority -1, as do documents; other objects
  get 1. Documents without a page add nothing.
  The inventory's project name and version are `[project]` `name` and
  `version` in `lsdocs.toml` (empty when unset).
- Hooks: `targets` (project, stage `edit`) writes `link-targets` and
  `link-roles`;
  `roles` (every document, stage `edit`, before transform-links'
  `resolve`) writes `pending_reference`s;
  `objects` (documents with an `object_target` or a `heading`) and
  `titles` (every document), stage `edit`, write the collections
  `ext-ref-objects` and `ext-ref-titles` for the export; `files`
  (project, stage `index`) reads them and the host's `pages`, writes
  `objects.inv` to the host's `files` collection (through the stash),
  and reports the loading warnings.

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
is declared after sphinx-addons' hooks, and after transform-links'
`apply`). Its roles are named by the settings, which hook declarations
cannot depend on yet (lsdocs-plugin-sdk#47), so its hook reads every
node (`{"node": "*"}`) rather than its `role:<name>` items.

## The executables

lsdocs has both plugins built in. The `lsdocs-ext-ref` and
`lsdocs-ext-links` executables are the same plugins on their own, for a
version other than the one built into lsdocs: install each with
`cargo binstall <name>`, `pip install <name>` or
`npm install -g @lsdocs/<ext-ref or ext-links>`, then use it in place of
the built-in with

```toml
[[plugins]]
name = "ext-ref"
command = ["lsdocs-ext-ref", "run-plugin"]
```

(`lsdocs-ext-links` the same way.) They have no commands of their own;
`--version` prints the plugin's version and protocol version. Each crate
is released under its own tags (`lsdocs-ext-ref/v*`,
`lsdocs-ext-links/v*`).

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
  documents (`titles` every one); they then write nothing. For the same
  reason ext-links' hook is sent every document.
- `objects` reads the text of a document's first heading (its title
  without `title` metadata), but declares `heading` only, not the inline
  kinds inside it (as transform-links and transform-toc do): a hook of
  another plugin that rewrites only inline nodes may run before or after
  it on a page.
- ext-links runs after sphinx-addons and transform-links whatever the
  config's order.
- References resolve only with transform-links configured: ext-ref
  writes link targets and pending references, not links.
- ext-links: a caption without `%s` is shown as is, for every target
  (Sphinx 6 rejects it). An explicit title is plain text, as in Sphinx.
- Domain patterns need parsers that support them (lsdocs-protocol#30).

## TODO

- [ ] Warn when an ext-links role has the name of a role another plugin
  declares.
- [ ] `[doxygen-tags]`: resolving references against Doxygen tag files.
- [ ] Figures' first labels are missing from exported inventories (#1).
- [ ] `c`/`cpp` `expr` and `texpr` roles are taken as references (#15).

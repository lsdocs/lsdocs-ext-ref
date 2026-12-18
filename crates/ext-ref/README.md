# lsdocs-ext-ref

First-party plugin for Sphinx inventories: links references to other projects and exports objects.inv. A plugin of [lsdocs](https://lsdocs.github.io), the documentation processor: what it does and its settings are in [Built-in plugins](https://lsdocs.github.io/plugins/#ext-ref).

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

Source: https://github.com/lsdocs/lsdocs-ext-ref. License: Apache-2.0 OR MIT.

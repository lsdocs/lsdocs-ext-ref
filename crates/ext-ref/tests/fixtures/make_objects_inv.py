# Writes objects.inv, a small Sphinx v2 inventory, as Sphinx would.
# Run from this directory: python make_objects_inv.py
import zlib

ENTRIES = """\
example.Widget py:class 1 api.html#$ -
example.Widget.render py:method 1 api.html#$ -
git-commit -m std:cmdoption 1 cli.html#cmdoption-git-commit-m -
getting started std:label -1 guide.html#getting-started Getting Started
index std:doc -1 index.html Example Project
"""
HEADER = (
    "# Sphinx inventory version 2\n"
    "# Project: Example\n"
    "# Version: 1.0\n"
    "# The remainder of this file is compressed using zlib.\n"
)
with open("objects.inv", "wb") as f:
    f.write(HEADER.encode() + zlib.compress(ENTRIES.encode(), 9))

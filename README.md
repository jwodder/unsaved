[![Project Status: Concept – Minimal or no implementation has been done yet, or the repository is only intended to be a limited example, demo, or proof-of-concept.](https://www.repostatus.org/badges/latest/concept.svg)](https://www.repostatus.org/#concept)
[![CI Status](https://github.com/jwodder/unsaved/actions/workflows/test.yml/badge.svg)](https://github.com/jwodder/unsaved/actions/workflows/test.yml)
[![Minimum Supported Rust Version](https://img.shields.io/badge/MSRV-1.100-orange)](https://www.rust-lang.org)
[![MIT License](https://img.shields.io/github/license/jwodder/unsaved.svg)](https://opensource.org/licenses/MIT)

[GitHub](https://github.com/jwodder/unsaved) | [Issues](https://github.com/jwodder/unsaved/issues)

`unsaved` is a Rust program for traversing one or more directories and listing
all Git repositories therein that have uncommitted changes and/or are one or
more commits ahead of upstream.

Usage
=====

    unsaved [<options>] [<directory> ...]

`unsaved` takes as its arguments paths to zero or more directories to traverse;
if no directories are supplied, the current working directory is traversed.

Directories listed in `.gitignore` or `.ignore` files are skipped, as are
`.git` (case-insensitive) directories and directories with a `.git`
(case-insensitive) extension (as they are assumed to be bare repositories).

For each Git repository found that has unsaved changes, up to three sigils
denoting the repository's status are output, followed by the path to the
repository, all on one line per repository.  The sigils, in order, are:

- A red asterisk denotes that the repository has uncommitted changes.
- A red plus sign denotes that the repository has untracked files.  This is
  only present if the `-u`/`--untracked` option was specified.
- A green plus sign denotes that the repository's current branch is one or more
  commits ahead of upstream

The order in which repositories are output is nondeterministic and may change
from run to run.

Options
-------

- `-q`, `--quiet` — Do not output sigils.  Do not output warnings.

- `-u`, `--untracked` — Also list repositories with untracked files.  By
  default, untracked files are not counted as uncommitted changes.


Restrictions
============

`unsaved` checks whether a directory is a Git repository by checking whether it
contains a directory named "`.git`".  This is accurate for 99% of cases
(ignoring bare repositories), but it is technically possible for the "`.git`"
directory to have a different name and/or be located elsewhere.  Support for
such unusual setups is considered out of scope.

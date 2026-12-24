# Working on silkprint

Reports, ideas, and patches are welcome.

## Something is wrong

[Open an issue](https://github.com/hyperb1iss/silkprint/issues/new/choose) with
the document, or the smallest part of it that still shows the problem. If
pictures are missing or look wrong, add what your terminal can do:

```bash
cargo run --example picker_probe --all-features
```

For anything that a harmful document could use, see [SECURITY.md](SECURITY.md).

## Setting up

You need [Rust](https://rustup.rs) and [just](https://just.systems). The website
also needs Node and [pnpm](https://pnpm.io).

```bash
git clone https://github.com/hyperb1iss/silkprint
cd silkprint
just setup
just run docs/demo.md
```

`just` lists all recipes. These are the everyday ones:

| | |
|:--|:--|
| `just run FILE` | run it |
| `just fast FILE` | run it with optimizations, to judge how quick it feels |
| `just test`, `just test tables` | all tests, or those with a name like that |
| `just check` | formatting and lints |
| `just fix` | format, and apply what clippy suggests |
| `just snapshots` | accept a change that is meant to be visible |
| `just wasm`, then `just web` | the website, with the engine in the browser |
| `just ci` | everything that CI checks |

## Finding your way

[AGENTS.md](AGENTS.md) maps the code. It is written for people as much as for
their agents, and has the rules that are easy to break without noticing. The
short version:

- A new format is one converter in `src/render/source/`. Neither renderer knows
  about formats.
- A new theme is one TOML file and three lines in `src/theme/builtin.rs`.
  [docs/themes.md](docs/themes.md) explains the settings.
- Every document could have been made to do harm. Text is cleaned before it
  reaches the terminal and escaped before it reaches Typst.

Look at what you changed in a real terminal, and at the PDF. Tests don't see
that a line is in the wrong place.

## Sending a change

Keep a pull request to one thing, with a test that fails without it. Commits
follow [Conventional Commits](https://www.conventionalcommits.org), such as
`fix(tui): keep the cursor on the page`, and say why in the body. If people will
notice the change, add a line under "Unreleased" in the
[changelog](CHANGELOG.md).

## Releasing

1. Rename "Unreleased" in the changelog to the version and the date, and merge
   that. The section becomes the notes of the release.
2. `just release-dry-run 0.2.0`, then `just release 0.2.0`.

GitHub does the rest: it tags the version, builds the packages, tries each one
where it gets installed, and publishes them to GitHub, crates.io, the AUR, and
the Homebrew tap. If one of the last three fails, run that job again. The
packages can be built without a release from the "Packages" workflow.

The emoji font is a crate of its own, `silkprint-emoji`, because of its size.
Publish it by hand if the font changes: `cargo publish -p silkprint-emoji`.

//! Names the language of a source file.

use std::path::Path;
use std::sync::LazyLock;

use syntect::parsing::{SyntaxReference, SyntaxSet};

/// Syntaxes shared by every highlighter: the set `bat` ships, which is also
/// what Typst highlights code blocks with.
pub fn syntax_set() -> &'static SyntaxSet {
    static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
    &SYNTAXES
}

/// Names the syntax set lacks or would read as something rarer. Each row maps
/// file names and extensions to a language token.
const KNOWN_NAMES: &[(&str, &[&str])] = &[
    (
        "json",
        &[
            ".babelrc",
            ".eslintrc",
            ".swcrc",
            "flake.lock",
            "composer.lock",
            "deno.lock",
            "bun.lock",
            "jsonc",
            "json5",
            "jsonl",
            "ndjson",
            "geojson",
            "topojson",
            "jsonld",
            "webmanifest",
            "har",
            "gltf",
            "avsc",
            "code-workspace",
        ],
    ),
    (
        "yaml",
        &[
            ".clang-format",
            ".clang-tidy",
            ".clangd",
            ".prettierrc",
            ".yamllint",
            "cff",
            "yarn.lock",
            "Procfile",
        ],
    ),
    ("toml", &["pdm.toml"]),
    ("javascript", &["mjs", "cjs", "jsx", "es6"]),
    (
        "cpp",
        &[
            "cu", "cuh", "ino", "tpp", "txx", "ixx", "cppm", "metal", "cl",
        ],
    ),
    ("c", &["h"]),
    (
        "ini",
        &[
            "conf", "cnf", "service", "socket", "timer", "mount", "target", "path", "slice",
            "network", "netdev", "link", ".npmrc", ".flake8", "prefs", "theme",
        ],
    ),
    (
        "xml",
        &[
            "plist",
            "xsl",
            "csproj",
            "fsproj",
            "vbproj",
            "props",
            "targets",
            "xliff",
            "xlf",
            "kml",
            "gpx",
            "wsdl",
            "rdf",
            "atom",
            "resx",
            "nuspec",
            "storyboard",
            "xib",
            "ui",
            "glade",
            "ncx",
            "opf",
            "fb2",
        ],
    ),
    (
        "bash",
        &[
            "ksh",
            "csh",
            "tcsh",
            "bats",
            "command",
            "zsh-theme",
            "install",
        ],
    ),
    ("makefile", &["justfile", ".justfile", "just", "Kbuild"]),
    ("dockerfile", &["Containerfile", "containerfile"]),
    (
        "python",
        &[
            "BUILD",
            "WORKSPACE",
            "Tiltfile",
            "meson.build",
            "meson_options.txt",
            "ipy",
            "star",
            "sage",
        ],
    ),
    ("css", &["pcss", "postcss"]),
    (
        "html",
        &[
            "astro",
            "hbs",
            "handlebars",
            "mustache",
            "ejs",
            "liquid",
            "njk",
        ],
    ),
    ("scala", &["mill"]),
    ("f#", &["fs"]),
    ("glsl", &["hlsl", "slang"]),
    ("mermaid", &["mmd", "mermaid"]),
    ("typ", &["typ"]),
    ("powershell", &["ps1", "psm1", "psd1"]),
    (
        "gitignore",
        &[
            ".dockerignore",
            ".npmignore",
            ".prettierignore",
            ".eslintignore",
            ".ignore",
            ".rgignore",
            ".fdignore",
            ".helmignore",
            ".gcloudignore",
            "CODEOWNERS",
        ],
    ),
    ("env", &[".env", ".envrc"]),
];

/// Extensions the syntax set claims that usually mean something else.
const NOT_CODE: &[&str] = &[
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "txt", "group", "hosts", "passwd", "man", "tab",
    "build", "url", "msg", "exclude",
];

/// Tokens that read better than the one derived from a syntax's own name.
const TOKENS: &[(&str, &str)] = &[
    ("Bourne Again Shell (bash)", "bash"),
    ("Assembly (x86_64)", "asm"),
    ("AsciiDoc (Asciidoctor)", "adoc"),
    ("Groff/troff", "groff"),
    ("Graphviz (DOT)", "dot"),
    ("Protocol Buffer", "proto"),
    ("TypeScriptReact", "tsx"),
    ("reStructuredText", "rst"),
    ("orgmode", "org"),
    ("Git Ignore", "gitignore"),
    ("Git Config", "gitconfig"),
    ("Git Attributes", "gitattributes"),
    ("VimL", "vim"),
    ("Dockerfile (with bash)", "dockerfile"),
];

/// Language of a file going by its name alone.
pub fn by_name(name: &str) -> Option<String> {
    let known = |wanted: &str| {
        KNOWN_NAMES
            .iter()
            .find(|(_, names)| names.contains(&wanted))
            .map(|(token, _)| (*token).to_string())
    };
    let from_set = |wanted: &str| syntax_set().find_syntax_by_extension(wanted).map(token);
    if let Some(token) = known(name).or_else(|| from_set(name)) {
        return Some(token);
    }
    // `page.html.erb` is Rails HTML, not plain Ruby: try the longest suffix.
    let lower = name.to_lowercase();
    lower
        .char_indices()
        .filter(|(_, ch)| *ch == '.')
        .map(|(idx, _)| &lower[idx + 1..])
        .filter(|ext| !ext.is_empty() && !NOT_CODE.contains(ext))
        .find_map(|ext| known(ext).or_else(|| from_set(ext)))
}

/// Language of a script or patch going by how it starts.
pub fn by_content(text: &str) -> Option<String> {
    let first = text.lines().next().unwrap_or_default();
    let telling = [
        "#!",
        "<?php",
        "<?xml",
        "%YAML",
        "diff --git ",
        "-----BEGIN ",
    ];
    if !telling.iter().any(|start| first.starts_with(start)) {
        return None;
    }
    // The set's patterns expect the line break to be there.
    let found = syntax_set().find_syntax_by_first_line(&format!("{first}\n"));
    found.map(token).or_else(|| {
        // An interpreter the set has no pattern for, such as `#!/usr/bin/lua`.
        let command = first.strip_prefix("#!")?;
        let program = command
            .split_whitespace()
            .map(|word| word.rsplit('/').next().unwrap_or(word))
            .find(|word| *word != "env" && !word.starts_with('-') && !word.contains('='))?;
        let program = program.trim_end_matches(|ch: char| ch.is_ascii_digit() || ch == '.');
        syntax_set().find_syntax_by_token(program).map(token)
    })
}

/// Language of a code block from the name an author or a highlighter gave it.
/// `None` for the many ways to say there is none.
pub fn by_label(label: &str) -> Option<String> {
    let label = label.trim().to_lowercase();
    let label = label.strip_prefix("source-").unwrap_or(&label);
    match label {
        "" | "text" | "plain" | "plaintext" | "none" | "nohighlight" | "default" | "raw"
        | "notranslate" | "output" | "txt" => None,
        _ => Some(by_known_label(label).unwrap_or_else(|| label.replace(['`', ' '], ""))),
    }
}

/// Like [`by_label`], but only for names some highlighter would recognise.
pub fn by_known_label(label: &str) -> Option<String> {
    let label = label.to_lowercase();
    let alias = match label.as_str() {
        "console" | "shell" | "shell-session" | "shellsession" | "shellscript" | "zsh" => "bash",
        "ipython" | "ipython2" | "ipython3" | "py3" | "pycon" | "python3" | "sage" => "python",
        "node" | "nodejs" | "jsx" => "javascript",
        "golang" => "go",
        "docker" => "dockerfile",
        "ir" => "r",
        "objc" | "objectivec" => "objective-c",
        "csharp" => "c#",
        "cplusplus" => "c++",
        "vimscript" => "vim",
        "ps" | "pwsh" | "powershell" => return Some("powershell".to_string()),
        "mermaid" => return Some(label),
        "math" => return None,
        other => other,
    };
    syntax_set().find_syntax_by_token(alias).map(token)
}

/// A short token for a syntax that any highlighter using the set resolves.
fn token(syntax: &SyntaxReference) -> String {
    if let Some((_, token)) = TOKENS.iter().find(|(name, _)| *name == syntax.name) {
        return (*token).to_string();
    }
    let name = syntax.name.to_lowercase().replace(' ', "-");
    let resolves = |token: &str| {
        syntax_set()
            .find_syntax_by_token(token)
            .is_some_and(|found| found.name == syntax.name)
    };
    if resolves(&name) {
        return name;
    }
    syntax
        .file_extensions
        .iter()
        .find(|ext| resolves(ext) && !ext.contains(char::is_whitespace))
        .cloned()
        .unwrap_or(name)
}

/// Whether a C header holds C++.
pub fn is_cpp_header(path: &Path, text: &str) -> bool {
    path.extension().is_some_and(|ext| ext == "h")
        && text.lines().map(str::trim_start).any(|line| {
            [
                "class ",
                "namespace ",
                "template",
                "using ",
                "public:",
                "constexpr ",
            ]
            .iter()
            .any(|start| line.starts_with(start))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_get_the_language_a_reader_expects() {
        for (name, expected) in [
            ("main.rs", "rust"),
            ("Cargo.toml", "toml"),
            ("Cargo.lock", "toml"),
            ("app.tsx", "tsx"),
            ("app.ts", "typescript"),
            ("index.mjs", "javascript"),
            ("run.sh", "bash"),
            (".zshrc", "bash"),
            ("Dockerfile", "dockerfile"),
            ("Makefile", "makefile"),
            ("justfile", "makefile"),
            ("config.yml", "yaml"),
            ("Program.cs", "c#"),
            ("Program.fs", "f#"),
            ("a.cpp", "c++"),
            ("a.h", "c"),
            ("a.py", "python"),
            ("BUILD.bazel", "python"),
            ("nginx.conf", "nginx"),
            ("redis.conf", "ini"),
            ("flow.mmd", "mermaid"),
            ("schema.proto", "proto"),
            ("main.tf", "terraform"),
            ("query.sql", "sql"),
            ("fix.patch", "diff"),
            ("SCRIPT.PY", "python"),
            (".gitignore", "gitignore"),
            (".dockerignore", "gitignore"),
            ("page.html.erb", "rails"),
            ("server.log", "log"),
        ] {
            assert_eq!(by_name(name).as_deref(), Some(expected), "{name}");
        }
        for name in [
            "notes.txt",
            "README",
            "server.log.1",
            "data.unknown",
            "LICENSE",
        ] {
            assert_eq!(by_name(name), None, "{name}");
        }
    }

    #[test]
    fn scripts_are_recognised_by_their_first_line() {
        for (text, expected) in [
            ("#!/usr/bin/env python3\nprint()", Some("python")),
            ("#!/bin/sh\necho", Some("bash")),
            ("#!/usr/bin/env -S node --flag\n", Some("javascript")),
            ("#!/usr/bin/lua5.4\n", Some("lua")),
            ("<?php echo 1;", Some("php")),
            ("diff --git a/x b/x\n", Some("diff")),
            ("From the beginning\n", None),
            ("", None),
        ] {
            assert_eq!(by_content(text).as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn every_token_leads_back_to_a_syntax() {
        let unknown_to_the_set = ["mermaid", "typ", "powershell"];
        for (token, _) in KNOWN_NAMES {
            assert!(
                unknown_to_the_set.contains(token)
                    || syntax_set().find_syntax_by_token(token).is_some(),
                "{token}"
            );
        }
        for syntax in syntax_set().syntaxes() {
            if syntax.hidden || syntax.file_extensions.is_empty() {
                continue;
            }
            let token = token(syntax);
            assert!(!token.contains(char::is_whitespace), "{token}");
        }
    }
}

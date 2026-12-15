//! Structural documentation invariants run by `just check-boundary`.
//!
//! These checks inspect repository files and source text only (no fixtures, no OS
//! APIs) so they run on every OS and catch structural documentation drift before a
//! PR is opened:
//! - Every workspace member in `Cargo.toml` is documented in `AGENTS.md` and
//!   `docs/guide/architecture.md`.
//! - Every CLI subcommand in `crates/ferros/src/main.rs` is documented in
//!   `docs/guide/cli.md`.
//! - Every Starlight sidebar slug in `website/astro.config.mjs` matches a file in
//!   `docs/guide/`, and every page in `docs/guide/` is reachable from the sidebar.
//! - Every relative file link and `/docs/...` site link in canonical docs resolves.

#![cfg_attr(
    test,
    allow(clippy::string_slice, reason = "tests slice text they built; a panic fails the test")
)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf
{
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve repository root")
}

fn extract_quoted(line: &str, out: &mut Vec<String>)
{
    let mut rest = line;
    while let Some(start) = rest.find('"') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('"') else {
            break;
        };
        out.push(rest[..end].to_owned());
        rest = &rest[end + 1..];
    }
}

fn parse_workspace_members(manifest: &str) -> Vec<String>
{
    let mut in_array = false;
    let mut out = Vec::new();
    for raw_line in manifest.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if in_array {
            extract_quoted(line, &mut out);
            if line.contains(']') {
                break;
            }
        } else if let Some(rest) = line.strip_prefix("members")
            && let Some(after_eq) = rest.trim_start().strip_prefix('=')
            && let Some(after_bracket) = after_eq.trim_start().strip_prefix('[')
        {
            in_array = true;
            extract_quoted(after_bracket, &mut out);
            if after_bracket.contains(']') {
                break;
            }
        }
    }
    out
}

fn pascal_to_kebab(name: &str) -> String
{
    let mut out = String::new();
    for (idx, ch) in name.chars().enumerate() {
        if ch.is_uppercase() {
            if idx > 0 {
                out.push('-');
            }
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Extract top-level variant names from `enum Commands { ... }` in `crates/ferros/src/main.rs`.
fn parse_cli_subcommands(main_rs: &str) -> Vec<String>
{
    let start = main_rs
        .find("enum Commands")
        .expect("find `enum Commands` in crates/ferros/src/main.rs");
    let body_open = main_rs[start..].find('{').expect("find `{` for `enum Commands`");
    let body = &main_rs[start + body_open + 1..];

    let mut depth = 1usize;
    let mut variants = Vec::new();
    for raw_line in body.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        if depth == 1 && !line.is_empty() && !line.starts_with('#') && !line.starts_with('}') {
            let ident: String = line.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if ident.chars().next().is_some_and(char::is_uppercase) {
                variants.push(pascal_to_kebab(&ident));
            }
        }
        for ch in line.chars() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return variants;
                    }
                }
                _ => {}
            }
        }
    }
    variants
}

fn collect_guide_files(dir: &Path, out: &mut Vec<PathBuf>)
{
    let entries = fs::read_dir(dir).unwrap_or_else(|err| panic!("read_dir {}: {err}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_guide_files(&path, out);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("md" | "mdx"))
            && !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('_'))
        {
            out.push(path);
        }
    }
}

fn guide_slug(guide_root: &Path, file: &Path) -> String
{
    let rel = file
        .strip_prefix(guide_root)
        .expect("file under docs/guide")
        .to_string_lossy()
        .replace('\\', "/");
    let without_ext = rel.strip_suffix(".mdx").or_else(|| rel.strip_suffix(".md")).unwrap_or(&rel);
    let slug = if without_ext == "index" {
        ""
    } else if let Some(prefix) = without_ext.strip_suffix("/index") {
        prefix
    } else {
        without_ext
    };
    if slug.is_empty() {
        "docs".to_owned()
    } else {
        format!("docs/{slug}")
    }
}

fn parse_sidebar_slugs(astro_config: &str) -> BTreeSet<String>
{
    let mut slugs = BTreeSet::new();
    let needle = "slug: '";
    let mut rest = astro_config;
    while let Some(idx) = rest.find(needle) {
        rest = &rest[idx + needle.len()..];
        let Some(end) = rest.find('\'') else {
            break;
        };
        slugs.insert(rest[..end].to_owned());
        rest = &rest[end + 1..];
    }
    slugs
}

/// Extract Markdown link targets `[...](target)` while ignoring fenced code blocks and
/// inline code spans.
fn extract_markdown_links(content: &str) -> Vec<(usize, String)>
{
    let mut links = Vec::new();
    let mut in_fence = false;
    let mut fence_char = '`';

    for (line_idx, raw_line) in content.lines().enumerate() {
        let trimmed = raw_line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let ch = trimmed.chars().next().unwrap_or('`');
            if !in_fence {
                in_fence = true;
                fence_char = ch;
            } else if ch == fence_char {
                in_fence = false;
            }
            continue;
        }
        if in_fence {
            continue;
        }

        // Strip inline code spans (`...`) on this line so code examples aren't parsed as links.
        let mut stripped = String::with_capacity(raw_line.len());
        let mut in_code = false;
        for ch in raw_line.chars() {
            if ch == '`' {
                in_code = !in_code;
                continue;
            }
            if !in_code {
                stripped.push(ch);
            }
        }

        let bytes = stripped.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b']' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
                let target_start = i + 2;
                let mut depth = 1usize;
                let mut j = target_start;
                while j < bytes.len() && depth > 0 {
                    match bytes[j] {
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    if depth > 0 {
                        j += 1;
                    }
                }
                if depth == 0 {
                    let raw_target = stripped[target_start..j].trim();
                    let target = raw_target
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim_start_matches('<')
                        .trim_end_matches('>');
                    if !target.is_empty() {
                        links.push((line_idx + 1, target.to_owned()));
                    }
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    links
}

#[test]
fn workspace_members_are_documented()
{
    let root = repo_root();
    let manifest = fs::read_to_string(root.join("Cargo.toml")).expect("read Cargo.toml");
    let members = parse_workspace_members(&manifest);
    assert!(!members.is_empty(), "expected at least one workspace member");

    let agents_md = fs::read_to_string(root.join("AGENTS.md")).expect("read AGENTS.md");
    let arch_md = fs::read_to_string(root.join("docs/guide/architecture.md")).expect("read docs/guide/architecture.md");

    let mut missing = Vec::new();
    for member in &members {
        let name = member.strip_prefix("crates/").unwrap_or(member);
        let needle = format!("`{name}`");
        if !agents_md.contains(&needle) {
            missing.push(format!("AGENTS.md is missing workspace crate {needle}"));
        }
        if !arch_md.contains(&needle) {
            missing.push(format!(
                "docs/guide/architecture.md is missing workspace crate {needle} (run `just gen-docs`)"
            ));
        }
    }
    assert!(missing.is_empty(), "undocumented workspace crates:\n{}", missing.join("\n"));
}

#[test]
fn cli_subcommands_are_documented()
{
    let root = repo_root();
    let main_rs = fs::read_to_string(root.join("crates/ferros/src/main.rs")).expect("read crates/ferros/src/main.rs");
    let cli_md = fs::read_to_string(root.join("docs/guide/cli.md")).expect("read docs/guide/cli.md");

    let subcommands = parse_cli_subcommands(&main_rs);
    assert!(!subcommands.is_empty(), "expected CLI subcommands in enum Commands");

    let mut missing = Vec::new();
    for sub in &subcommands {
        let needle = format!("`ferros {sub}");
        if !cli_md.contains(&needle) {
            missing.push(format!(
                "docs/guide/cli.md is missing CLI subcommand `{sub}` (run `just gen-docs`)"
            ));
        }
    }
    assert!(missing.is_empty(), "undocumented CLI subcommands:\n{}", missing.join("\n"));
}

#[test]
fn sidebar_slugs_match_docs_guide()
{
    let root = repo_root();
    let guide_root = root.join("docs/guide");
    let mut files = Vec::new();
    collect_guide_files(&guide_root, &mut files);

    let guide_slugs: BTreeSet<String> = files.iter().map(|file| guide_slug(&guide_root, file)).collect();
    let astro_config = fs::read_to_string(root.join("website/astro.config.mjs")).expect("read website/astro.config.mjs");
    let sidebar_slugs = parse_sidebar_slugs(&astro_config);

    let missing_files: Vec<&String> = sidebar_slugs.difference(&guide_slugs).collect();
    let orphaned_pages: Vec<&String> = guide_slugs.difference(&sidebar_slugs).collect();

    assert!(
        missing_files.is_empty() && orphaned_pages.is_empty(),
        "Starlight sidebar and docs/guide/ are out of sync:\n  sidebar slugs with no file: {missing_files:?}\n  docs/guide \
         pages missing from sidebar: {orphaned_pages:?}"
    );
}

#[test]
fn canonical_doc_links_resolve()
{
    let root = repo_root();
    let guide_root = root.join("docs/guide");

    let mut guide_files = Vec::new();
    collect_guide_files(&guide_root, &mut guide_files);
    let guide_slugs: BTreeSet<String> = guide_files.iter().map(|file| guide_slug(&guide_root, file)).collect();

    let mut docs_to_check: Vec<PathBuf> = vec![
        root.join("AGENTS.md"),
        root.join("README.md"),
        root.join("CONTRIBUTING.md"),
        root.join("ROADMAP.md"),
        root.join("website/README.md"),
        root.join("docs/adr/README.md"),
    ];
    for entry in fs::read_dir(root.join("crates")).expect("read crates/") {
        let dir = entry.expect("crate entry").path();
        if !dir.is_dir() {
            continue;
        }
        for name in ["AGENTS.md", "README.md"] {
            let candidate = dir.join(name);
            if candidate.exists() {
                docs_to_check.push(candidate);
            }
        }
    }
    docs_to_check.extend(guide_files);

    let mut broken = Vec::new();
    for doc in docs_to_check {
        let content = fs::read_to_string(&doc).unwrap_or_else(|err| panic!("read {}: {err}", doc.display()));
        let parent = doc.parent().expect("doc parent dir");
        let rel_doc = doc.strip_prefix(&root).unwrap_or(&doc).display().to_string();

        for (line_no, target) in extract_markdown_links(&content) {
            if target.starts_with("http://")
                || target.starts_with("https://")
                || target.starts_with("mailto:")
                || target.starts_with('#')
            {
                continue;
            }
            let path_part = target.split('#').next().unwrap_or("").split('?').next().unwrap_or("");
            if path_part.is_empty() {
                continue;
            }
            if let Some(site_path) = path_part.strip_prefix('/') {
                if let Some(docs_slug) = site_path.trim_end_matches('/').strip_prefix("docs") {
                    let normalized = if docs_slug.is_empty() {
                        "docs".to_owned()
                    } else {
                        format!("docs{docs_slug}")
                    };
                    if !guide_slugs.contains(&normalized) {
                        broken.push(format!("{rel_doc}:{line_no}: broken site link `{target}`"));
                    }
                }
                continue;
            }
            let resolved = parent.join(path_part);
            if !resolved.exists() {
                let expected = resolved.strip_prefix(&root).unwrap_or(&resolved).display();
                broken.push(
                    format!("{rel_doc}:{line_no}: broken relative link `{target}`") + &format!(" (expected {expected})"),
                );
            }
        }
    }

    assert!(broken.is_empty(), "broken documentation links:\n{}", broken.join("\n"));
}

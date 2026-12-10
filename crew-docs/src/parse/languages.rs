use tree_sitter::Language;

pub struct LanguageSpec {
    pub name: &'static str,
    pub language: Language,
    pub tags_query: String,
    /// The tags query captures call references. Where it does not (Swift), every identifier is treated
    /// as a possible call so the language still gets a call graph.
    pub has_call_refs: bool,
}

/// The stock Rust tags query only sees `f()` and `x.f()`; most Rust calls go through a path
/// (`scan::run()`, `Client::new()`, `Vec::<T>::new()`).
const RUST_PATH_CALLS: &str = r#"
(call_expression function: (scoped_identifier name: (identifier) @name)) @reference.call
(call_expression function: (generic_function function: (scoped_identifier name: (identifier) @name))) @reference.call
(call_expression function: (generic_function function: (identifier) @name)) @reference.call
"#;

/// Grammar and tags query for a file, by extension. `None` means the file is mapped as a whole.
pub fn for_path(path: &str) -> Option<LanguageSpec> {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    let js_tags = tree_sitter_javascript::TAGS_QUERY;

    let (name, language, tags_query, has_call_refs): (&str, Language, String, bool) =
        match ext.as_str() {
            "rs" => (
                "rust",
                tree_sitter_rust::LANGUAGE.into(),
                format!("{}\n{RUST_PATH_CALLS}", tree_sitter_rust::TAGS_QUERY),
                true,
            ),
            "py" => (
                "python",
                tree_sitter_python::LANGUAGE.into(),
                tree_sitter_python::TAGS_QUERY.into(),
                true,
            ),
            "js" | "jsx" | "mjs" | "cjs" => (
                "javascript",
                tree_sitter_javascript::LANGUAGE.into(),
                js_tags.into(),
                true,
            ),
            "ts" | "mts" | "cts" => (
                "typescript",
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                format!("{js_tags}\n{}", tree_sitter_typescript::TAGS_QUERY),
                true,
            ),
            "tsx" => (
                "tsx",
                tree_sitter_typescript::LANGUAGE_TSX.into(),
                format!("{js_tags}\n{}", tree_sitter_typescript::TAGS_QUERY),
                true,
            ),
            "go" => (
                "go",
                tree_sitter_go::LANGUAGE.into(),
                tree_sitter_go::TAGS_QUERY.into(),
                true,
            ),
            "java" => (
                "java",
                tree_sitter_java::LANGUAGE.into(),
                tree_sitter_java::TAGS_QUERY.into(),
                true,
            ),
            "swift" => (
                "swift",
                tree_sitter_swift::LANGUAGE.into(),
                // The grammar's own query has no pattern for `extension Foo { … }`, and its method
                // pattern then tags the whole extension under its first function's name. Named first,
                // an extension is a container called after the type it extends.
                format!("(class_declaration name: [(user_type) (array_type) (dictionary_type) (optional_type)] @name) @definition.extension\n\n{}", tree_sitter_swift::TAGS_QUERY),
                false,
            ),
            _ => return None,
        };

    Some(LanguageSpec {
        name,
        language,
        tags_query,
        has_call_refs,
    })
}

/// Text files worth mapping as a whole when no grammar exists. Everything else (images, lockfiles,
/// data) is left out of the map entirely.
pub fn is_unparsed_source(path: &str) -> bool {
    const EXTS: &[&str] = &[
        "kt", "kts", "rb", "php", "cs", "c", "h", "cc", "cpp", "hpp", "m", "mm", "scala", "ex",
        "exs", "dart", "lua", "sh", "vue", "svelte", "sql", "erl", "clj", "hs", "ml", "fs", "r",
        "pl", "zig",
    ];

    path.rsplit_once('.')
        .map(|(_, ext)| EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter::Query;

    #[test]
    fn every_tags_query_compiles() {
        for path in ["a.rs", "a.py", "a.js", "a.ts", "a.tsx", "a.go", "a.java", "a.swift"] {
            let spec = for_path(path).unwrap();

            assert!(
                Query::new(&spec.language, &spec.tags_query).is_ok(),
                "{path}"
            );
        }
    }

    #[test]
    fn unsupported_languages_fall_back() {
        assert!(for_path("App.kt").is_none());
        assert!(is_unparsed_source("App.kt"));
        assert!(!is_unparsed_source("logo.png"));
        assert!(for_path("Makefile").is_none());
    }
}

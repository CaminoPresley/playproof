//! The languages we can parse. Most come from ast-grep; GDScript and Luau are our own additions.
use ast_grep_core::language::Language;
use ast_grep_core::matcher::{Pattern, PatternBuilder, PatternError};
use ast_grep_core::tree_sitter::{LanguageExt, StrDoc, TSLanguage};
use ast_grep_language::{CSharp, Cpp, JavaScript, Rust, Tsx, TypeScript};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Lang {
    CSharp,
    Cpp,
    Rust,
    GDScript,
    /// Plain Lua too: the Luau grammar reads both.
    Lua,
    JavaScript,
    TypeScript,
    Tsx,
}

impl Lang {
    pub fn of(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "cs" => Self::CSharp,
            "cpp" | "cc" | "cxx" | "c" | "h" | "hpp" | "hh" | "hxx" | "inl" => Self::Cpp,
            "rs" => Self::Rust,
            "gd" => Self::GDScript,
            "lua" | "luau" => Self::Lua,
            "js" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::CSharp => "C#",
            Self::Cpp => "C++",
            Self::Rust => "Rust",
            Self::GDScript => "GDScript",
            Self::Lua => "Lua",
            Self::JavaScript => "JavaScript",
            Self::TypeScript | Self::Tsx => "TypeScript",
        }
    }
}

impl Language for Lang {
    /// Rules write `$NAME` for "anything". Where a language does not allow `$` in a name, the parser sees another letter.
    fn expando_char(&self) -> char {
        match self {
            Self::CSharp => CSharp.expando_char(),
            Self::Cpp => Cpp.expando_char(),
            Self::Rust => Rust.expando_char(),
            Self::GDScript => '_',
            _ => '$',
        }
    }

    fn pre_process_pattern<'q>(&self, query: &'q str) -> Cow<'q, str> {
        match self {
            Self::CSharp => CSharp.pre_process_pattern(query),
            Self::Cpp => Cpp.pre_process_pattern(query),
            Self::Rust => Rust.pre_process_pattern(query),
            Self::GDScript => gdscript_pattern(query),
            _ => Cow::Borrowed(query),
        }
    }

    fn kind_to_id(&self, kind: &str) -> u16 {
        self.get_ts_language().id_for_node_kind(kind, true)
    }

    fn field_to_id(&self, field: &str) -> Option<u16> {
        self.get_ts_language().field_id_for_name(field).map(|id| id.get())
    }

    fn build_pattern(&self, builder: &PatternBuilder) -> Result<Pattern, PatternError> {
        builder.build(|source| StrDoc::try_new(source, *self))
    }
}

impl LanguageExt for Lang {
    fn get_ts_language(&self) -> TSLanguage {
        match self {
            Self::CSharp => CSharp.get_ts_language(),
            Self::Cpp => Cpp.get_ts_language(),
            Self::Rust => Rust.get_ts_language(),
            Self::GDScript => tree_sitter_gdscript::LANGUAGE.into(),
            Self::Lua => tree_sitter_luau::LANGUAGE.into(),
            Self::JavaScript => JavaScript.get_ts_language(),
            Self::TypeScript => TypeScript.get_ts_language(),
            Self::Tsx => Tsx.get_ts_language(),
        }
    }
}

/// Turns `$NAME` and `$$$NAME` into `_NAME` and `___NAME`, and leaves node paths such as `$Player` alone.
fn gdscript_pattern(query: &str) -> Cow<'_, str> {
    let mut out = String::with_capacity(query.len());
    let mut rest = query;
    while let Some(start) = rest.find('$') {
        out.push_str(&rest[..start]);
        let dollars = rest[start..].len() - rest[start..].trim_start_matches('$').len();
        rest = &rest[start + dollars..];
        let name = rest.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or_default();
        let any = name.is_empty() && dollars == 3;
        let meta = name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
            && !name.contains(|c: char| c.is_ascii_lowercase());
        out.push_str(&if any || meta { "_" } else { "$" }.repeat(dollars));
    }
    out.push_str(rest);
    Cow::Owned(out)
}

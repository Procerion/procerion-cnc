//! The CNC tools' own catalog on top of `procerion-i18n`.
pub use procerion_i18n::code;
const CATALOG: &str = include_str!("../translations.tsv");
/// Installs the catalog and the language given with `--language <code>`, else the stored one.
pub fn load() {
    procerion_i18n::install(&[CATALOG]);
    procerion_i18n::load_language_file();
    let args: Vec<String> = std::env::args().collect();
    procerion_i18n::apply_language_argument(&args);
}
/// The text in the current language (the catalog is installed on first use).
pub fn tr(text: &str) -> &str {
    procerion_i18n::install(&[CATALOG]);
    procerion_i18n::tr(text)
}
/// Translates a template and inserts the values in place of each `{}`.
pub fn format(text: &str, values: &[&str]) -> String {
    procerion_i18n::install(&[CATALOG]);
    procerion_i18n::format(text, values)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_is_valid() {
        procerion_i18n::validate(CATALOG).unwrap();
    }
    /// Every `tr("…")` and `i18n::format("…")` literal has a catalog row.
    #[test]
    fn every_translated_literal_has_a_catalog_row() {
        let mut keys = std::collections::HashSet::new();
        for row in CATALOG.lines() {
            for field in row.split('\t').take(2) {
                keys.insert(field.replace("\\n", "\n"));
            }
        }
        let mut missing = Vec::new();
        let mut files = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
        while let Some(path) = files.pop() {
            if path.is_dir() {
                files.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") || path.ends_with("i18n.rs") {
                continue;
            }
            let mut text = std::fs::read_to_string(&path).unwrap();
            // A long call has its text on the next line.
            while let Some(at) = text.find("(\n").or_else(|| text.find("( ")) {
                text.remove(at + 1);
            }
            for call in ["i18n::tr(\"", " tr(\"", "(tr(\"", "i18n::format(\"", " format(\"", "(format(\""] {
                for (at, _) in text.match_indices(call) {
                    // `push_str("…")` is not a translation.
                    if text[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let rest = &text[at + call.len()..];
                    let mut literal = String::new();
                    let mut chars = rest.chars();
                    while let Some(c) = chars.next() {
                        match c {
                            '"' => break,
                            '\\' => match chars.next() {
                                Some('n') => literal.push('\n'),
                                Some(other) => literal.push(other),
                                None => break,
                            },
                            c => literal.push(c),
                        }
                    }
                    if !keys.contains(&literal) {
                        missing.push(format!("{}: {literal}", path.display()));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "missing catalog rows:\n{}", missing.join("\n"));
    }
}

// SPDX-License-Identifier: AGPL-3.0-only

//! Reads the sources of the app for English that reaches the screen without a translation.

use super::*;
use std::path::PathBuf;

/// Texts that are known to lack one. `raw` never passes through `loc`, `open` has no wording, and
/// `name` is a word that Nota ea4778c2 also shows without a key, with the place where it does.
/// Read when the test runs, so that a rebuilt list needs no rebuilt test.
const LIST: &str = "src/settings/translations/untranslated.tsv";
/// Rebuilds the list from the sources.
const REBUILD: &str = "NDMS_LIST_UNTRANSLATED=1 cargo test --locked --offline -p ndms-desktop \
    --bin ndms-desktop f2138_new_text_on_the_screen";

const WIDGETS: &[&str] = &[
    "button",
    "checkbox",
    "collapsing",
    "colored_label",
    "heading",
    "hyperlink_to",
    "label",
    "link",
    "menu_button",
    "monospace",
    "radio",
    "radio_value",
    "selectable_label",
    "selectable_value",
    "small",
    "small_button",
    "strong",
    "toggle_value",
    "weak",
];
const FUNCTIONS: &[&str] = &[
    "hint_text",
    "labeled",
    "on_disabled_hover_text",
    "on_hover_text",
    "quiet_button",
    "secondary",
    "selected_text",
    "strong",
];
const CONSTRUCTORS: &[&str] = &[
    "Button",
    "CollapsingHeader",
    "Label",
    "RichText",
    "WidgetText",
    "Window",
];
/// Calls whose strings are looked up, or are never shown.
const LOOKUPS: &[&str] = &["count", "loc", "loc_count", "loc_format", "t", "text", "tr"];
const SILENT: &[&str] = &[
    "color",
    "contains",
    "ends_with",
    "expect",
    "from_id_salt",
    "get",
    "id_salt",
    "push_id",
    "role",
    "starts_with",
    "with",
];

#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    /// A string and the line where it starts.
    Text(String, usize),
    Mark(char),
}

fn tokens(source: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut rest = source;
    let mut line = 1;
    while let Some(next) = rest.chars().next() {
        let skipped = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").map_or(rest.len(), |end| end + 2)
        } else if let Some((text, length)) = string(rest) {
            found.push(Token::Text(text, line));
            length
        } else if next == '\'' {
            // A character, else the name of a lifetime.
            let mut inside = rest[1..].char_indices();
            match (inside.next(), inside.next()) {
                (Some((_, '\\')), _) => 4 + rest[3..].find('\'').unwrap_or(0),
                (_, Some((at, '\''))) => at + 2,
                _ => 1,
            }
        } else if next.is_alphanumeric() || next == '_' {
            let length = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            found.push(Token::Word(rest[..length].to_owned()));
            length
        } else {
            if !next.is_whitespace() {
                found.push(Token::Mark(next));
            }
            next.len_utf8()
        };
        line += rest[..skipped].matches('\n').count();
        rest = &rest[skipped..];
    }
    found
}

/// The string literal at the start of `source` and its length in bytes.
fn string(source: &str) -> Option<(String, usize)> {
    let body = source.strip_prefix('b').unwrap_or(source);
    let prefix = source.len() - body.len();
    if let Some(raw) = body.strip_prefix('r') {
        let marks = raw.len() - raw.trim_start_matches('#').len();
        let start = prefix + 1 + marks + 1;
        raw[marks..].strip_prefix('"')?;
        let end = format!("\"{}", "#".repeat(marks));
        let length = source[start..].find(&end)?;
        return Some((
            source[start..start + length].to_owned(),
            start + length + end.len(),
        ));
    }
    let mut text = String::new();
    let mut inside = body.strip_prefix('"')?.char_indices();
    while let Some((at, next)) = inside.next() {
        match next {
            '"' => return Some((text, prefix + at + 2)),
            '\\' => match inside.next()?.1 {
                'n' => text.push('\n'),
                't' => text.push('\t'),
                'u' => {
                    let code: String = inside
                        .by_ref()
                        .map(|(_, digit)| digit)
                        .take_while(|&digit| digit != '}')
                        .filter(char::is_ascii_hexdigit)
                        .collect();
                    text.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
                }
                '\n' => {
                    let trimmed = inside.as_str().trim_start().len();
                    while inside.as_str().len() > trimmed {
                        inside.next();
                    }
                }
                other => text.push(other),
            },
            next => text.push(next),
        }
    }
    None
}

fn mark(token: Option<&Token>, expected: char) -> bool {
    matches!(token, Some(Token::Mark(found)) if *found == expected)
}

fn word(token: Option<&Token>) -> &str {
    match token {
        Some(Token::Word(word)) => word,
        _ => "",
    }
}

/// The index after the bracket that closes the one at `open`.
fn after_group(tokens: &[Token], open: usize) -> usize {
    let mut depth = 0;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        match token {
            Token::Mark('(' | '[' | '{') => depth += 1,
            Token::Mark(')' | ']' | '}') => depth -= 1,
            _ => (),
        }
        if depth == 0 {
            return index + 1;
        }
    }
    tokens.len()
}

/// Drops the items that only tests compile.
fn shipped(tokens: Vec<Token>) -> Vec<Token> {
    let mut drop = vec![false; tokens.len()];
    let mut at = 0;
    while at < tokens.len() {
        if !(mark(tokens.get(at), '#') && mark(tokens.get(at + 1), '[')) {
            at += 1;
            continue;
        }
        let mut end = after_group(&tokens, at + 1);
        let names: Vec<_> = (at + 2..end)
            .map(|index| word(tokens.get(index)))
            .filter(|word| !word.is_empty())
            .take(3)
            .collect();
        if !matches!(
            names[..],
            ["test"] | ["cfg", "test", ..] | ["cfg", "all", "test"]
        ) {
            at = end;
            continue;
        }
        while mark(tokens.get(end), '#') {
            end = after_group(&tokens, end + 1);
        }
        while end < tokens.len() && !matches!(tokens[end], Token::Mark(';' | ')' | ']' | '}')) {
            let body = mark(tokens.get(end), '{');
            if matches!(tokens[end], Token::Mark('(' | '[' | '{')) {
                end = after_group(&tokens, end);
            } else {
                end += 1;
            }
            if body {
                break;
            }
        }
        drop[at..end.min(tokens.len())].fill(true);
        at = end;
    }
    let mut drop = drop.into_iter();
    tokens
        .into_iter()
        .filter(|_| !drop.next().unwrap())
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Call {
    Shown,
    Lookup,
    Silent,
    Other,
}

fn call(tokens: &[Token], open: usize) -> Call {
    let name = open.checked_sub(1).map_or("", |at| word(tokens.get(at)));
    let before = |back: usize| open.checked_sub(back).and_then(|at| tokens.get(at));
    let method = mark(before(2), '.');
    let receiver = word(before(3));
    match name {
        // `Slider::text` labels the slider, the other `text` calls look a label up.
        "text" if method && !matches!(receiver, "" | "language" | "translation" | "tr") => {
            Call::Other
        }
        "text" if method && receiver.is_empty() => {
            let end = open.saturating_sub(3);
            let start = (0..end)
                .rev()
                .find(|&at| mark(tokens.get(at), '(') && after_group(tokens, at) == end + 1);
            match start.map_or("", |at| word(tokens.get(at - 1))) {
                "translation" | "ui_language" | "of" | "preview" => Call::Lookup,
                _ => Call::Shown,
            }
        }
        "format" if method => Call::Lookup,
        "new" if CONSTRUCTORS.contains(&word(before(4))) => Call::Shown,
        "new" if word(before(4)) == "Id" => Call::Silent,
        name if SILENT.contains(&name) => Call::Silent,
        name if LOOKUPS.contains(&name) => Call::Lookup,
        name if FUNCTIONS.contains(&name) => Call::Shown,
        name if method && receiver.ends_with("ui") && WIDGETS.contains(&name) => Call::Shown,
        _ => Call::Other,
    }
}

fn lacks_wording(text: &str) -> bool {
    Language::Japanese.builtin_text(text) == text && !references().any(|entry| entry.label == text)
}

/// A text that lacks a translation: its kind in the list, and its words.
type Lacking = (&'static str, String);

/// The texts of one source file that lack a translation, with their lines.
fn untranslated(source: &str) -> Vec<(Lacking, usize)> {
    let tokens = shipped(tokens(source));
    let mut calls = Vec::new();
    let mut found = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Mark('(') => calls.push(call(&tokens, index)),
            Token::Mark('{') => calls.push(Call::Other),
            Token::Mark('[') => {
                let index = index.checked_sub(1).and_then(|at| tokens.get(at));
                let key = matches!(index, Some(Token::Word(_) | Token::Mark(')' | ']')));
                let arguments = calls.last() == Some(&Call::Lookup);
                calls.push([Call::Other, Call::Silent][usize::from(key || arguments)]);
            }
            Token::Mark(')' | ']' | '}') => {
                calls.pop();
            }
            Token::Text(text, line) if letters(text) && !compared(&tokens, index) => {
                match calls.iter().rev().find(|call| **call != Call::Other) {
                    Some(Call::Shown) => {
                        found.push((("raw", text.clone()), *line));
                    }
                    Some(Call::Lookup) if lacks_wording(text) => {
                        found.push((("open", text.clone()), *line));
                    }
                    _ => (),
                }
            }
            _ => (),
        }
    }
    found
}

/// Whether the text is a pattern or one side of a comparison.
fn compared(tokens: &[Token], at: usize) -> bool {
    let is =
        |index: Option<usize>, expected| mark(index.and_then(|index| tokens.get(index)), expected);
    is(at.checked_sub(1), '=') && (is(at.checked_sub(2), '=') || is(at.checked_sub(2), '!'))
        || is(Some(at + 1), '=') && (is(Some(at + 2), '>') || is(Some(at + 2), '='))
        || is(Some(at + 1), '|')
}

/// Whether a person would read a word in it, outside `{…}`.
fn letters(text: &str) -> bool {
    let mut depth = 0;
    let plain: String = text
        .chars()
        .filter(|next| {
            depth += i32::from(*next == '{');
            let outside = depth == 0;
            depth -= i32::from(*next == '}');
            outside
        })
        .collect();
    plain
        .as_bytes()
        .windows(2)
        .any(|pair| pair.iter().all(u8::is_ascii_alphabetic))
}

fn sources(folder: PathBuf, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let tests = name == "tests"
            || name == "test"
            || ["test_", "tests_"]
                .iter()
                .any(|part| name.starts_with(part))
            || ["_test", "_tests"].iter().any(|part| name.ends_with(part));
        if tests {
            continue;
        }
        if path.is_dir() {
            sources(path, files);
        } else if path.extension().is_some_and(|kind| kind == "rs") {
            files.push(path);
        }
    }
}

/// The untranslated texts of the crate at `root`, as lines of the list, with their places.
fn lacking(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut files = Vec::new();
    sources(root.join("src"), &mut files);
    files.sort();
    let mut found = BTreeMap::<_, Vec<_>>::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        let file = file.strip_prefix(root).unwrap().display();
        for ((kind, text), line) in untranslated(&source) {
            found
                .entry(format!("{kind}\t{}", text.trim_end().escape_debug()))
                .or_default()
                .push(format!("apps/desktop/{file}:{line}"));
        }
    }
    found
}

/// The list, without the places of the names.
fn known(root: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(root.join(LIST))
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let mut parts = line.splitn(3, '\t');
            let (kind, text) = (parts.next().unwrap(), parts.next().unwrap());
            let kind = if kind == "name" { "raw" } else { kind };
            (format!("{kind}\t{text}"), line.to_owned())
        })
        .collect()
}

/// A person decides what is a name, so an entry keeps that mark and no new one gets it.
fn write_list(root: &Path) {
    let known = known(root);
    let mut lines: Vec<_> = lacking(root)
        .into_keys()
        .map(|text| known.get(&text).cloned().unwrap_or(text) + "\n")
        .collect();
    lines.sort();
    std::fs::write(root.join(LIST), lines.concat()).unwrap();
}

/// Where a text is neither translated nor in the list, and what to do about it.
fn unlisted(root: &Path) -> Option<String> {
    let known = known(root);
    let new: String = lacking(root)
        .into_iter()
        .filter(|(text, _)| !known.contains_key(text))
        .map(|(text, places)| format!("  {}\t{text}\n", places.join(" ")))
        .collect();
    (!new.is_empty()).then(|| {
        format!(
            "text on the screen without a translation:\n{new}\
            Pass it through `loc` and give it a wording, or list it for a translator with\n  \
            {REBUILD}"
        )
    })
}

/// A new text needs `loc` and a wording: a line in `Language::builtin_text`, or a key of Nota in
/// `translation_keys*.tsv`. Without one it belongs in the list, where a translator finds it.
#[test]
fn f2138_new_text_on_the_screen_is_translated_or_listed() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(root.join("src"), &mut files);
    assert!(files.len() > 300);
    if std::env::var_os("NDMS_LIST_UNTRANSLATED").is_some() {
        write_list(root);
    }
    if let Some(new) = unlisted(root) {
        panic!("{new}");
    }
}

#[test]
fn f2138_new_text_is_reported_with_its_place_until_the_list_is_rebuilt() {
    let crate_root = tempfile::tempdir().unwrap();
    let root = crate_root.path();
    std::fs::create_dir_all(root.join("src/settings/translations")).unwrap();
    std::fs::create_dir_all(root.join("src/panel")).unwrap();
    std::fs::write(root.join("src/panel.rs"), "fn a() {}\n").unwrap();
    write_list(root);
    assert_eq!(unlisted(root), None);
    let two = "fn a(ui: &mut Ui) {\n    ui.label(\n        \"New\\\n         text\",\n    );\n    \
        ui.label(\"New text\");\n    ui.label(\"Same line\"); }\n";
    std::fs::write(root.join("src/panel.rs"), two).unwrap();
    std::fs::write(
        root.join("src/panel/row.rs"),
        "fn b() { ui.label(\"New text\"); }",
    )
    .unwrap();
    let report = unlisted(root).unwrap();
    for part in [
        "apps/desktop/src/panel/row.rs:1 apps/desktop/src/panel.rs:6\traw\tNew text\n",
        "apps/desktop/src/panel.rs:3\traw\tNewtext\n",
        "apps/desktop/src/panel.rs:7\traw\tSame line\n",
        REBUILD,
    ] {
        assert!(report.contains(part), "{part} is not in:\n{report}");
    }
    write_list(root);
    assert_eq!(unlisted(root), None);
}

/// Nota leaves the words of a device card in English when it writes them without a key.
#[test]
fn f2138_a_name_that_nota_leaves_in_english_stays_marked_as_one() {
    let crate_root = tempfile::tempdir().unwrap();
    let root = crate_root.path();
    std::fs::create_dir_all(root.join("src/settings/translations")).unwrap();
    std::fs::write(
        root.join("src/card.rs"),
        "fn a(ui: &mut Ui) { ui.label(\"Keytrack\"); ui.label(\"Other\"); }",
    )
    .unwrap();
    std::fs::write(
        root.join(LIST),
        "name\tKeytrack\tMosaicInstrumentCard.cs:639\nname\tGone\tRackCard.cs:1\n",
    )
    .unwrap();
    let report = unlisted(root).unwrap();
    assert!(
        report.contains("raw\tOther") && !report.contains("Keytrack"),
        "{report}"
    );
    write_list(root);
    assert_eq!(
        std::fs::read_to_string(root.join(LIST)).unwrap(),
        "name\tKeytrack\tMosaicInstrumentCard.cs:639\nraw\tOther\n"
    );
    assert_eq!(unlisted(root), None);
}

#[test]
fn f2138_the_search_for_text_sees_what_the_screen_shows() {
    let source = r##"
        fn show(ui: &mut Ui, language: Language) {
            // ui.label("In a comment");
            ui.label("Plain \"quoted\" text");
            ui.add(egui::Button::new(secondary("Nested"))).on_hover_text(r#"Raw text"#);
            ui.label(format!("{count} of {total} notes"));
            ui.add(Slider::new(&mut value, 0.0..=1.0).text("Labelled slider"));
            ui.button(loc("No wording for this"));
            ui.button(loc("Cancel"));
            ui.button(tr.format("{0} without wording", &["Argument"]));
            ui.label(language.text("Neither this one"));
            ui.push_id("identifier", |ui| ui.label("In a closure"));
            ui.label(if on { "·" } else { "{name}" });
            ui.label(if kind == "compared" { "Chosen" } else { data["key"] });
            ui.label(match kind { "pattern" => "Matched", _ => loc(if on { "Cancel" } else { "No" }) });
            let quote = '"';
            log("Not shown");
        }
        #[cfg(test)]
        mod tests { fn a() { ui.label("In a test"); } }
        #[test]
        fn alone() { ui.label("In a test function"); }
        #[cfg(any(test, target_os = "macos"))]
        fn mac<'a>(ui: &'a mut Ui) { ui.heading("On macOS"); }
    "##;
    let found: BTreeSet<_> = untranslated(source)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    let expected = [
        ("open", "No wording for this"),
        ("open", "Neither this one"),
        ("open", "No"),
        ("open", "{0} without wording"),
        ("raw", "Chosen"),
        ("raw", "In a closure"),
        ("raw", "Labelled slider"),
        ("raw", "Matched"),
        ("raw", "Nested"),
        ("raw", "On macOS"),
        ("raw", "Plain \"quoted\" text"),
        ("raw", "Raw text"),
        ("raw", "{count} of {total} notes"),
    ];
    let expected: BTreeSet<_> = expected.map(|(kind, text)| (kind, text.to_owned())).into();
    assert_eq!(found, expected);
}

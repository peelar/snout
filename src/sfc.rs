//! Vue and Svelte files: the code snout reads is inside their `<script>` blocks.

use oxc_span::SourceType;

pub const EXTS: &[&str] = &["vue", "svelte"];

pub fn is_sfc(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| EXTS.contains(&ext))
}

/// The file with everything outside its `<script>` blocks blanked out. Line breaks and byte
/// offsets stay where they were, so positions in the result are positions in the file.
pub fn script(text: &str) -> (String, SourceType) {
    let b = text.as_bytes();
    let mut out: Vec<u8> = b
        .iter()
        .map(|&c| if c == b'\n' || c == b'\r' { c } else { b' ' })
        .collect();
    let (mut ts, mut jsx) = (false, false);
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"<!--") {
            i = find(b, i + 4, b"-->").map_or(b.len(), |e| e + 3);
            continue;
        }
        let opens_script = b[i..].starts_with(b"<script")
            && b.get(i + 7)
                .is_some_and(|c| c.is_ascii_whitespace() || *c == b'>');
        if !opens_script {
            i += 1;
            continue;
        }
        let Some(tag_end) = end_of_tag(b, i) else {
            break;
        };
        let attrs = &text[i + 7..tag_end];
        let body_end = find(b, tag_end + 1, b"</script").unwrap_or(b.len());
        // `<script src="…">` has no code of its own.
        if attr(attrs, "src").is_none() {
            let lang = attr(attrs, "lang").unwrap_or_default();
            ts |= lang.starts_with("ts") || lang == "typescript";
            jsx |= lang.ends_with('x');
            out[tag_end + 1..body_end].copy_from_slice(&b[tag_end + 1..body_end]);
        }
        i = body_end;
    }
    let source_type = match (ts, jsx) {
        (true, true) => SourceType::tsx(),
        (true, false) => SourceType::ts(),
        (false, true) => SourceType::jsx(),
        (false, false) => SourceType::mjs(),
    };
    // Only whole characters were copied back, so this is still UTF-8.
    (String::from_utf8(out).unwrap_or_default(), source_type)
}

fn find(b: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    b.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// The `>` that closes the tag opening at `start`, skipping quoted attribute values.
fn end_of_tag(b: &[u8], start: usize) -> Option<usize> {
    let mut quote = None;
    for (i, &c) in b.iter().enumerate().skip(start) {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == b'"' || c == b'\'' => quote = Some(c),
            None if c == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn attr(attrs: &str, name: &str) -> Option<String> {
    let mut rest = attrs;
    while let Some(pos) = rest.find(name) {
        let before_ok = rest[..pos]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace());
        let after = rest[pos + name.len()..].trim_start();
        rest = &rest[pos + name.len()..];
        if !before_ok {
            continue;
        }
        let Some(value) = after.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let value = match value.chars().next() {
            Some(q @ ('"' | '\'')) => value[1..].split(q).next().unwrap_or(""),
            _ => value.split_whitespace().next().unwrap_or(""),
        };
        return Some(value.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_script_blocks_in_place() {
        let vue = "<template>\n  <p>ü</p>\n</template>\n<script setup lang=\"ts\">\nimport a from \"./a\";\n</script>\n<!-- <script>import no from \"./no\";</script> -->\n<script>\nexport default {};\n</script>\n<style>p { color: red }</style>\n";
        let (code, source_type) = script(vue);
        assert_eq!(code.len(), vue.len());
        assert!(source_type.is_typescript() && !source_type.is_jsx());
        let lines: Vec<&str> = code.lines().map(str::trim).collect();
        assert_eq!(
            lines,
            [
                "",
                "",
                "",
                "",
                "import a from \"./a\";",
                "",
                "",
                "",
                "export default {};",
                "",
                ""
            ]
        );
    }

    #[test]
    fn reads_the_language_and_skips_external_scripts() {
        let (code, source_type) =
            script("<script src=\"./x.js\"></script><script lang='tsx'>let a = <b />;</script>");
        assert!(source_type.is_typescript() && source_type.is_jsx());
        assert_eq!(code.trim(), "let a = <b />;");
        let (_, js) = script("<script context=\"module\">export const a = 1 > 0;</script>");
        assert!(js.is_javascript());
    }
}

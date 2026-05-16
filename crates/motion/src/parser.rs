//! Parse MOTION.md files: split front matter from body, follow `extends:`.

use crate::cascade;
use crate::error::MotionError;
use crate::motion::Motion;
use std::path::{Path, PathBuf};

/// Split a markdown source into (front_matter_yaml, body).
///
/// Format: leading `---\n`, YAML mapping, `\n---\n` or `\n---\r\n`, then body.
pub fn split_front_matter(text: &str, path: &Path) -> Result<(String, String), MotionError> {
    let trimmed = text.trim_start_matches('\u{feff}');

    if !trimmed.starts_with("---\n") && !trimmed.starts_with("---\r\n") {
        return Err(MotionError::MissingFrontMatter {
            path: path.to_path_buf(),
        });
    }

    let after_open = if trimmed.starts_with("---\r\n") {
        &trimmed[5..]
    } else {
        &trimmed[4..]
    };

    let close_patterns = ["\n---\n", "\n---\r\n", "\r\n---\r\n", "\r\n---\n"];
    let mut found: Option<(usize, usize)> = None;
    for pat in close_patterns {
        if let Some(idx) = after_open.find(pat) {
            found = Some((idx, pat.len()));
            break;
        }
    }
    let (close_start, close_len) = found.ok_or_else(|| MotionError::UnterminatedFrontMatter {
        path: path.to_path_buf(),
    })?;

    let front = after_open[..close_start].to_string();
    let body = after_open[close_start + close_len..].to_string();
    Ok((front, body))
}

/// Parse a `MOTION.md` file (front matter + body) into a Motion.
pub fn parse_file(path: &Path) -> Result<Motion, MotionError> {
    let text = std::fs::read_to_string(path).map_err(|e| MotionError::Io {
        path: path.to_path_buf(),
        source: e,
    })?;
    let (front, body) = split_front_matter(&text, path)?;
    let raw: serde_json::Value = serde_yaml::from_str(&front)
        .map_err(|e| MotionError::Yaml { path: path.to_path_buf(), source: e })?;
    if !raw.is_object() && !raw.is_null() {
        return Err(MotionError::NotAMapping {
            path: path.to_path_buf(),
        });
    }
    let raw = if raw.is_null() {
        serde_json::Value::Object(serde_json::Map::new())
    } else {
        raw
    };
    Ok(Motion::from_raw(raw, body))
}

/// Load a file and recursively resolve its `extends:` chain.
///
/// `visited` tracks canonical paths to detect cycles.
pub fn load_with_extends(
    path: &Path,
    visited: &mut Vec<PathBuf>,
) -> Result<Motion, MotionError> {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if visited.contains(&canonical) {
        let mut chain = visited.clone();
        chain.push(canonical);
        return Err(MotionError::CircularExtends { chain });
    }
    visited.push(canonical);

    let m = parse_file(path)?;

    if let Some(ext_str) = m.extends() {
        let ext_path = resolve_extends_path(ext_str, path);
        if ext_path.exists() {
            let extended = load_with_extends(&ext_path, visited)?;
            let body = m.body().to_string();
            return Ok(Motion::from_raw(
                cascade::merge(extended.into_raw(), m.into_raw()),
                body,
            ));
        }
    }

    Ok(m)
}

/// Extract YAML from a `<script type="application/yaml" id="motion">...</script>`
/// block in an HTML document. Returns None if no such block is present.
///
/// Whitespace around `type=` and `id=` is tolerated; quotes may be single or
/// double. The match is case-insensitive on tag names and attribute names but
/// case-sensitive on attribute values (so `id="motion"` matches; `id="Motion"`
/// does not — keep it lowercase).
pub fn extract_inline_yaml(html: &str) -> Option<String> {
    // Find candidate script open tags. We do a coarse scan — there's no need
    // for a real HTML parser; the spec mandates an exact attribute set.
    let lower = html.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find("<script") {
        let tag_start = search_from + rel;
        let tag_end_rel = lower[tag_start..].find('>')?;
        let tag_end = tag_start + tag_end_rel;
        let tag = &html[tag_start..=tag_end];

        if tag_has_attr(tag, "type", "application/yaml") && tag_has_attr(tag, "id", "motion") {
            let body_start = tag_end + 1;
            let close = lower[body_start..].find("</script>")?;
            return Some(html[body_start..body_start + close].to_string());
        }
        search_from = tag_end + 1;
    }
    None
}

fn tag_has_attr(tag: &str, attr: &str, value: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{attr}=");
    let mut start = 0;
    while let Some(rel) = lower[start..].find(&needle) {
        let after = start + rel + needle.len();
        if after >= tag.len() {
            return false;
        }
        let quote = tag.as_bytes()[after];
        if quote != b'"' && quote != b'\'' {
            start = after;
            continue;
        }
        match tag[after + 1..].find(quote as char) {
            Some(close) => {
                let val = &tag[after + 1..after + 1 + close];
                if val == value {
                    return true;
                }
                start = after + 1 + close + 1;
            }
            None => return false,
        }
    }
    false
}

fn resolve_extends_path(ext: &str, current_file: &Path) -> PathBuf {
    if let Some(stripped) = ext.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(stripped);
        }
    }
    if Path::new(ext).is_absolute() {
        return PathBuf::from(ext);
    }
    let base = current_file.parent().unwrap_or_else(|| Path::new("."));
    base.join(ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_basic_front_matter() {
        let text = "---\nversion: 1\nname: x\n---\n\n# title\nbody\n";
        let (f, b) = split_front_matter(text, Path::new("test.md")).unwrap();
        assert_eq!(f, "version: 1\nname: x");
        assert_eq!(b, "\n# title\nbody\n");
    }

    #[test]
    fn rejects_missing_front_matter() {
        let text = "# no front matter\n";
        let err = split_front_matter(text, Path::new("test.md")).unwrap_err();
        matches!(err, MotionError::MissingFrontMatter { .. });
    }

    #[test]
    fn rejects_unterminated_front_matter() {
        let text = "---\nversion: 1\n";
        let err = split_front_matter(text, Path::new("test.md")).unwrap_err();
        matches!(err, MotionError::UnterminatedFrontMatter { .. });
    }
}

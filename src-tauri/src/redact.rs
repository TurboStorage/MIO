//! Shareable copy of a saved run: user names, folder and file paths, drive letters, serial numbers and other drive IDs, and the
//! program that started the run are gone. The numbers, the drive's model and firmware and the run's own name stay.
//! The same list and rules are in `src/runExport.ts`; one fixture tests both.

use serde_json::Value;

/// Fields left out of a redacted run.
const REMOVED_KEYS: [&str; 7] = ["journal_file", "series_file_dir", "drive_serial_hash", "target_path_hash", "launched_from", "parent_process", "start_control"];
/// Fields that name one drive, volume or person: the field stays, its value goes.
const HIDDEN_KEYS: [&str; 10] = ["started_by", "serial_number", "unique_id", "eui64", "nguid", "wwn", "uuid", "volume_label", "blockers", "lock_blockers"];
const HIDDEN: &str = "[redacted]";
/// Names under /dev that are only a number of a disk. Everything else under /dev can hold a name or a serial number.
const PLAIN_DEVICES: [&str; 12] = ["nvme", "sd", "hd", "vd", "xvd", "mmcblk", "md", "loop", "sr", "sg", "ng", "zram"];

fn is_hidden(key: Option<&str>) -> bool {
    key.is_some_and(|k| HIDDEN_KEYS.contains(&k) || k.ends_with("serial"))
}

/// "explorer.exe (pid 4120)" becomes "[program] (pid 4120)".
fn scrub_programs(text: &str) -> String {
    let mut parts: Vec<String> = text.split(" (pid ").map(str::to_string).collect();
    let last = parts.len() - 1;
    for part in &mut parts[..last] {
        let from = part.rfind(['\n', '(', ',', ':', ';']).map_or(0, |p| p + 1);
        let gap = if part[from..].starts_with(' ') { " " } else { "" };
        *part = format!("{}{gap}[program]", &part[..from]);
    }
    parts.join(" (pid ")
}

/// `rest` starts with /dev/ and the plain name of a disk, with nothing behind it that belongs to the name.
fn is_plain_device(rest: &str) -> bool {
    let Some(name) = rest.strip_prefix("/dev/") else { return false };
    let end = name.find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit())).unwrap_or(name.len());
    let behind = name[end..].chars().next();
    PLAIN_DEVICES.iter().any(|p| name[..end].starts_with(p)) && !behind.is_some_and(|c| c.is_ascii_alphanumeric() || "_/.-".contains(c))
}

/// \\server\share, \\?\Volume{...}, \Device\HarddiskVolume5\..., \??\C:\...; not \\.\PhysicalDrive1.
fn is_named_place(rest: &str) -> bool {
    let low = rest.chars().take(40).collect::<String>().to_ascii_lowercase();
    if let Some(number) = low.strip_prefix(r"\\.\physicaldrive").or_else(|| low.strip_prefix(r"\\?\physicaldrive")) {
        let behind = number.trim_start_matches(|c: char| c.is_ascii_digit());
        if behind.len() < number.len() && !behind.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '\\') {
            return false;
        }
    }
    low.starts_with(r"\device\") || low.starts_with(r"\??\") || (rest.starts_with(r"\\") && rest.trim_start_matches('\\').starts_with(|c: char| !c.is_whitespace()))
}

/// The slash that starts `rest` belongs to a web address (http:// or https://) that ends in `before`.
fn in_web_address(before: &str, rest: &str) -> bool {
    let low = before.chars().rev().take(7).collect::<Vec<_>>().into_iter().rev().collect::<String>().to_ascii_lowercase();
    rest.starts_with("//")
        && low
            .strip_suffix("https:")
            .or_else(|| low.strip_suffix("http:"))
            .is_some_and(|s| !s.ends_with(|c: char| c.is_ascii_alphanumeric() || "+.-".contains(c)))
}

/// Replaces folder, file and device paths with [path], drive letters with [drive] and the names of running programs with
/// [program]. Disk numbers (PhysicalDrive1, /dev/nvme0n1) stay. A file name can hold commas, brackets and apostrophes, so a
/// path runs to its closing quote, or else to the next ": " or the end of the line: rather too much goes than too little.
pub fn scrub_places(original: &str) -> String {
    let text = scrub_programs(original);
    let t: Vec<(usize, char)> = text.char_indices().collect();
    let at = |i: usize| t.get(i).map(|x| x.1);
    if t.len() == 2 && t[0].1.is_ascii_alphabetic() && t[1].1 == ':' {
        return "[drive]".into();
    }
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < t.len() {
        let (prev, c, next, after, rest) = (i.checked_sub(1).and_then(at), t[i].1, at(i + 1), at(i + 2), &text[t[i].0..]);
        let letter = !word(prev) && c.is_ascii_alphabetic() && next == Some(':');
        if letter && c.is_ascii_uppercase() && after.is_none_or(|a| " \t)'\",.;]".contains(a)) {
            out.push_str("[drive]");
            i += 2;
            continue;
        }
        let windows = letter && matches!(after, Some('\\' | '/'));
        let named = c == '\\' && prev != Some('\\') && is_named_place(rest);
        // /home/..., //server/share, file:///home/...
        let unix = c == '/'
            && prev.is_none_or(|p| " \t\r\n\"'`(=[<>,;:|~".contains(p))
            && rest.trim_start_matches('/').starts_with(|n: char| !n.is_whitespace())
            && !in_web_address(&text[..t[i].0], rest)
            && !is_plain_device(rest);
        if !windows && !named && !unix {
            out.push(c);
            i += 1;
            continue;
        }
        let quote = prev.filter(|p| matches!(p, '"' | '\''));
        i += 1;
        while i < t.len() && t[i].1 != '\n' && t[i].1 != '\r' {
            let ends = match quote {
                Some(q) => t[i].1 == q && !word(at(i + 1)),
                None => t[i].1 == ':' && at(i + 1) == Some(' '),
            };
            if ends {
                break;
            }
            i += 1;
        }
        out.push_str("[path]");
    }
    out
}

/// The values of the hidden fields, so that they also go where a text repeats them.
fn hidden_values(value: &Value, key: Option<&str>, into: &mut Vec<String>) {
    match value {
        Value::String(s) if is_hidden(key) && s.trim().chars().count() >= 5 => into.push(s.trim().to_string()),
        Value::Array(items) => items.iter().for_each(|v| hidden_values(v, key, into)),
        Value::Object(map) => map.iter().for_each(|(k, v)| hidden_values(v, if k == "value" || is_hidden(key) { key } else { Some(k) }, into)),
        _ => {}
    }
}

fn redact_value(value: &mut Value, key: Option<&str>, hidden: &[String]) {
    match value {
        Value::String(s) if is_hidden(key) => *s = HIDDEN.into(),
        Value::String(s) => {
            let text = hidden.iter().fold(s.clone(), |text, h| text.replace(h.as_str(), HIDDEN));
            *s = scrub_places(&text);
        }
        Value::Array(items) => items.iter_mut().for_each(|v| redact_value(v, key, hidden)),
        Value::Object(map) => {
            map.retain(|k, _| !REMOVED_KEYS.contains(&k.as_str()));
            for (k, v) in map.iter_mut() {
                redact_value(v, if k == "value" || is_hidden(key) { key } else { Some(k) }, hidden);
            }
        }
        _ => {}
    }
}

/// Redacts one saved run, or a list of them, in place.
pub fn redact(run: &mut Value) {
    let mut hidden = Vec::new();
    hidden_values(run, None, &mut hidden);
    hidden.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    hidden.dedup();
    redact_value(run, None, &hidden);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_example_is_redacted_the_same_way_as_in_the_app() {
        let example: Value = serde_json::from_str(include_str!("../../scripts/checks/fixtures/redact/run.json")).unwrap();
        let mut run = example["saved"].clone();
        redact(&mut run);
        assert_eq!(run, example["shared"]);
        for (text, want) in example["texts"].as_object().unwrap() {
            assert_eq!(scrub_places(text), want.as_str().unwrap(), "{text}");
        }
    }
}

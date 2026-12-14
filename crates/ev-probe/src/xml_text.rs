//! Plain-text extraction from an event's XML, used when a provider has no
//! message resource for an event. A tiny purpose-built scanner: the event
//! schema is fixed, and no XML library is worth a dependency here.

/// Text of the `EventData` or `UserData` section as `Name: value` lines.
pub fn event_data_text(xml: &str) -> String {
    let section = ["EventData", "UserData"]
        .iter()
        .find_map(|tag| between(xml, &format!("<{tag}"), &format!("</{tag}>")));
    let Some(section) = section else {
        return String::new();
    };
    // Skip the rest of the opening tag.
    let section = match section.find('>') {
        Some(i) => &section[i + 1..],
        None => return String::new(),
    };
    let mut lines = Vec::new();
    let mut rest = section;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else { break };
        let tag = &after[..end];
        rest = &after[end + 1..];
        if tag.starts_with('/') || tag.ends_with('/') || tag.starts_with('?') {
            continue;
        }
        let name = tag.split_whitespace().next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name);
        let Some(close) = rest.find('<') else { break };
        let value = &rest[..close];
        rest = &rest[close..];
        if value.trim().is_empty() {
            continue; // a container element; its children follow
        }
        let label = attribute(tag, "Name").unwrap_or_else(|| {
            if local == "Data" {
                String::new()
            } else {
                local.to_string()
            }
        });
        let value = unescape(value.trim());
        if label.is_empty() {
            lines.push(value);
        } else {
            lines.push(format!("{label}: {value}"));
        }
    }
    lines.join("\n")
}

fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = s.find(open)?;
    let rest = &s[start..];
    let end = rest.find(close)?;
    Some(&rest[..end])
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let key = format!("{name}=\"");
    let start = tag.find(&key)? + key.len();
    let end = tag[start..].find('"')?;
    Some(unescape(&tag[start..start + end]))
}

/// Decode the five XML entities and numeric references.
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        let Some(semi) = after.find(';') else {
            out.push_str(after);
            return out;
        };
        let entity = &after[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") => u32::from_str_radix(&e[2..], 16)
                .ok()
                .and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => out.push(c),
            None => out.push_str(&after[..=semi]),
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    out
}

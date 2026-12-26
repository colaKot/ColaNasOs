//! 演员头像对外地址（迁移自 `src/modules/video/actor-avatars.ts#actorAvatarUrlOf`）。

use colanas_core::json_util::js_string;
use serde_json::Value;

pub(crate) fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn looks_like_image(url: &str) -> bool {
    let lower = url.to_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    if lower.contains("actor_unknow") {
        return false;
    }
    for ext in [".jpg", ".jpeg", ".png", ".webp", ".gif", ".avif"] {
        let mut from = 0usize;
        while let Some(pos) = lower[from..].find(ext) {
            let end = from + pos + ext.len();
            if end == lower.len() || lower[end..].starts_with('?') {
                return true;
            }
            from = from + pos + 1;
        }
    }
    false
}

pub fn profile_avatar(profile: Option<&str>) -> String {
    let raw = profile.unwrap_or("").trim();
    if raw.is_empty() {
        return String::new();
    }
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw) else {
        return String::new();
    };
    match obj.get("avatarUrl") {
        None | Some(Value::Null) => String::new(),
        Some(v) => js_string(Some(v)).trim().to_string(),
    }
}

pub fn actor_avatar_url_of(
    id: &str,
    thumb_path: Option<&str>,
    avatar_file: Option<&str>,
    profile: Option<&str>,
) -> Option<String> {
    let file = avatar_file.unwrap_or("").trim();
    let thumb = thumb_path.unwrap_or("").trim();
    let profile_url = profile_avatar(profile);
    let ok = !file.is_empty() || looks_like_image(thumb) || looks_like_image(&profile_url);
    if !ok {
        return None;
    }
    Some(format!(
        "/api/v1/video/actor/avatar?key={}",
        encode_uri_component(id)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatar_url_gate() {
        assert_eq!(actor_avatar_url_of("k1", None, None, None), None);
        assert_eq!(
            actor_avatar_url_of("k 1", Some("https://x/a.jpg"), None, None),
            Some("/api/v1/video/actor/avatar?key=k%201".into())
        );
        assert_eq!(
            actor_avatar_url_of("k", Some("https://x/a.jpg?w=1"), None, None),
            Some("/api/v1/video/actor/avatar?key=k".into())
        );
        assert_eq!(
            actor_avatar_url_of("k", Some("https://x/actor_unknow.jpg"), None, None),
            None
        );
        assert_eq!(
            actor_avatar_url_of("k", None, None, Some(r#"{"avatarUrl":"https://x/p.png"}"#)),
            Some("/api/v1/video/actor/avatar?key=k".into())
        );
        assert_eq!(
            actor_avatar_url_of("k", None, Some("a.png"), None),
            Some("/api/v1/video/actor/avatar?key=k".into())
        );
    }
}

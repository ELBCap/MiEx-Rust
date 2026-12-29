use super::value::Error;
use super::Value;
use crate::session::Session;
use crate::util::java;
use crate::util::json::{self, JsonExt, ObjectExt};
use crate::util::log;
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::time::Duration;

const DEFAULT_SKIN: &str = "minecraft:entity/player/wide/steve";

/// The addresses of the skins that have been looked up, by player name or UUID.
#[derive(Debug, Default)]
pub struct ProfileCache(Mutex<FxHashMap<String, Option<String>>>);

/// The skin of a player, given as a name or as the `profile` of a block or item.
pub fn texture(session: &Session, profile: &Value) -> Result<Cow<'static, str>, Error> {
    let url = match profile {
        Value::Text(name) => look_up_name(session, name),
        Value::Compound(_) | Value::Dict(_) => {
            let profile = profile.children();
            let from_properties = profile.get("properties").and_then(skin_in_properties);
            from_properties.or_else(|| match (profile.get("id").and_then(uuid), profile.get("name")) {
                (Some(uuid), _) => look_up_uuid(session, &uuid),
                (None, Some(Value::Text(name))) => look_up_name(session, name),
                _ => None,
            })
        }
        _ => None,
    };
    Ok(match url.filter(|url| is_trusted(url)) {
        Some(url) => session.download_texture(&format!("skins/{:x}", java::string_hash(&url)), &url).into(),
        None => DEFAULT_SKIN.into(),
    })
}

/// Worlds can contain any address, but skins only come from these hosts.
fn is_trusted(url: &str) -> bool {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    let host = rest.and_then(|r| r.split(['/', '?', '#']).next()).unwrap_or_default();
    [".minecraft.net", ".mojang.com"].iter().any(|domain| host.ends_with(domain))
}

fn uuid(id: &Value) -> Option<String> {
    if let Value::Text(id) = id {
        return Some(id.replace('-', "")).filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    let parts = id.children();
    let mut res = String::with_capacity(32);
    for part in ["0", "1", "2", "3"] {
        let value = parts.get(part)?.as_int().ok()?;
        res.push_str(&format!("{:08x}", value as u32));
    }
    Some(res)
}

fn skin_in_properties(properties: &Value) -> Option<String> {
    properties.children().values().find_map(|property| {
        let property = property.children();
        let is_textures = property.get("name")?.as_text().ok()? == "textures";
        if is_textures { skin_in_textures(&property.get("value")?.as_text().ok()?) } else { None }
    })
}

/// Reads the encoded value of a `textures` property.
fn skin_in_textures(encoded: &str) -> Option<String> {
    let textures = json::parse_bytes(&decode_base64(encoded)?).ok()?;
    textures.field("textures")?.field("SKIN")?.get_text("url")
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut res = Vec::with_capacity(text.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in text.trim().trim_end_matches('=').bytes() {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        buffer = buffer << 6 | u32::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            res.push((buffer >> bits) as u8);
        }
    }
    Some(res)
}

fn look_up_name(session: &Session, name: &str) -> Option<String> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    cached(session, name, || {
        let profile = request(&format!("https://api.mojang.com/users/profiles/minecraft/{name}"))?;
        look_up_uuid(session, &profile.get_text("id").filter(|id| id.bytes().all(|b| b.is_ascii_hexdigit()))?)
    })
}

fn look_up_uuid(session: &Session, uuid: &str) -> Option<String> {
    cached(session, uuid, || {
        let profile = request(&format!("https://sessionserver.mojang.com/session/minecraft/profile/{uuid}"))?;
        profile.get_array("properties")?.iter().find_map(|property| {
            let is_textures = property.field("name")?.text()? == "textures";
            if is_textures { skin_in_textures(&property.get_text("value")?) } else { None }
        })
    })
}

fn cached(session: &Session, key: &str, look_up: impl FnOnce() -> Option<String>) -> Option<String> {
    if session.options.offline {
        return None;
    }
    let cache = &session.builtins.profiles.0;
    if let Some(known) = cache.lock().get(key) {
        return known.clone();
    }
    let url = look_up();
    cache.lock().insert(key.to_owned(), url.clone());
    url
}

fn request(url: &str) -> Option<json::Value> {
    let response = ureq::get(url).timeout(Duration::from_secs(10)).call();
    match response.map_err(|e| e.to_string()).and_then(|r| r.into_string().map_err(|e| e.to_string())) {
        Ok(text) => json::parse(&text).ok(),
        Err(e) => {
            log::warn_once(format_args!("Could not look up a player skin: {e}"));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbt::Tag;

    #[test]
    fn reads_the_skin_of_a_profile() {
        // {"textures":{"SKIN":{"url":"http://textures.minecraft.net/texture/ab"}}}
        let encoded = "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHA6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvYWIifX19";
        let url = skin_in_textures(encoded).unwrap();
        assert_eq!(url, "http://textures.minecraft.net/texture/ab");
        assert!(is_trusted(&url));
        assert!(!is_trusted("http://example.com/textures.minecraft.net/a.png"));
        assert_eq!(decode_base64("YWI=").unwrap(), b"ab");
    }

    #[test]
    fn joins_the_parts_of_a_uuid() {
        let tag = Tag::IntArray(vec![1, -1, 0x1234, -2]);
        assert_eq!(uuid(&Value::from(&tag)).unwrap(), "00000001ffffffff00001234fffffffe");
    }
}

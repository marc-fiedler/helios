//! Pictures, video and audio a model (or a tool it used) produced, on their way to the client
//! (docs/CHAT_API.md §5.1).
//!
//! Providers disagree on how they send media, so every known shape is read here and becomes one
//! [`Media`]. Clients get it embedded as a `data:` URL: they talk to Helios only. A web address is
//! therefore downloaded by Helios, and since a model can influence which address that is, only
//! `https` to public addresses is followed (no redirects, no proxy, pinned DNS answer).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures::StreamExt;
use serde_json::Value;

/// How many files one run hands to its client.
pub const MAX_PER_RUN: usize = 16;
const FETCH_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
}

impl MediaKind {
    pub const ALL: [Self; 3] = [Self::Image, Self::Video, Self::Audio];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
        }
    }

    /// The kind a MIME type belongs to.
    pub fn of_mime(mime: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| mime.strip_prefix(k.as_str()).is_some_and(|rest| rest.starts_with('/')))
    }
}

/// One file. `url` is a `data:` URL once [`embed`] accepted it; before that it may be a web address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub kind: MediaKind,
    pub url: String,
}

fn text<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| value.get(*k).and_then(Value::as_str)).filter(|s| !s.is_empty())
}

impl Media {
    /// Base64 data with its MIME type; `None` when that is not a picture, video or audio.
    pub fn base64(mime: &str, data: &str) -> Option<Self> {
        let kind = MediaKind::of_mime(mime)?;
        (!data.is_empty()).then(|| Self { kind, url: format!("data:{mime};base64,{data}") })
    }

    fn at(kind: MediaKind, url: &str) -> Option<Self> {
        let kind = url.strip_prefix("data:").and_then(MediaKind::of_mime).unwrap_or(kind);
        let known = ["data:", "https://", "http://"].iter().any(|scheme| url.starts_with(scheme));
        known.then(|| Self { kind, url: url.to_string() })
    }

    /// Base64 without a MIME type: the first bytes decide, else `assumed`.
    fn unlabelled(data: &str, assumed: Option<&str>) -> Option<Self> {
        if data.starts_with("data:") {
            return Self::at(MediaKind::Image, data);
        }
        let head: String = data.chars().filter(|c| !c.is_ascii_whitespace()).take(16).collect();
        let sniffed = STANDARD.decode(head).ok().and_then(|bytes| sniff(&bytes));
        Self::base64(sniffed.or(assumed)?, data)
    }

    /// A file in a tool result that is meant to be seen: MCP lets a tool address content to the
    /// assistant only (a screenshot it works from), and that stays with the model.
    pub fn for_user(block: &Value) -> Option<Self> {
        let audience = block.pointer("/annotations/audience").and_then(Value::as_array);
        if block["type"] == "text" || audience.is_some_and(|a| !a.iter().any(|v| v == "user")) {
            return None;
        }
        Self::from_part(block, None)
    }

    /// One content part or list entry, in any of the shapes providers, gateways and MCP use.
    /// `hint` is the kind implied by the list it came from.
    pub fn from_part(part: &Value, hint: Option<MediaKind>) -> Option<Self> {
        if let Value::String(entry) = part {
            // An address, or (as some local servers send pictures) bare base64.
            return Self::at(hint?, entry).or_else(|| Self::unlabelled(entry, None));
        }
        // OpenAI style: {"image_url": {"url": …}} (and video_url / audio_url).
        for kind in MediaKind::ALL {
            if let Some(entry) = part.get(format!("{}_url", kind.as_str())) {
                return Self::at(kind, entry.as_str().or_else(|| text(entry, &["url"]))?);
            }
        }
        // {"type": "input_audio" | "output_audio", "input_audio": {"data", "format"}}.
        for key in ["input_audio", "output_audio"] {
            if let Some(audio) = part.get(key) {
                return Self::base64(audio_mime(text(audio, &["format"])), text(audio, &["data"])?);
            }
        }
        // Gemini: {"inlineData": {"mimeType", "data"}}.
        if let Some(inline) = part.get("inlineData").or_else(|| part.get("inline_data")) {
            return Self::base64(text(inline, &["mimeType", "mime_type"])?, text(inline, &["data"])?);
        }
        // Anthropic: {"source": {"type": "base64", "media_type", "data"}}.
        if let Some(source) = part.get("source").filter(|s| s.is_object()) {
            return Self::base64(text(source, &["media_type"])?, text(source, &["data"])?);
        }
        // An MCP embedded resource.
        if let Some(resource) = part.get("resource") {
            return Self::base64(text(resource, &["mimeType"])?, text(resource, &["blob"])?);
        }
        let mime = text(part, &["mimeType", "mime_type"]);
        let kind = mime.and_then(MediaKind::of_mime).or(hint);
        // MCP image/audio content, and `b64_json` entries.
        if let Some(data) = text(part, &["b64_json", "data"]) {
            if let Some(mime) = mime {
                return Self::base64(mime, data);
            }
            // `b64_json` is the picture APIs' name, so it means a picture when nothing else says.
            let assumed = match kind.or_else(|| part.get("b64_json").map(|_| MediaKind::Image)) {
                Some(MediaKind::Image) => Some("image/png"),
                Some(MediaKind::Video) => Some("video/mp4"),
                Some(MediaKind::Audio) => Some(audio_mime(text(part, &["format"]))),
                None => None,
            };
            return Self::unlabelled(data, assumed);
        }
        Self::at(kind?, text(part, &["url"])?)
    }

    /// Every file of a message or delta: content parts, `images` / `videos` / `audios` lists and
    /// an `audio` object with a URL. (Streamed `audio.data` fragments are joined by the caller.)
    pub fn from_message(message: &Value) -> Vec<Self> {
        let list = |key: &str| message.get(key).and_then(Value::as_array).into_iter().flatten();
        let mut found: Vec<Self> =
            list("content").filter(|p| p["type"] != "text").filter_map(|p| Self::from_part(p, None)).collect();
        for (key, kind) in [("images", MediaKind::Image), ("videos", MediaKind::Video), ("audios", MediaKind::Audio)] {
            found.extend(list(key).filter_map(|p| Self::from_part(p, Some(kind))));
        }
        if let Some(url) = message.pointer("/audio/url").and_then(Value::as_str) {
            found.extend(Self::at(MediaKind::Audio, url));
        }
        found
    }
}

fn audio_mime(format: Option<&str>) -> &'static str {
    match format {
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("opus" | "ogg") => "audio/ogg",
        Some("aac") => "audio/aac",
        _ => "audio/wav",
    }
}

/// The MIME type the first bytes announce.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    let at = |offset: usize, magic: &[u8]| bytes.get(offset..offset + magic.len()) == Some(magic);
    Some(match () {
        _ if at(0, b"\x89PNG") => "image/png",
        _ if at(0, b"\xff\xd8\xff") => "image/jpeg",
        _ if at(0, b"GIF8") => "image/gif",
        _ if at(0, b"RIFF") && at(8, b"WEBP") => "image/webp",
        _ if at(0, b"RIFF") && at(8, b"WAVE") => "audio/wav",
        _ if at(4, b"ftyp") => "video/mp4",
        _ if at(0, b"\x1a\x45\xdf\xa3") => "video/webm",
        _ if at(0, b"ID3") || at(0, b"\xff\xfb") => "audio/mpeg",
        _ if at(0, b"OggS") => "audio/ogg",
        _ if at(0, b"fLaC") => "audio/flac",
        _ => return None,
    })
}

/// The bytes of a streamed audio answer as one file. OpenAI streams headerless 16-bit mono PCM at
/// 24 kHz, which no player opens, so that gets a WAV header.
pub fn streamed_audio(bytes: Vec<u8>, format: Option<&str>) -> Option<Media> {
    if bytes.is_empty() {
        return None;
    }
    let (mime, bytes) = match (sniff(&bytes), format) {
        (Some(mime), _) => (mime, bytes),
        (None, Some(format)) if format != "pcm16" => (audio_mime(Some(format)), bytes),
        _ => {
            let length = u32::try_from(bytes.len()).ok()?;
            let mut wav = Vec::with_capacity(bytes.len() + 44);
            wav.extend(b"RIFF");
            wav.extend((length + 36).to_le_bytes());
            wav.extend(b"WAVEfmt ");
            wav.extend(16u32.to_le_bytes());
            wav.extend(1u16.to_le_bytes()); // PCM
            wav.extend(1u16.to_le_bytes()); // mono
            wav.extend(24_000u32.to_le_bytes());
            wav.extend(48_000u32.to_le_bytes()); // bytes per second
            wav.extend(2u16.to_le_bytes());
            wav.extend(16u16.to_le_bytes());
            wav.extend(b"data");
            wav.extend(length.to_le_bytes());
            wav.extend(bytes);
            ("audio/wav", wav)
        }
    };
    Media::base64(mime, &STANDARD.encode(bytes))
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..20).contains(&b)))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return public_v4(v4);
    }
    let [a, b, ..] = ip.segments();
    // Global unicast only, without Teredo, documentation and 6to4 (which wrap other addresses).
    (a & 0xe000) == 0x2000 && !(a == 0x2001 && (b == 0 || b == 0x0db8)) && a != 0x2002
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

async fn download(address: &str, kind: MediaKind, max: usize) -> Result<Media, String> {
    let url = reqwest::Url::parse(address).map_err(|_| "its address is not valid".to_string())?;
    if url.scheme() != "https" {
        return Err("only https addresses are downloaded".into());
    }
    let host = url.host_str().ok_or("its address has no host")?.trim_matches(['[', ']']).to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|_| "its host cannot be resolved".to_string())?
        .collect();
    if resolved.is_empty() || !resolved.iter().all(|a| public(a.ip())) {
        return Err("its host is not a public address".into());
    }
    let client = reqwest::Client::builder()
        .resolve_to_addrs(&host, &resolved)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(FETCH_TIMEOUT)
        .build()
        .map_err(|_| "the download could not be set up".to_string())?;
    // The address may be signed: errors must not repeat it.
    let response = client.get(url).send().await.map_err(|_| "the download failed".to_string())?;
    if !response.status().is_success() {
        return Err(format!("the download answered HTTP {}", response.status().as_u16()));
    }
    let declared = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or_default().trim().to_ascii_lowercase());
    let mut bytes = Vec::new();
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        bytes.extend_from_slice(&chunk.map_err(|_| "the download broke off".to_string())?);
        if bytes.len() > max {
            return Err(too_large(max));
        }
    }
    let mime = declared
        .filter(|m| MediaKind::of_mime(m).is_some())
        .or_else(|| sniff(&bytes).map(str::to_string))
        .ok_or_else(|| format!("it is not a {}", kind.as_str()))?;
    Media::base64(&mime, &STANDARD.encode(bytes)).ok_or_else(|| "it is empty".into())
}

fn too_large(max: usize) -> String {
    format!("it is larger than {} MB", max / 1024 / 1024)
}

/// `media` as an embedded file of at most `max` bytes, or why it cannot be one.
pub async fn embed(media: &Media, max: usize) -> Result<Media, String> {
    let Some(data) = media.url.strip_prefix("data:") else { return download(&media.url, media.kind, max).await };
    let (meta, payload) = data.split_once(',').ok_or("its data URL is malformed")?;
    let mime = meta.strip_suffix(";base64").ok_or("its data URL is not base64")?;
    if payload.len() / 4 * 3 > max {
        return Err(too_large(max));
    }
    let kind = MediaKind::of_mime(mime).ok_or("it is not a picture, video or audio file")?;
    Ok(Media { kind, url: media.url.clone() })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn every_known_shape_is_read() {
        let png = "data:image/png;base64,AAAA";
        for (part, kind, url) in [
            (json!({"type": "image_url", "image_url": {"url": png}}), MediaKind::Image, png),
            (json!({"video_url": "https://x.test/v.mp4"}), MediaKind::Video, "https://x.test/v.mp4"),
            (json!({"audio_url": {"url": "data:audio/ogg;base64,BB"}}), MediaKind::Audio, "data:audio/ogg;base64,BB"),
            (json!({"input_audio": {"data": "CC", "format": "mp3"}}), MediaKind::Audio, "data:audio/mpeg;base64,CC"),
            (
                json!({"inlineData": {"mimeType": "video/mp4", "data": "DD"}}),
                MediaKind::Video,
                "data:video/mp4;base64,DD",
            ),
            (
                json!({"type": "image", "data": "EE", "mimeType": "image/jpeg"}),
                MediaKind::Image,
                "data:image/jpeg;base64,EE",
            ),
            (
                json!({"type": "image", "source": {"type": "base64", "media_type": "image/gif", "data": "FF"}}),
                MediaKind::Image,
                "data:image/gif;base64,FF",
            ),
            (
                json!({"type": "resource", "resource": {"mimeType": "audio/wav", "blob": "GG"}}),
                MediaKind::Audio,
                "data:audio/wav;base64,GG",
            ),
        ] {
            assert_eq!(Media::from_part(&part, None), Some(Media { kind, url: url.into() }), "{part}");
        }
        let message = json!({"content": [{"type": "text", "text": "hi"}], "images": [{"b64_json": "AA"}],
            "videos": ["https://x.test/v"], "audios": [{"url": "https://x.test/a"}]});
        let kinds: Vec<MediaKind> = Media::from_message(&message).iter().map(|m| m.kind).collect();
        assert_eq!(kinds, MediaKind::ALL);
        for nothing in [json!({"type": "text", "text": "x"}), json!({"image_url": "file:///etc/passwd"})] {
            assert_eq!(Media::from_part(&nothing, None), None, "{nothing}");
        }
        assert_eq!(Media::base64("text/html", "AA"), None);
    }

    #[test]
    fn base64_without_a_type_is_recognised_by_its_bytes() {
        let jpeg = STANDARD.encode(b"\xff\xd8\xff\xe0 jpeg bytes");
        let labelled = format!("data:image/jpeg;base64,{jpeg}");
        // As a `b64_json` entry of a list or of the content, and as a bare string.
        for message in [
            json!({"images": [{"b64_json": jpeg}]}),
            json!({"content": [{"type": "output_image", "b64_json": jpeg}]}),
            json!({"images": [jpeg]}),
            json!({"images": [labelled]}),
        ] {
            let found = Media::from_message(&message);
            assert_eq!(found, [Media { kind: MediaKind::Image, url: labelled.clone() }], "{message}");
        }
        // Unrecognisable bytes: a picture only where the field says so.
        assert_eq!(Media::from_part(&json!({"b64_json": "AAAA"}), None).unwrap().url, "data:image/png;base64,AAAA");
        assert_eq!(Media::from_part(&json!({"data": "AAAA"}), None), None);
        assert_eq!(Media::from_part(&json!("not a file"), Some(MediaKind::Image)), None);
    }

    #[test]
    fn headerless_audio_becomes_a_wav_file() {
        let media = streamed_audio(vec![0; 4], Some("pcm16")).unwrap();
        let bytes = STANDARD.decode(media.url.strip_prefix("data:audio/wav;base64,").unwrap()).unwrap();
        assert_eq!((bytes.len(), sniff(&bytes)), (48, Some("audio/wav")));
        assert!(streamed_audio(b"ID3x".to_vec(), None).unwrap().url.starts_with("data:audio/mpeg"));
        assert_eq!(streamed_audio(Vec::new(), None), None);
    }

    #[tokio::test]
    async fn only_public_https_is_downloaded_and_size_is_limited() {
        let image = |url: &str| Media { kind: MediaKind::Image, url: url.into() };
        for (url, why) in [
            ("http://example.com/a.png", "https"),
            ("https://127.0.0.1/a.png", "public"),
            ("https://localhost/a.png", "public"),
            ("https://[::1]/a.png", "public"),
            ("https://169.254.169.254/latest", "public"),
            ("https://10.0.0.1/a", "public"),
            ("data:text/html;base64,AAAA", "not a picture"),
            ("data:image/png,raw", "base64"),
        ] {
            let error = embed(&image(url), 1024).await.unwrap_err();
            assert!(error.contains(why), "{url}: {error}");
        }
        let big = image(&format!("data:image/png;base64,{}", "A".repeat(4096)));
        assert!(embed(&big, 1024).await.unwrap_err().contains("larger"));
        for private in ["::ffff:192.168.0.1", "fd00::1", "fe80::1", "2002:7f00:1::", "100.64.0.1"] {
            assert!(!public(private.parse().unwrap()), "{private}");
        }
        assert!(public("93.184.216.34".parse().unwrap()) && public("2606:4700::1111".parse().unwrap()));
    }
}

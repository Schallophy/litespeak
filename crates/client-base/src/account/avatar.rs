//! The myTeamSpeak account avatar: where the reference points, and how its bytes
//! are fetched.
//!
//! The account REST surface carries no avatar field. The user service does:
//!
//! 1. `requestContactsAvatar` with an `AvatarRequestID.MYTSKey` (packed as a
//!    `google.protobuf.Any`) identifies the signed-in account. Its reply's
//!    `AvatarInfo` holds one entry per presence state. The live service names
//!    an absolute storage URL for the own avatar, which is fetched directly.
//! 2. A reply that names a bare file instead goes through
//!    `requestAvatarSignedUrl`, which maps file names to signed URLs.
//! 3. `GET` the storage URL **without** the account bearer token: it is a
//!    storage URL, not an account API call.
//!
//! The field numbers were read out of the official client's embedded protobuf
//! descriptor, not guessed. `RequestContactsAvatarInfoRequest` is
//! `session = 1`, repeated `id = 2`; an `AvatarRequestID` is `key = 1` (an
//! `Any` whose value is a `MYTSKey` with bytes `id = 1`); the response is
//! repeated `data = 1` (each entry `id = 1`, `info = 2`) and `error_code = 2`;
//! `AvatarData` is `info = 1`; `AvatarInfo` is repeated `map = 1`; each map
//! entry is `state = 1` (`AVATAR_STATE_ONLINE = 2`) and `name = 2`.
//!
//! `AvatarSignedUrlRequest` is `session = 1`, repeated `file_names = 2`;
//! `AvatarSignedUrlResponse` is `return_code = 1` (a `ReturnCode` message with
//! `success = 1`, `error = 2`, `error_code = 3`), repeated `signed_urls = 2`;
//! each `SignedUrl` is `file_name = 1`, `signed_url = 2`.
//!
//! A profile may also carry a raw `userAvatar` value from an older caller, so
//! [`reference`] accepts a bare string (URL or file name) and objects with
//! either URL-like or file-name-like keys. Nothing here trusts it to have one
//! shape; the live REST profile does not currently include it.

use serde_json::Value;

use super::http::Http;
use super::proto;
use super::{AccountError, AccountResult, kind};

/// The embedded protobuf type behind an `AvatarRequestID.MYTSKey` payload.
///
/// The request is `google.protobuf.Any`, so the type URL has to be the exact
/// full message name the official client packs.
const MYTS_KEY_TYPE: &str =
    "type.googleapis.com/com.teamspeak.myteamspeak.proto.user.AvatarRequestID.MYTSKey";

/// The state whose avatar the account page shows. `AVATAR_STATE_ONLINE` is 2 in
/// the official `AvatarState` enum; every other state is a fallback.
const AVATAR_STATE_ONLINE: u64 = 2;

/// An avatar image and the media type a browser should render it as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Avatar {
    /// The image bytes exactly as the storage host returned them.
    pub bytes: Vec<u8>,
    /// A usable `Content-Type`, from the reply header when it named an image and
    /// sniffed from the magic bytes otherwise. Never empty.
    pub content_type: String,
}

/// What the account profile says about the avatar, before any network call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvatarReference {
    /// An absolute URL, usually a signed storage URL. Production only downloads
    /// `https`; a test may use a loopback `http` URL through
    /// [`super::http::Endpoints::allow_plain_http`].
    Url(String),
    /// A file name the user service has to exchange for a signed URL.
    FileName(String),
}

/// Reads a reference from a raw `userAvatar` value.
///
/// The shapes this accepts are deliberate: a string, or an object with a URL
/// key (`signed_url`, `signedUrl`, `url`, `avatarUrl`, `avatar_url`, `href`),
/// a file-name key (`file_name`, `fileName`, `name`, `avatar`, `file`), or a
/// nested `avatar`/`userAvatar` object. The first usable value wins, and an
/// object that carries neither is simply "no avatar", not an error.
pub fn reference(value: &Value) -> Option<AvatarReference> {
    match value {
        Value::String(text) => reference_from_str(text),
        Value::Object(map) => {
            for key in [
                "signed_url",
                "signedUrl",
                "url",
                "avatarUrl",
                "avatar_url",
                "href",
            ] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    if let Some(reference) = reference_from_str(text) {
                        return Some(reference);
                    }
                }
            }
            for key in ["file_name", "fileName", "name", "avatar", "file"] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    let text = text.trim();
                    if !text.is_empty() {
                        return Some(AvatarReference::FileName(text.to_string()));
                    }
                }
            }
            for key in ["avatar", "userAvatar"] {
                if let Some(nested) = map.get(key) {
                    if let Some(reference) = reference(nested) {
                        return Some(reference);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn reference_from_str(text: &str) -> Option<AvatarReference> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    // `http` is classified as a URL (not a file name) so the production guard
    // refuses it with "only https is acceptable" rather than asking the cloud
    // service for a file called `http://…`.
    if starts_with_http(text) {
        Some(AvatarReference::Url(text.to_string()))
    } else {
        Some(AvatarReference::FileName(text.to_string()))
    }
}

fn starts_with_http(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// The normalized reference a profile carries.
///
/// [`profile_of`](super::profile_of) stores `avatar` as `{"url": …}` or
/// `{"fileName": …}`. A raw `userAvatar` is accepted too, so a profile produced
/// by an older build (or a caller that kept the raw value) still works.
pub fn reference_from_profile(profile: &Value) -> Option<AvatarReference> {
    if let Some(reference) = profile.get("avatar").and_then(reference) {
        return Some(reference);
    }
    profile.get("userAvatar").and_then(reference)
}

/// The profile-shaped metadata for a raw `userAvatar` value.
///
/// Only the reference survives: the raw value can be an object with unrelated
/// fields, and a profile is a snapshot a log may capture.
pub fn metadata(value: &Value) -> Option<Value> {
    match reference(value)? {
        AvatarReference::Url(url) => Some(serde_json::json!({ "url": url })),
        AvatarReference::FileName(name) => Some(serde_json::json!({ "fileName": name })),
    }
}

/// Fetches the image behind a reference.
///
/// A URL is downloaded directly. A file name first goes through
/// `requestAvatarSignedUrl`; the matching entry is preferred and the first one
/// is used when the server answered for another name.
pub async fn fetch(
    http: &Http,
    session: &str,
    reference: &AvatarReference,
) -> AccountResult<Avatar> {
    let url = match reference {
        AvatarReference::Url(url) => url.clone(),
        AvatarReference::FileName(file_name) => signed_url(http, session, file_name).await?,
    };
    download(http, &url).await
}

/// Fetches the signed-in account's own avatar.
///
/// The account REST surface does not carry an avatar field, so this asks the
/// user service the way the official client does: `requestContactsAvatar` with
/// an `AvatarRequestID.MYTSKey` identifies the account, and the reply's
/// `AvatarInfo` names one entry per presence state. The live service answers
/// with an absolute storage URL; a reply carrying a bare file name still goes
/// through `requestAvatarSignedUrl`.
///
/// `Ok(None)` means the service answered without an avatar file name. `myts_id`
/// is the 33-byte `myTeamSpeakID` from the login reply; an account without one
/// asks with the empty key the official client also accepts.
pub async fn fetch_self(
    http: &Http,
    session: &str,
    myts_id: Option<&[u8]>,
) -> AccountResult<Option<Avatar>> {
    let Some(name) = self_file_name(http, session, myts_id).await? else {
        return Ok(None);
    };
    // The user service answers with an absolute storage URL for the account's
    // own avatar. A file name (contacts or an older reply) still goes through
    // `requestAvatarSignedUrl`.
    match reference_from_str(&name) {
        Some(AvatarReference::Url(url)) => download(http, &url).await.map(Some),
        Some(AvatarReference::FileName(file_name)) => {
            let url = signed_url(http, session, &file_name).await?;
            download(http, &url).await.map(Some)
        }
        None => Ok(None),
    }
}

/// Looks up a peer through the signed-in viewer's avatar service session.
pub(super) async fn fetch_peer(
    http: &Http,
    session: &str,
    myts_id: &str,
) -> AccountResult<Option<Avatar>> {
    use base64::prelude::*;

    let Ok(id) = BASE64_STANDARD.decode(myts_id) else {
        return Ok(None);
    };
    if id.len() != 33 {
        return Ok(None);
    }
    fetch_self(http, session, Some(&id)).await
}

/// Resolves the opaque file name that can be shared with a voice server.
pub(super) async fn announcement_file_name(
    http: &Http,
    session: &str,
    myts_id: &[u8],
    profile: &Value,
) -> AccountResult<Option<String>> {
    let reference = match reference_from_profile(profile) {
        Some(reference) => Some(reference),
        None => self_file_name(http, session, Some(myts_id))
            .await?
            .as_deref()
            .and_then(reference_from_str),
    };
    match reference {
        Some(AvatarReference::FileName(name)) => Ok(is_announcement_name(&name).then_some(name)),
        Some(AvatarReference::Url(url)) => {
            let Ok(original) = url::Url::parse(&url) else {
                return Ok(None);
            };
            let Some(name) = original.path_segments().and_then(Iterator::last) else {
                return Ok(None);
            };
            if !is_announcement_name(name) {
                return Ok(None);
            }
            // A storage URL is not an announcement. Verify that the name
            // resolves to the same object before relaying just the name.
            let urls = request_signed_urls(http, session, name).await?;
            let Some(resolved) = urls.iter().find(|entry| entry.file_name == name) else {
                return Ok(None);
            };
            let same_path = url::Url::parse(&resolved.signed_url).is_ok_and(|resolved| {
                resolved.origin() == original.origin() && resolved.path() == original.path()
            });
            // The two account endpoints may return different storage aliases.
            // In that case verify the file contents instead of dropping the name.
            let same_object = if same_path {
                true
            } else {
                let images = tokio::try_join!(
                    download(http, original.as_str()),
                    download(http, &resolved.signed_url),
                );
                images.is_ok_and(|(original, resolved)| original.bytes == resolved.bytes)
            };
            Ok(same_object.then(|| name.to_owned()))
        }
        None => Ok(None),
    }
}

fn is_announcement_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

async fn download(http: &Http, url: &str) -> AccountResult<Avatar> {
    let reply = http.download(url).await?;
    if reply.status != 200 {
        return Err(AccountError::new(
            kind::ACCOUNT,
            format!("the avatar download answered HTTP {}", reply.status),
        ));
    }
    if reply.body.is_empty() {
        return Err(AccountError::new(
            kind::ACCOUNT,
            "the avatar download returned no bytes",
        ));
    }
    Ok(Avatar {
        content_type: content_type(reply.content_type.as_deref(), &reply.body),
        bytes: reply.body,
    })
}

async fn signed_url(http: &Http, session: &str, file_name: &str) -> AccountResult<String> {
    let urls = request_signed_urls(http, session, file_name).await?;
    let chosen = urls
        .iter()
        .find(|entry| entry.file_name == file_name)
        .or_else(|| urls.first())
        .ok_or_else(|| "the avatar service returned no signed URL".to_string())?;
    Ok(chosen.signed_url.clone())
}

async fn request_signed_urls(
    http: &Http,
    session: &str,
    file_name: &str,
) -> AccountResult<Vec<SignedUrl>> {
    let payload = signed_url_request(session, file_name);
    let reply = http
        .cloud("/user", "requestAvatarSignedUrl", &payload)
        .await?;
    if reply.status != 200 {
        return Err(AccountError::new(
            kind::ACCOUNT,
            format!(
                "requestAvatarSignedUrl answered HTTP {} with {} B",
                reply.status,
                reply.body.len()
            ),
        ));
    }
    decode_signed_urls(&reply.body).map_err(AccountError::from)
}

/// Asks `requestContactsAvatar` for the account's own avatar file name.
async fn self_file_name(
    http: &Http,
    session: &str,
    myts_id: Option<&[u8]>,
) -> AccountResult<Option<String>> {
    let payload = contacts_avatar_request(session, myts_id);
    let reply = http
        .cloud("/user", "requestContactsAvatar", &payload)
        .await?;
    if reply.status != 200 {
        return Err(AccountError::new(
            kind::ACCOUNT,
            format!(
                "requestContactsAvatar answered HTTP {} with {} B",
                reply.status,
                reply.body.len()
            ),
        ));
    }
    decode_self_avatar(&reply.body)
}

/// The `RequestContactsAvatarInfoRequest` for the signed-in account itself.
fn contacts_avatar_request(session: &str, myts_id: Option<&[u8]>) -> Vec<u8> {
    let mut myts_key = Vec::new();
    if let Some(id) = myts_id.filter(|id| !id.is_empty()) {
        myts_key.extend(proto::field_bytes(1, id));
    }
    // `AvatarRequestID.key` is an `google.protobuf.Any`; the official client
    // packs the nested MYTSKey type even when it carries no id.
    let mut key = proto::field_string(1, MYTS_KEY_TYPE);
    if !myts_key.is_empty() {
        key.extend(proto::field_bytes(2, &myts_key));
    }
    let request_id = proto::field_bytes(1, &key);
    let mut payload = proto::field_string(1, session);
    payload.extend(proto::field_bytes(2, &request_id));
    payload
}

/// Reads `RequestContactsAvatarInfoResponse` down to one file name.
///
/// `data` is a map-shaped repeated message keyed by the request id. Each
/// `AvatarData.info` carries one `AvatarInfo.map` entry per presence state; the
/// online file is preferred, then the first state that names a file.
fn decode_self_avatar(bytes: &[u8]) -> AccountResult<Option<String>> {
    let message = proto::Message::parse(bytes).map_err(avatar_parse_error)?;
    if let Some(code) = message.varint(2) {
        if code != 0 {
            return Err(AccountError::new(
                kind::ACCOUNT,
                format!("requestContactsAvatar returned error code {code}"),
            ));
        }
    }
    let mut chosen: Option<(u8, String)> = None;
    for entry in message.all(1) {
        let Some(info) = entry
            .as_bytes()
            .and_then(|bytes| proto::Message::parse(bytes).ok())
        else {
            continue;
        };
        let Some(data) = info
            .get(2)
            .and_then(proto::Field::as_bytes)
            .and_then(|bytes| proto::Message::parse(bytes).ok())
        else {
            continue;
        };
        let Some(avatar_info) = data
            .get(1)
            .and_then(proto::Field::as_bytes)
            .and_then(|bytes| proto::Message::parse(bytes).ok())
        else {
            continue;
        };
        for map in avatar_info.all(1) {
            let Some(entry) = map
                .as_bytes()
                .and_then(|bytes| proto::Message::parse(bytes).ok())
            else {
                continue;
            };
            let name = entry.string(2).unwrap_or_default().trim();
            if name.is_empty() {
                continue;
            }
            let rank = if entry.varint(1) == Some(AVATAR_STATE_ONLINE) {
                0
            } else {
                1
            };
            if chosen.as_ref().is_none_or(|(best, _)| rank < *best) {
                chosen = Some((rank, name.to_string()));
            }
        }
    }
    Ok(chosen.map(|(_, name)| name))
}

fn avatar_parse_error(error: String) -> AccountError {
    AccountError::new(
        kind::ACCOUNT,
        format!("the avatar reply is malformed: {error}"),
    )
}

/// The protobuf payload of one `AvatarSignedUrlRequest`.
///
/// Repeated fields are encoded by writing the same tag once per value; one file
/// name is all this client needs.
fn signed_url_request(session: &str, file_name: &str) -> Vec<u8> {
    let mut payload = proto::field_string(1, session);
    payload.extend(proto::field_string(2, file_name));
    payload
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SignedUrl {
    file_name: String,
    signed_url: String,
}

/// Reads `AvatarSignedUrlResponse`.
///
/// The `return_code` field is a nested `ReturnCode` message (`success = 1`,
/// `error = 2`, `error_code = 3`). A bare varint is still handled: it was the
/// earlier guess, and refusing an otherwise valid reply over the encoding of a
/// field this code does not need would be worse than accepting both shapes.
fn decode_signed_urls(bytes: &[u8]) -> Result<Vec<SignedUrl>, String> {
    let message = proto::Message::parse(bytes)?;
    if let Some(field) = message.get(1) {
        match field.as_varint() {
            Some(0) => {}
            Some(value) => return Err(format!("the avatar service returned code {value}")),
            None => {
                let bytes = field
                    .as_bytes()
                    .ok_or("the avatar return code is neither a varint nor a message")?;
                let return_code = proto::Message::parse(bytes)?;
                if return_code.bool(1) != Some(true) {
                    let error = return_code.string(2).unwrap_or_default();
                    let code = return_code.varint(3);
                    let mut text = "the avatar service refused the signed-url request".to_string();
                    if !error.is_empty() {
                        text.push_str(&format!(": {error}"));
                    }
                    if let Some(code) = code {
                        text.push_str(&format!(" [code {code}]"));
                    }
                    return Err(text);
                }
            }
        }
    }

    let mut urls = Vec::new();
    for field in message.all(2) {
        let Some(bytes) = field.as_bytes() else {
            continue;
        };
        let entry = proto::Message::parse(bytes)?;
        let signed_url = entry.string(2).unwrap_or_default().trim().to_string();
        if signed_url.is_empty() {
            continue;
        }
        urls.push(SignedUrl {
            file_name: entry.string(1).unwrap_or_default().trim().to_string(),
            signed_url,
        });
    }
    if urls.is_empty() {
        return Err("the avatar service returned no signed URL".to_string());
    }
    Ok(urls)
}

/// The media type to serve the image as.
///
/// A reply header is trusted only when it already names an image; storage hosts
/// sometimes answer `application/octet-stream`, and a generic `text/plain` or
/// HTML error page must not be rendered as an avatar. When the header is not
/// useful, the magic bytes decide.
pub fn content_type(header: Option<&str>, bytes: &[u8]) -> String {
    if let Some(value) = header {
        let essence = value.split(';').next().unwrap_or_default().trim();
        if essence
            .get(..6)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"))
        {
            return essence.to_string();
        }
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png".to_string();
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return "image/jpeg".to_string();
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif".to_string();
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp".to_string();
    }
    if looks_like_svg(bytes) {
        return "image/svg+xml".to_string();
    }
    "application/octet-stream".to_string()
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
    let trimmed = head.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("<svg") || (lower.starts_with("<?xml") && lower.contains("<svg"))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;
    use crate::account::http::{Endpoints, Http};

    const IMAGE: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\">\
<rect width=\"1\" height=\"1\" fill=\"#0a66ff\"/></svg>";
    const FILE_NAME: &str = "avatar-alice.svg";
    const SESSION: &str = "session-alice";

    #[test]
    fn every_user_avatar_shape_yields_a_reference() {
        let url = serde_json::json!("https://avatar.example/Alice.png?sig=1");
        assert_eq!(
            reference(&url),
            Some(AvatarReference::Url(
                "https://avatar.example/Alice.png?sig=1".to_string()
            ))
        );

        assert_eq!(
            reference(&serde_json::json!("avatar-alice.png")),
            Some(AvatarReference::FileName("avatar-alice.png".to_string()))
        );

        for key in ["signed_url", "signedUrl", "url", "avatarUrl"] {
            let value = serde_json::json!({ key: "https://avatar.example/Alice.png" });
            assert_eq!(
                reference(&value),
                Some(AvatarReference::Url(
                    "https://avatar.example/Alice.png".to_string()
                )),
                "key {key}"
            );
        }

        for key in ["file_name", "fileName", "name", "avatar"] {
            let value = serde_json::json!({ key: FILE_NAME });
            assert_eq!(
                reference(&value),
                Some(AvatarReference::FileName(FILE_NAME.to_string())),
                "key {key}"
            );
        }

        let nested = serde_json::json!({ "avatar": { "file_name": FILE_NAME } });
        assert_eq!(
            reference(&nested),
            Some(AvatarReference::FileName(FILE_NAME.to_string()))
        );

        for empty in [
            serde_json::json!(null),
            serde_json::json!(""),
            serde_json::json!("   "),
            serde_json::json!(7),
            serde_json::json!({ "unrelated": "value" }),
        ] {
            assert_eq!(reference(&empty), None, "{empty}");
        }
    }

    #[test]
    fn a_profile_metadata_object_keeps_the_reference_but_not_the_raw_value() {
        let raw = serde_json::json!({ "file_name": FILE_NAME, "state": "uploaded" });
        let metadata = metadata(&raw).expect("file name metadata");
        assert_eq!(metadata, serde_json::json!({ "fileName": FILE_NAME }));

        let profile = serde_json::json!({ "hasAvatar": true, "avatar": metadata });
        assert_eq!(
            reference_from_profile(&profile),
            Some(AvatarReference::FileName(FILE_NAME.to_string()))
        );

        let raw_profile =
            serde_json::json!({ "userAvatar": { "url": "https://avatar.example/a" } });
        assert_eq!(
            reference_from_profile(&raw_profile),
            Some(AvatarReference::Url("https://avatar.example/a".to_string()))
        );
    }

    #[test]
    fn a_signed_url_response_is_decoded_and_the_matching_name_wins() {
        let reply = signed_url_reply_file(FILE_NAME, "https://avatar.example/alice?sig=1");
        let urls = decode_signed_urls(&reply).expect("a valid reply");
        assert_eq!(
            urls,
            vec![SignedUrl {
                file_name: FILE_NAME.to_string(),
                signed_url: "https://avatar.example/alice?sig=1".to_string(),
            }]
        );

        let other = signed_url_reply_file("avatar-bob.svg", "https://avatar.example/bob");
        let urls = decode_signed_urls(&other).expect("a valid reply");
        assert_eq!(urls[0].file_name, "avatar-bob.svg");
    }

    #[test]
    fn a_refused_signed_url_request_reports_the_service_error() {
        let mut return_code = proto::field_varint(1, 0);
        return_code.extend(proto::field_string(2, "avatar not found"));
        return_code.extend(proto::field_varint(3, 7));
        let reply = proto::field_bytes(1, &return_code);
        let error = decode_signed_urls(&reply).unwrap_err();
        assert!(error.contains("avatar not found"), "{error}");
        assert!(error.contains("code 7"), "{error}");
    }

    #[test]
    fn a_content_type_is_trusted_only_when_it_names_an_image() {
        assert_eq!(content_type(Some("image/png"), IMAGE), "image/png");
        assert_eq!(
            content_type(Some("image/svg+xml; charset=utf-8"), IMAGE),
            "image/svg+xml"
        );
        assert_eq!(
            content_type(Some("application/octet-stream"), IMAGE),
            "image/svg+xml",
            "a generic storage header must not win over the bytes"
        );
        assert_eq!(
            content_type(Some("text/html"), b"<html>not an avatar</html>"),
            "application/octet-stream"
        );
    }

    #[test]
    fn image_magic_bytes_are_recognised() {
        assert_eq!(content_type(None, b"\x89PNG\r\n\x1a\nrest"), "image/png");
        assert_eq!(content_type(None, b"\xff\xd8\xffrest"), "image/jpeg");
        assert_eq!(content_type(None, b"GIF89a"), "image/gif");
        assert_eq!(
            content_type(None, b"RIFF\x00\x00\x00\x00WEBPrest"),
            "image/webp"
        );
        assert_eq!(content_type(None, IMAGE), "image/svg+xml");
        assert_eq!(content_type(None, b"just text"), "application/octet-stream");
    }

    #[tokio::test]
    async fn a_file_name_is_exchanged_for_a_signed_url_then_downloaded() {
        let server = MockServer::start();
        let http = server.http();
        let avatar = fetch(
            &http,
            SESSION,
            &AvatarReference::FileName(FILE_NAME.to_string()),
        )
        .await
        .expect("the avatar should be fetched");

        assert_eq!(avatar.bytes, IMAGE);
        assert_eq!(avatar.content_type, "image/svg+xml");

        let requests = server.requests();
        assert_eq!(requests.len(), 2, "{requests:#?}");

        let cloud = &requests[0];
        assert_eq!(cloud.method, "POST");
        assert_eq!(cloud.path, "/user");
        let (method, payload) = envelope(&cloud.body);
        assert_eq!(method, "requestAvatarSignedUrl");
        let request = proto::Message::parse(&payload).expect("a protobuf request");
        assert_eq!(request.string(1), Some(SESSION));
        assert_eq!(request.string(2), Some(FILE_NAME));

        let image = &requests[1];
        assert_eq!(image.method, "GET");
        assert_eq!(image.path, format!("/avatar/{FILE_NAME}"));
        assert!(
            !image
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("x-authorization")),
            "the account bearer token must not be sent to a storage URL"
        );
        assert!(
            !image
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("authorization")),
            "the account bearer token must not be sent to a storage URL"
        );
    }

    #[tokio::test]
    async fn the_accounts_own_avatar_is_discovered_then_downloaded() {
        let server = MockServer::start();
        let http = server.http();
        let myts_id = [0x01, 0x20, 0x11, 0x22, 0x33, 0x44];
        let avatar = fetch_self(&http, SESSION, Some(&myts_id))
            .await
            .expect("the account avatar should be fetched")
            .expect("the synthetic account has an avatar");

        assert_eq!(avatar.bytes, IMAGE);
        assert_eq!(avatar.content_type, "image/svg+xml");

        let requests = server.requests();
        assert_eq!(requests.len(), 3, "{requests:#?}");

        let contacts = &requests[0];
        assert_eq!(contacts.method, "POST");
        assert_eq!(contacts.path, "/user");
        let (method, payload) = envelope(&contacts.body);
        assert_eq!(method, "requestContactsAvatar");
        let request = proto::Message::parse(&payload).expect("a protobuf request");
        assert_eq!(request.string(1), Some(SESSION));
        let request_id = request
            .get(2)
            .and_then(proto::Field::as_bytes)
            .and_then(|bytes| proto::Message::parse(bytes).ok())
            .expect("one AvatarRequestID");
        let key = request_id
            .get(1)
            .and_then(proto::Field::as_bytes)
            .and_then(|bytes| proto::Message::parse(bytes).ok())
            .expect("an Any key");
        assert_eq!(key.string(1), Some(MYTS_KEY_TYPE));
        let myts_key = key
            .get(2)
            .and_then(proto::Field::as_bytes)
            .and_then(|bytes| proto::Message::parse(bytes).ok())
            .expect("a packed MYTSKey");
        assert_eq!(
            myts_key.get(1).and_then(proto::Field::as_bytes),
            Some(&myts_id[..])
        );

        let signed = &requests[1];
        let (method, payload) = envelope(&signed.body);
        assert_eq!(method, "requestAvatarSignedUrl");
        let request = proto::Message::parse(&payload).expect("a protobuf request");
        assert_eq!(request.string(1), Some(SESSION));
        assert_eq!(request.string(2), Some(FILE_NAME));

        let image = &requests[2];
        assert_eq!(image.method, "GET");
        assert_eq!(image.path, format!("/avatar/{FILE_NAME}"));
    }

    #[tokio::test]
    async fn a_viewer_can_request_a_different_accounts_avatar_by_id() {
        use base64::prelude::*;

        let server = MockServer::start_with_contacts_name("avatar-bob.svg");
        let target = [2; 33];
        let avatar = fetch_peer(&server.http(), SESSION, &BASE64_STANDARD.encode(target))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(avatar.bytes, IMAGE);

        let requests = server.requests();
        let (method, payload) = envelope(&requests[0].body);
        assert_eq!(method, "requestContactsAvatar");
        let request = proto::Message::parse(&payload).unwrap();
        assert_eq!(request.string(1), Some(SESSION));
        let id = proto::Message::parse(request.get(2).unwrap().as_bytes().unwrap()).unwrap();
        let key = proto::Message::parse(id.get(1).unwrap().as_bytes().unwrap()).unwrap();
        let peer = proto::Message::parse(key.get(2).unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(peer.get(1).unwrap().as_bytes(), Some(target.as_slice()));
        assert_eq!(requests.last().unwrap().path, "/avatar/avatar-bob.svg");
    }

    #[tokio::test]
    async fn an_absolute_self_avatar_url_is_downloaded_without_signing() {
        let server = MockServer::start();
        let http = server.http();
        let url = format!("{}/avatar/{FILE_NAME}", server.base());
        server.set_contacts_name(&url);
        let avatar = fetch_self(&http, SESSION, None)
            .await
            .expect("the account avatar should be fetched")
            .expect("the synthetic account has an avatar");

        assert_eq!(avatar.bytes, IMAGE);
        assert_eq!(avatar.content_type, "image/svg+xml");

        let requests = server.requests();
        assert_eq!(requests.len(), 2, "{requests:#?}");
        assert_eq!(envelope(&requests[0].body).0, "requestContactsAvatar");
        assert_eq!(requests[1].method, "GET");
        assert_eq!(requests[1].path, format!("/avatar/{FILE_NAME}"));
    }

    #[tokio::test]
    async fn the_announcement_contains_the_file_name_without_a_signed_url() {
        let server = MockServer::start();
        let url = format!("{}/avatar/{FILE_NAME}?signature=test", server.base());
        server.set_contacts_name(&url);
        let http = server.http();

        let name = announcement_file_name(&http, SESSION, &[1], &Value::Null)
            .await
            .expect("lookup succeeds");
        assert_eq!(name.as_deref(), Some(FILE_NAME));
        assert_eq!(server.requests().len(), 2);

        server.set_contacts_name(&format!("{}/alias/{FILE_NAME}", server.base()));
        let name = announcement_file_name(&http, SESSION, &[1], &Value::Null)
            .await
            .expect("lookup succeeds");
        assert_eq!(name.as_deref(), Some(FILE_NAME));

        server.set_contacts_name(&format!("{}/different/{FILE_NAME}", server.base()));
        let name = announcement_file_name(&http, SESSION, &[1], &Value::Null)
            .await
            .expect("lookup succeeds");
        assert_eq!(name, None);
    }

    #[test]
    fn a_contacts_avatar_response_prefers_the_online_file() {
        let away = proto::field_string(2, "avatar-alice-away.svg");
        let mut away_map = proto::field_varint(1, 3);
        away_map.extend(away);
        let mut online_map = proto::field_varint(1, 2);
        online_map.extend(proto::field_string(2, FILE_NAME));

        let avatar_info = {
            let mut info = proto::field_bytes(1, &away_map);
            info.extend(proto::field_bytes(1, &online_map));
            info
        };
        let avatar_data = proto::field_bytes(1, &avatar_info);
        let mut entry = proto::field_bytes(1, b"");
        entry.extend(proto::field_bytes(2, &avatar_data));
        let reply = proto::field_bytes(1, &entry);

        assert_eq!(
            decode_self_avatar(&reply).expect("a valid reply"),
            Some(FILE_NAME.to_string())
        );

        let empty = proto::field_varint(2, 0);
        assert_eq!(decode_self_avatar(&empty).expect("an empty success"), None);
    }

    #[tokio::test]
    async fn an_absolute_url_is_downloaded_without_the_cloud_round_trip() {
        let server = MockServer::start();
        let http = server.http();
        let url = format!("{}/avatar/{FILE_NAME}", server.base());
        let avatar = fetch(&http, SESSION, &AvatarReference::Url(url))
            .await
            .expect("the avatar should be fetched");
        assert_eq!(avatar.bytes, IMAGE);
        assert_eq!(avatar.content_type, "image/svg+xml");
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, format!("/avatar/{FILE_NAME}"));
    }

    #[tokio::test]
    async fn plain_http_is_only_accepted_on_loopback_in_a_test() {
        let production_http = Http::default();
        let error = download(&production_http, "http://127.0.0.1/avatar.png")
            .await
            .unwrap_err();
        assert!(error.message.contains("https"), "{error}");

        let loopback = Http::with_endpoints(Endpoints {
            rest: "http://127.0.0.1:1/api".to_string(),
            cloud: "http://127.0.0.1:1".to_string(),
            allow_plain_http: true,
        });
        let error = download(&loopback, "http://evil.example/avatar.png")
            .await
            .unwrap_err();
        assert!(error.message.contains("loopback"), "{error}");

        let error = download(&loopback, "file:///avatar.png").await.unwrap_err();
        assert!(error.message.contains("https"), "{error}");
    }

    fn contacts_avatar_reply(file_name: &str) -> Vec<u8> {
        let mut map = proto::field_varint(1, AVATAR_STATE_ONLINE);
        map.extend(proto::field_string(2, file_name));
        let avatar_info = proto::field_bytes(1, &map);
        let avatar_data = proto::field_bytes(1, &avatar_info);
        let mut entry = proto::field_bytes(1, b"");
        entry.extend(proto::field_bytes(2, &avatar_data));
        proto::field_bytes(1, &entry)
    }

    fn signed_url_reply_file(file_name: &str, url: &str) -> Vec<u8> {
        let return_code = proto::field_varint(1, 1);
        let mut entry = proto::field_string(1, file_name);
        entry.extend(proto::field_string(2, url));
        let mut reply = proto::field_bytes(1, &return_code);
        reply.extend(proto::field_bytes(2, &entry));
        reply
    }

    fn envelope(body: &[u8]) -> (String, Vec<u8>) {
        let mut pos = 0usize;
        let len = proto::read_varint(body, &mut pos).expect("the method length") as usize;
        let method = String::from_utf8(body[pos..pos + len].to_vec()).expect("a UTF-8 method");
        (method, body[pos + len..].to_vec())
    }

    #[derive(Debug, Clone)]
    struct Recorded {
        method: String,
        path: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    /// A two-route loopback server: `POST /user` signs one file name, and
    /// `GET /avatar/<name>` serves the synthetic image.
    struct MockServer {
        port: u16,
        stop: Arc<AtomicBool>,
        requests: Arc<Mutex<Vec<Recorded>>>,
        acceptor: Option<std::thread::JoinHandle<()>>,
        contacts_name: Arc<Mutex<String>>,
    }

    impl MockServer {
        fn start() -> MockServer {
            MockServer::start_with_contacts_name(FILE_NAME)
        }

        fn start_with_contacts_name(contacts_name: &str) -> MockServer {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback port");
            let port = listener.local_addr().expect("local_addr").port();
            let stop = Arc::new(AtomicBool::new(false));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let contacts_name = Arc::new(Mutex::new(contacts_name.to_string()));
            let acceptor = {
                let stop = Arc::clone(&stop);
                let requests = Arc::clone(&requests);
                let contacts_name = Arc::clone(&contacts_name);
                std::thread::spawn(move || {
                    for stream in listener.incoming() {
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        let Ok(stream) = stream else { break };
                        let requests = Arc::clone(&requests);
                        let contacts_name = Arc::clone(&contacts_name);
                        std::thread::spawn(move || {
                            let _ = serve(stream, port, &requests, &contacts_name);
                        });
                    }
                })
            };
            MockServer {
                port,
                stop,
                requests,
                acceptor: Some(acceptor),
                contacts_name,
            }
        }

        fn set_contacts_name(&self, name: &str) {
            *self.contacts_name.lock().unwrap_or_else(|e| e.into_inner()) = name.to_string();
        }

        fn base(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        fn http(&self) -> Http {
            Http::with_endpoints(Endpoints {
                rest: format!("{}/api", self.base()),
                cloud: self.base(),
                allow_plain_http: true,
            })
        }

        fn requests(&self) -> Vec<Recorded> {
            self.requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect(("127.0.0.1", self.port));
            if let Some(handle) = self.acceptor.take() {
                let _ = handle.join();
            }
        }
    }

    fn serve(
        stream: TcpStream,
        port: u16,
        requests: &Arc<Mutex<Vec<Recorded>>>,
        contacts_name: &Arc<Mutex<String>>,
    ) -> std::io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut request_line = String::new();
        reader.read_line(&mut request_line)?;
        if request_line.trim().is_empty() {
            return Ok(());
        }
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_string();
        let path = parts.next().unwrap_or_default().to_string();

        let mut headers = Vec::new();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            if line.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                let name = name.trim().to_string();
                let value = value.trim().to_string();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.parse().unwrap_or(0);
                }
                headers.push((name, value));
            }
        }
        let mut body = vec![0u8; content_length];
        if content_length > 0 {
            reader.read_exact(&mut body)?;
        }

        let (status, content_type, reply) = if method == "POST" && path == "/user" {
            let (rpc, payload) = envelope(&body);
            if rpc == "requestContactsAvatar" {
                let name = contacts_name
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                (
                    200,
                    "application/octet-stream",
                    contacts_avatar_reply(&name),
                )
            } else {
                let request = proto::Message::parse(&payload).unwrap_or_default();
                let file_name = request.string(2).unwrap_or(FILE_NAME);
                let url = format!("http://127.0.0.1:{port}/avatar/{file_name}");
                (
                    200,
                    "application/octet-stream",
                    signed_url_reply_file(file_name, &url),
                )
            }
        } else if method == "GET" && (path.starts_with("/avatar/") || path.starts_with("/alias/")) {
            (200, "application/octet-stream", IMAGE.to_vec())
        } else {
            (404, "text/plain", b"not found".to_vec())
        };

        requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Recorded {
                method,
                path,
                headers,
                body,
            });

        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n",
            reply.len()
        );
        let mut writer = stream;
        writer.write_all(head.as_bytes())?;
        writer.write_all(&reply)?;
        writer.flush()
    }
}

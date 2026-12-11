//! The Kugou API client: search, login, refresh, the play authorisation chain
//! and lyrics.
//!
//! The protocol is the one the working Android client uses. The upstream
//! verifies every request against a signature and, for playback, against the
//! device identity the token was issued to — so the client keeps that identity
//! with the token and sends it on every call.

use std::collections::BTreeMap;

use serde_json::Value;

use super::crypto::{
    DeviceIdentity, SALT_ANDROID, TOKEN_AES_IV, TOKEN_AES_KEY, aes_decrypt, aes_encrypt,
    aes_encrypt_fixed, aes_encrypt_random, md5_hex, random_alnum, sign,
};

pub const APPID: i64 = 1005;
pub const CLIENTVER: i64 = 20489;
const KEY_SALT: &str = "57ae12eb6890223e355ccfcb74edf70d";
const GATEWAY: &str = "https://gateway.kugou.com";
const LOGIN_HOST: &str = "https://login.user.kugou.com";
const LOGIN_RETRY: &str = "https://loginserviceretry.kugou.com";

const UA_DEFAULT: &str = "Android15-1070-11083-46-0-DiscoveryDRADProtocol-wifi";
const UA_LOGIN: &str = "Android16-1070-11440-130-0-LOGIN-wifi";
const UA_LYRIC: &str = "KuGouMusic/11430 (Android; zh_CN)";

/// The error codes that mean "this token is finished", not "try again".
pub const AUTH_DEAD_CODES: [i64; 2] = [20017, 20018];

/// The stored login state.
///
/// The device identity is part of it: the upstream ties the token to the
/// device, so a token without the matching `mid` is answered with `20018`,
/// which looks like a dropped login but is not one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoginState {
    pub token: String,
    pub userid: i64,
    pub device: DeviceIdentity,
}

impl LoginState {
    pub fn is_logged_in(&self) -> bool {
        !self.token.is_empty() && self.userid > 0
    }
}

/// One song as the upstream describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Song {
    pub hash: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub album_audio_id: i64,
    pub duration_seconds: u64,
    /// The 320 kbps hash, empty when the upstream has none for this song.
    pub hash_320: String,
    /// The lossless hash, empty when the upstream has none.
    pub hash_flac: String,
}

/// A playable URL and the quality it was fetched at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayUrl {
    pub url: String,
    pub quality: String,
}

/// Why a playback could not be prepared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The upstream refused because the account does not hold the rights.
    NeedsVip,
    /// The upstream refused for a reason that is not about rights.
    Refused { code: i64, message: String },
    /// The token is finished and has to be renewed.
    AuthDead,
    /// Nobody is logged in, so the call cannot be made at all.
    NeedsLogin,
    /// The request could not be made at all.
    Transport(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::NeedsVip => write!(f, "the account does not hold the rights"),
            Failure::Refused { code, message } => {
                if message.is_empty() {
                    write!(f, "refused with code {code}")
                } else {
                    write!(f, "refused with code {code}: {message}")
                }
            }
            Failure::AuthDead => write!(f, "the login is finished"),
            Failure::NeedsLogin => write!(f, "nobody is logged in"),
            Failure::Transport(message) => write!(f, "{message}"),
        }
    }
}

/// The quality levels, from the highest to the default.
pub const LEVELS: [&str; 3] = ["flac", "320", "128"];

/// A human label for a quality level.
pub fn quality_label(level: &str) -> &str {
    match level {
        "flac" => "无损 FLAC",
        "320" => "320 kbps",
        "128" => "128 kbps",
        other => other,
    }
}

pub struct Client {
    login: LoginState,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(login: LoginState) -> Client {
        Client {
            login,
            agent: ureq::Agent::config_builder()
                .timeout_connect(Some(std::time::Duration::from_secs(10)))
                .timeout_global(Some(std::time::Duration::from_secs(25)))
                .build()
                .new_agent(),
        }
    }

    pub fn login_state(&self) -> &LoginState {
        &self.login
    }

    pub fn set_login_state(&mut self, login: LoginState) {
        self.login = login;
    }

    /// Searches for songs. This needs no login.
    pub fn search(&self, keyword: &str, page: usize) -> Result<Vec<Song>, String> {
        let url = format!(
            "https://msearch.kugou.com/api/v3/search/song?format=json&keyword={}&page={}&pagesize=30",
            encode(keyword),
            page
        );
        let root = self
            .get_json(&url, UA_LYRIC, &[])
            .map_err(|failure| failure.to_string())?;
        let info = root
            .get("data")
            .and_then(|data| data.get("info"))
            .and_then(Value::as_array)
            .ok_or("the search reply carried no results")?;
        let mut songs = Vec::new();
        for item in info {
            let hash = item
                .get("hash")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if hash.is_empty() {
                continue;
            }
            songs.push(Song {
                hash,
                name: item
                    .get("songname")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                singer: item
                    .get("singername")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                album: item
                    .get("album_name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                album_audio_id: item
                    .get("album_audio_id")
                    .and_then(Value::as_i64)
                    .unwrap_or_default(),
                duration_seconds: item
                    .get("duration")
                    .and_then(Value::as_u64)
                    .unwrap_or_default(),
                hash_320: item
                    .get("320hash")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                hash_flac: item
                    .get("highhash")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            });
        }
        Ok(songs)
    }

    /// Asks the upstream to send a login code to a phone number.
    ///
    /// The bot never stores the number; it is only in this request.
    pub fn send_sms_code(&self, mobile: &str) -> Result<(), Failure> {
        let body = format!("{{\"businessid\":5,\"mobile\":\"{mobile}\",\"plat\":4}}");
        let response = self.post(
            &format!("{LOGIN_RETRY}/v7/send_mobile_code"),
            &body,
            UA_LOGIN,
            &[],
        )?;
        match response.get("status").and_then(Value::as_i64) {
            Some(1) => Ok(()),
            _ => Err(failure_from(&response, "the code could not be sent")),
        }
    }

    /// Completes a login with the code the phone received.
    pub fn login_by_sms(&mut self, mobile: &str, code: &str) -> Result<(), Failure> {
        let temp_key = random_alnum(16).to_lowercase();
        let encrypted = aes_encrypt(
            &format!("{{\"mobile\":\"{mobile}\",\"code\":\"{code}\"}}"),
            &temp_key,
        );
        let client_time = now_millis();
        let key_param = md5_hex(&format!("{APPID}{SALT_ANDROID}{CLIENTVER}{client_time}"));
        let pk = super::crypto::rsa_encrypt_left_aligned(
            format!("{{\"clienttime_ms\":{client_time},\"key\":\"{temp_key}\"}}").as_bytes(),
        )
        .to_uppercase();
        let masked = mask_mobile(mobile);
        let body = format!(
            "{{\"plat\":1,\"support_multi\":1,\"t1\":0,\"t2\":0,\
             \"clienttime_ms\":{client_time},\"mobile\":\"{masked}\",\
             \"key\":\"{key_param}\",\"pk\":\"{pk}\",\"params\":\"{encrypted}\",\
             \"t3\":\"MCwwLDAsMCwwLDAsMCwwLDA=\"}}"
        );
        let response = self.post(
            &format!("{LOGIN_RETRY}/v7/login_by_verifycode"),
            &body,
            UA_LOGIN,
            &[("support-calm".to_string(), "1".to_string())],
        )?;
        if response.get("status").and_then(Value::as_i64) != Some(1) {
            return Err(failure_from(&response, "the login was refused"));
        }
        let data = response
            .get("data")
            .cloned()
            .ok_or_else(|| Failure::Refused {
                code: 0,
                message: "the login reply carried no data".to_string(),
            })?;
        let mut token = data
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut userid = data.get("userid").and_then(Value::as_i64).unwrap_or(0);
        if token.is_empty() {
            let secu = data
                .get("secu_params")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !secu.is_empty() {
                if let Some(plain) = aes_decrypt(secu, &temp_key) {
                    if let Ok(parsed) = serde_json::from_str::<Value>(&plain) {
                        token = parsed
                            .get("token")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        userid = parsed
                            .get("userid")
                            .and_then(Value::as_i64)
                            .unwrap_or(userid);
                    }
                }
            }
        }
        if token.is_empty() {
            return Err(Failure::Refused {
                code: 0,
                message: "the login reply carried no token".to_string(),
            });
        }
        self.login.token = token;
        self.login.userid = userid;
        Ok(())
    }

    /// Renews the token before it expires.
    ///
    /// A failure is not fatal: the caller keeps using the current token and
    /// reports the problem on the next attempt.
    pub fn refresh_login(&mut self) -> Result<(), Failure> {
        if !self.login.is_logged_in() {
            return Err(Failure::AuthDead);
        }
        let client_time = now_millis();
        let p3 = aes_encrypt_fixed(
            &format!(
                "{{\"clienttime\":{},\"token\":\"{}\"}}",
                client_time / 1000,
                self.login.token
            ),
            TOKEN_AES_KEY,
            TOKEN_AES_IV,
        );
        let params = aes_encrypt_random("{}");
        let pk = super::crypto::rsa_encrypt_left_aligned(
            format!(
                "{{\"clienttime_ms\":{client_time},\"key\":\"{}\"}}",
                params.key
            )
            .as_bytes(),
        )
        .to_uppercase();
        let params_hex = params.hex.clone();
        let body = format!(
            "{{\"dfid\":\"-\",\"p3\":\"{p3}\",\"plat\":1,\"t1\":0,\"t2\":0,\
             \"t3\":\"MCwwLDAsMCwwLDAsMCwwLDA=\",\"pk\":\"{pk}\",\
             \"params\":\"{params_hex}\",\"userid\":{},\"clienttime_ms\":{client_time}}}",
            self.login.userid
        );
        let response = self.post(
            &format!("{LOGIN_HOST}/v5/login_by_token"),
            &body,
            UA_LOGIN,
            &[],
        )?;
        if response.get("status").and_then(Value::as_i64) != Some(1) {
            return Err(failure_from(&response, "the token could not be renewed"));
        }
        let data = response.get("data").cloned().unwrap_or(Value::Null);
        let token = data
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let userid = data
            .get("userid")
            .and_then(Value::as_i64)
            .unwrap_or(self.login.userid);
        if token.is_empty() {
            // Not expired yet: the service answered with the same token.
            return Ok(());
        }
        self.login.token = token;
        self.login.userid = userid;
        Ok(())
    }

    /// Forgets the login. The device identity stays, so the next login is the
    /// same device rather than a new one.
    pub fn logout(&mut self) {
        self.login.token.clear();
        self.login.userid = 0;
    }

    /// Probes the quality levels and returns the highest one that plays.
    ///
    /// One authorisation, then one tracker call per level, in parallel. The
    /// upstream default (128 kbps) always works, so a song that cannot be
    /// fetched at all is the only failure.
    pub fn resolve_play_url(&self, song: &Song) -> Result<PlayUrl, Failure> {
        let levels: Vec<&str> = LEVELS.to_vec();
        let (auth, open_time) = self.authorize(song)?;
        let mut best: Option<PlayUrl> = None;
        let mut needs_vip = false;
        for level in levels {
            match self.tracker_url(song, level, &auth, &open_time) {
                Ok(Some(url)) => {
                    if best.is_none() {
                        best = Some(PlayUrl {
                            url,
                            quality: level.to_string(),
                        });
                    }
                }
                Ok(None) => {}
                Err(Failure::NeedsVip) => needs_vip = true,
                Err(Failure::AuthDead) => return Err(Failure::AuthDead),
                Err(_) => {}
            }
        }
        match best {
            Some(url) => Ok(url),
            None if needs_vip => Err(Failure::NeedsVip),
            None => Err(Failure::Refused {
                code: 0,
                message: "no quality level returned a URL".to_string(),
            }),
        }
    }

    /// `user_verify` then `authorization`: the playback authorisation.
    fn authorize(&self, song: &Song) -> Result<(String, String), Failure> {
        let verify = self.get_json(
            &format!("{GATEWAY}/v1/user_verify?module_id=51"),
            UA_DEFAULT,
            &[("x-router".to_string(), "trackercdngz.kugou.com".to_string())],
        )?;
        if verify.get("status").and_then(Value::as_i64) != Some(1) {
            let failure = failure_from(&verify, "the playback authorisation was refused");
            // Without a login the upstream answers a parameter error, which
            // says nothing to a listener. The login is what is missing.
            return Err(if !self.login.is_logged_in() {
                Failure::NeedsLogin
            } else {
                failure
            });
        }
        let auth = verify
            .get("data")
            .and_then(|data| data.get("auth"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if auth.is_empty() {
            return Err(Failure::AuthDead);
        }
        let response = self.get_json(
            &format!(
                "{GATEWAY}/v1/authorization?authorization={}&module_id=51&album_audio_id={}&clientver=11561&hash={}",
                encode(&auth),
                song.album_audio_id,
                encode(&song.hash.to_lowercase())
            ),
            UA_DEFAULT,
            &[("x-router".to_string(), "trackercdngz.kugou.com".to_string())],
        )?;
        if response.get("status").and_then(Value::as_i64) != Some(1) {
            return Err(failure_from(
                &response,
                "the playback authorisation was refused",
            ));
        }
        let data = response.get("data").cloned().unwrap_or(Value::Null);
        let play_auth = data
            .get("authorization")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let open_time = data
            .get("open_time")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if play_auth.is_empty() {
            return Err(Failure::AuthDead);
        }
        Ok((play_auth, open_time))
    }

    /// The tracker call that turns an authorisation into a playable URL.
    fn tracker_url(
        &self,
        song: &Song,
        quality: &str,
        auth: &str,
        open_time: &str,
    ) -> Result<Option<String>, Failure> {
        let dfid = random_alnum(24);
        let mut params: Vec<(String, String)> = self.default_params(&dfid);
        params.extend([
            ("album_id".to_string(), "0".to_string()),
            ("area_code".to_string(), "1".to_string()),
            ("module".to_string(), String::new()),
            ("hash".to_string(), song.hash.to_lowercase()),
            ("need_m".to_string(), "0".to_string()),
            ("ssa_flag".to_string(), "is_fromtrack".to_string()),
            ("version".to_string(), "11430".to_string()),
            ("open_time".to_string(), open_time.to_string()),
            ("ptype".to_string(), "0".to_string()),
            ("need_ogg".to_string(), "1".to_string()),
            ("page_id".to_string(), "151369488".to_string()),
            ("auth".to_string(), auth.to_string()),
            ("mtype".to_string(), "0".to_string()),
            ("quality".to_string(), quality.to_string()),
            (
                "album_audio_id".to_string(),
                song.album_audio_id.to_string(),
            ),
            ("behavior".to_string(), "play".to_string()),
            ("pid".to_string(), "2".to_string()),
            ("module_id".to_string(), "51".to_string()),
            ("cmd".to_string(), "26".to_string()),
            (
                "ppage_id".to_string(),
                "463467626,350369493,788954147".to_string(),
            ),
            ("clientver".to_string(), "11561".to_string()),
            ("pidversion".to_string(), "3001".to_string()),
            ("cdnBackup".to_string(), "1".to_string()),
        ]);
        let key = md5_hex(&format!(
            "{}{}{}{}{}",
            song.hash.to_lowercase(),
            KEY_SALT,
            APPID,
            self.login.device.mid,
            self.login.userid
        ));
        params.push(("key".to_string(), key));
        let signature = sign(&params, "", SALT_ANDROID);
        params.push(("signature".to_string(), signature));

        let query: Vec<String> = params
            .iter()
            .map(|(name, value)| format!("{}={}", name, encode(value)))
            .collect();
        let headers = vec![
            ("dfid".to_string(), dfid.clone()),
            (
                "clienttime".to_string(),
                params
                    .iter()
                    .find(|(name, _)| name == "clienttime")
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default(),
            ),
            ("mid".to_string(), self.login.device.mid.clone()),
            ("kg-rc".to_string(), "1".to_string()),
            ("kg-thash".to_string(), "5d816a0".to_string()),
            ("kg-rec".to_string(), "1".to_string()),
            (
                "kg-rf".to_string(),
                "B9EDA08A64250DEFFBCADDEE00F8F25F".to_string(),
            ),
            (
                "Cookie".to_string(),
                format!(
                    "token={}; userid={}; dfid={dfid}",
                    self.login.token, self.login.userid
                ),
            ),
        ];
        let url = format!("{GATEWAY}/tracker/v5/url?{}", query.join("&"));
        let root = self.get_json(&url, UA_DEFAULT, &headers)?;
        if root.get("status").and_then(Value::as_i64) != Some(1) {
            return Err(failure_from(&root, "the tracker refused the request"));
        }
        let data = root.get("data").cloned().unwrap_or(Value::Null);
        let mut urls: Vec<String> = Vec::new();
        for key in ["url", "backup_url", "backupUrl"] {
            if let Some(list) = data.get(key).and_then(Value::as_array) {
                for item in list {
                    if let Some(url) = item.as_str() {
                        if !url.is_empty() && !urls.iter().any(|seen| seen == url) {
                            urls.push(url.to_string());
                        }
                    }
                }
            }
        }
        Ok(urls.into_iter().next())
    }

    /// The lyrics of a song, as the upstream serves them.
    pub fn lyrics(&self, song: &Song) -> Result<String, String> {
        let search = format!(
            "https://krcs.kugou.com/search?ver=1&man=yes&client=mobi&keyword={}&duration={}&hash={}",
            encode(&song.name),
            song.duration_seconds * 1000,
            encode(&song.hash)
        );
        let root = self
            .get_json(&search, UA_LYRIC, &[])
            .map_err(|failure| failure.to_string())?;
        let content = root
            .get("content")
            .and_then(Value::as_str)
            .ok_or("the lyric reply carried no content")?
            .to_string();
        let download = format!(
            "https://lyrics.kugou.com/download?ver=1&client=android&duration={}&hash={}&content={}",
            song.duration_seconds * 1000,
            encode(&song.hash),
            encode(&content)
        );
        self.get(&download, UA_LYRIC, &[])
            .map_err(|failure| failure.to_string())
    }

    fn default_params(&self, dfid: &str) -> Vec<(String, String)> {
        let mut params: Vec<(String, String)> = vec![
            ("dfid".to_string(), dfid.to_string()),
            ("mid".to_string(), self.login.device.mid.clone()),
            ("uuid".to_string(), "-".to_string()),
            ("appid".to_string(), APPID.to_string()),
            ("clientver".to_string(), CLIENTVER.to_string()),
            ("clienttime".to_string(), (now_millis() / 1000).to_string()),
        ];
        if !self.login.token.is_empty() {
            params.push(("token".to_string(), self.login.token.clone()));
        }
        if self.login.userid > 0 {
            params.push(("userid".to_string(), self.login.userid.to_string()));
        }
        params
    }

    fn get(
        &self,
        url: &str,
        user_agent: &str,
        headers: &[(String, String)],
    ) -> Result<String, Failure> {
        let mut request = self.agent.get(url).header("User-Agent", user_agent);
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let response = request
            .call()
            .map_err(|error| Failure::Transport(format!("GET {url} failed: {error}")))?;
        response
            .into_body()
            .read_to_string()
            .map_err(|error| Failure::Transport(format!("could not read the reply: {error}")))
    }

    /// A `GET` whose reply is JSON.
    fn get_json(
        &self,
        url: &str,
        user_agent: &str,
        headers: &[(String, String)],
    ) -> Result<Value, Failure> {
        let text = self.get(url, user_agent, headers)?;
        serde_json::from_str(&text)
            .map_err(|error| Failure::Transport(format!("the reply was not JSON: {error}")))
    }

    fn post(
        &self,
        url: &str,
        body: &str,
        user_agent: &str,
        headers: &[(String, String)],
    ) -> Result<Value, Failure> {
        let mut request = self
            .agent
            .post(url)
            .header("User-Agent", user_agent)
            .header("Content-Type", "application/json");
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let response = request
            .send(body)
            .map_err(|error| Failure::Transport(format!("POST {url} failed: {error}")))?;
        let text = response
            .into_body()
            .read_to_string()
            .map_err(|error| Failure::Transport(format!("could not read the reply: {error}")))?;
        serde_json::from_str(&text)
            .map_err(|error| Failure::Transport(format!("the reply was not JSON: {error}")))
    }
}

/// Turns an upstream error into a [`Failure`].
fn failure_from(response: &Value, _context: &str) -> Failure {
    let code = response
        .get("error_code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let mut message = response
        .get("error_msg")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if message.is_empty() {
        // The upstream sometimes answers with only a code.
        message = format!("error {code}");
    }
    if AUTH_DEAD_CODES.contains(&code) {
        return Failure::AuthDead;
    }
    // The upstream answers a rights problem with an empty payload and a
    // non-zero code; the wording differs per endpoint, so the code is what
    // decides.
    if code != 0 && (message.contains("VIP") || message.contains("vip") || code == 20021) {
        return Failure::NeedsVip;
    }
    Failure::Refused { code, message }
}

/// The upstream expects a partly masked phone number: two leading digits,
/// five stars and the last digit.
fn mask_mobile(mobile: &str) -> String {
    let digits: Vec<char> = mobile.chars().collect();
    if digits.len() != 11 {
        return mobile.to_string();
    }
    format!(
        "{}*****{}",
        digits[0..2].iter().collect::<String>(),
        digits[10]
    )
}

/// Percent-encoding for the query strings.
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn now_millis() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// A map of quality level to whether it can be fetched.
pub type LevelChecks = BTreeMap<String, bool>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_number_is_masked_before_it_leaves() {
        assert_eq!(mask_mobile("13800000000"), "13*****0");
        assert_eq!(mask_mobile("12345"), "12345");
    }

    #[test]
    fn the_quality_levels_run_from_high_to_low() {
        assert_eq!(LEVELS, ["flac", "320", "128"]);
    }

    #[test]
    fn a_dead_token_code_is_recognised() {
        let response = serde_json::json!({ "status": 0, "error_code": 20018 });
        assert_eq!(failure_from(&response, "x"), Failure::AuthDead);
    }

    #[test]
    fn a_refusal_keeps_its_code_and_message() {
        let response =
            serde_json::json!({ "status": 0, "error_code": 20006, "error_msg": "bad params" });
        assert_eq!(
            failure_from(&response, "x"),
            Failure::Refused {
                code: 20006,
                message: "bad params".to_string()
            }
        );
    }

    #[test]
    fn the_login_state_knows_when_it_is_usable() {
        let mut state = LoginState::default();
        assert!(!state.is_logged_in());
        state.token = "t".to_string();
        state.userid = 1;
        assert!(state.is_logged_in());
    }
}

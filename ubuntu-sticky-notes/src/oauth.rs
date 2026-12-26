use gtk4::gio;
use gtk4::glib;
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const SECRET_SERVICE_NAME: &str = "io.github.stickly";
const OAUTH_TIMEOUT_SECS: u64 = 180;
const MAX_CALLBACK_BYTES: usize = 8192;

const GOOGLE_AUTH_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_CALENDAR_SCOPE: &str = "https://www.googleapis.com/auth/calendar.events";

const MICROSOFT_GRAPH_SCOPE: &str = "offline_access User.Read Calendars.ReadWrite";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarProvider {
    Google,
    Outlook,
}

impl CalendarProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Outlook => "outlook",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Google => "Google Calendar",
            Self::Outlook => "Outlook Calendar",
        }
    }

    pub fn connect_button_label(self) -> &'static str {
        match self {
            Self::Google => "Connect Google",
            Self::Outlook => "Connect Outlook",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Google => 0,
            Self::Outlook => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthStatus {
    NotConnected,
    Syncing,
    Connected,
    Failed(String),
}

impl AuthStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::NotConnected => "Not Connected",
            Self::Syncing => "Syncing",
            Self::Connected => "Connected",
            Self::Failed(_) => "Authentication Failed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProviderOAuthConfig {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub tenant_id: String,
}

#[derive(Debug, Default, Deserialize)]
struct OAuthConfigFile {
    #[serde(default)]
    google_client_id: Option<String>,
    #[serde(default)]
    google_client_secret: Option<String>,
    #[serde(default)]
    microsoft_client_id: Option<String>,
    #[serde(default)]
    microsoft_tenant_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

#[derive(Debug, Clone)]
pub enum OAuthFlowOutcome {
    Connected,
    Cancelled,
    Failed(String),
}

/// Returns `$XDG_CONFIG_HOME/stickly/oauth.json` (client config only; never stores tokens).
pub fn oauth_config_path() -> PathBuf {
    glib::user_config_dir().join("stickly").join("oauth.json")
}

fn non_empty_trimmed(opt: Option<String>) -> Option<String> {
    opt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn read_config_file() -> OAuthConfigFile {
    let path = oauth_config_path();
    let Ok(raw) = fs::read_to_string(path) else {
        return OAuthConfigFile::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Loads OAuth client config from env vars (highest priority) or `oauth.json`.
/// Never falls back to hardcoded credentials.
pub fn load_provider_config(provider: CalendarProvider) -> Option<ProviderOAuthConfig> {
    let file_cfg = read_config_file();
    match provider {
        CalendarProvider::Google => {
            let client_id = non_empty_trimmed(std::env::var("STICKLY_GOOGLE_CLIENT_ID").ok())
                .or_else(|| non_empty_trimmed(file_cfg.google_client_id))?;
            let client_secret =
                non_empty_trimmed(std::env::var("STICKLY_GOOGLE_CLIENT_SECRET").ok())
                    .or_else(|| non_empty_trimmed(file_cfg.google_client_secret));
            Some(ProviderOAuthConfig {
                client_id,
                client_secret,
                tenant_id: String::new(),
            })
        }
        CalendarProvider::Outlook => {
            let client_id = non_empty_trimmed(std::env::var("STICKLY_MICROSOFT_CLIENT_ID").ok())
                .or_else(|| non_empty_trimmed(file_cfg.microsoft_client_id))?;
            let tenant_id = non_empty_trimmed(std::env::var("STICKLY_MICROSOFT_TENANT_ID").ok())
                .or_else(|| non_empty_trimmed(file_cfg.microsoft_tenant_id))
                .unwrap_or_else(|| "common".to_string());
            if !is_valid_tenant(&tenant_id) {
                return None;
            }
            Some(ProviderOAuthConfig {
                client_id,
                client_secret: None,
                tenant_id,
            })
        }
    }
}

pub fn is_valid_tenant(tenant: &str) -> bool {
    !tenant.is_empty()
        && tenant.len() <= 128
        && tenant
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

pub fn missing_config_dialog_text(provider: CalendarProvider) -> (&'static str, String) {
    let path = oauth_config_path();
    match provider {
        CalendarProvider::Google => (
            "Google Calendar OAuth Setup Required",
            format!(
                "Google OAuth credentials are not configured on this system.\n\n\
                 1. Open Google Cloud Console -> APIs & Services -> Credentials.\n\
                 2. Enable the Google Calendar API.\n\
                 3. Create an OAuth 2.0 Client ID with type \"Desktop app\".\n\
                 4. Configure scope: {GOOGLE_CALENDAR_SCOPE}\n\
                 5. Provide the client ID via environment variable or config file:\n\n\
                 Environment variables:\n\
                   STICKLY_GOOGLE_CLIENT_ID=<your-client-id>\n\
                   STICKLY_GOOGLE_CLIENT_SECRET=<optional-client-secret>\n\n\
                 Or create {path_disp}:\n\
                   {{\"google_client_id\": \"<your-client-id>\"}}\n\n\
                 Tokens are stored securely in GNOME Keyring via libsecret \
                 (requires `secret-tool` from package `libsecret-tools`).\n\
                 Local SQLite remains your primary storage.",
                path_disp = path.display()
            ),
        ),
        CalendarProvider::Outlook => (
            "Microsoft Outlook OAuth Setup Required",
            format!(
                "Microsoft Entra (Azure AD) OAuth credentials are not configured.\n\n\
                 1. Open Microsoft Entra admin center -> App registrations -> New registration.\n\
                 2. Add platform \"Mobile and desktop applications\".\n\
                 3. Add loopback redirect URI: http://127.0.0.1\n\
                 4. Under API permissions, add delegated Microsoft Graph permissions:\n\
                    {MICROSOFT_GRAPH_SCOPE}\n\
                 5. Provide the Application (client) ID via env var or config file:\n\n\
                 Environment variables:\n\
                   STICKLY_MICROSOFT_CLIENT_ID=<your-client-id>\n\
                   STICKLY_MICROSOFT_TENANT_ID=common (optional)\n\n\
                 Or create {path_disp}:\n\
                   {{\"microsoft_client_id\": \"<your-client-id>\", \
                     \"microsoft_tenant_id\": \"common\"}}\n\n\
                 Tokens are stored securely in GNOME Keyring via libsecret \
                 (requires `secret-tool` from package `libsecret-tools`).\n\
                 Local SQLite remains your primary storage.",
                path_disp = path.display()
            ),
        ),
    }
}

/// Executes the full OAuth 2.0 Authorization Code + PKCE flow on a background thread.
pub fn run_oauth_flow(
    provider: CalendarProvider,
    config: ProviderOAuthConfig,
    cancel: Arc<AtomicBool>,
) -> OAuthFlowOutcome {
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(err) => {
            return OAuthFlowOutcome::Failed(format!(
                "Could not open local loopback port for sign-in: {err}"
            ));
        }
    };
    let Ok(addr) = listener.local_addr() else {
        return OAuthFlowOutcome::Failed("Could not read local callback port.".to_string());
    };
    if let Err(err) = listener.set_nonblocking(true) {
        return OAuthFlowOutcome::Failed(format!("Loopback socket error: {err}"));
    }

    let redirect_uri = format!("http://127.0.0.1:{}/callback", addr.port());
    let Ok(code_verifier) = random_urlsafe_token(32) else {
        return OAuthFlowOutcome::Failed("Unable to generate secure PKCE verifier.".to_string());
    };
    let Ok(expected_state) = random_urlsafe_token(24) else {
        return OAuthFlowOutcome::Failed("Unable to generate OAuth state token.".to_string());
    };
    let code_challenge = base64url_encode(&sha256(code_verifier.as_bytes()));
    let auth_url = build_authorization_url(
        provider,
        &config,
        &redirect_uri,
        &expected_state,
        &code_challenge,
    );

    if let Err(err) = open_system_browser(&auth_url) {
        return OAuthFlowOutcome::Failed(format!("Could not open system browser: {err}"));
    }

    let code = match wait_for_callback(&listener, &expected_state, &cancel) {
        CallbackResult::Code(c) => c,
        CallbackResult::Cancelled => return OAuthFlowOutcome::Cancelled,
        CallbackResult::Error(msg) => return OAuthFlowOutcome::Failed(msg),
    };

    if cancel.load(Ordering::Relaxed) {
        return OAuthFlowOutcome::Cancelled;
    }

    let refresh_token = match exchange_code_for_refresh_token(
        provider,
        &config,
        &redirect_uri,
        &code,
        &code_verifier,
    ) {
        Ok(tok) => tok,
        Err(msg) => return OAuthFlowOutcome::Failed(msg),
    };

    if let Err(msg) = store_refresh_token(provider, &refresh_token) {
        return OAuthFlowOutcome::Failed(msg);
    }

    OAuthFlowOutcome::Connected
}

fn build_authorization_url(
    provider: CalendarProvider,
    config: &ProviderOAuthConfig,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> String {
    match provider {
        CalendarProvider::Google => format!(
            "{GOOGLE_AUTH_ENDPOINT}\
             ?client_id={}\
             &redirect_uri={}\
             &response_type=code\
             &scope={}\
             &access_type=offline\
             &prompt=consent\
             &code_challenge={}\
             &code_challenge_method=S256\
             &state={}",
            percent_encode(&config.client_id),
            percent_encode(redirect_uri),
            percent_encode(GOOGLE_CALENDAR_SCOPE),
            percent_encode(code_challenge),
            percent_encode(state),
        ),
        CalendarProvider::Outlook => format!(
            "https://login.microsoftonline.com/{}/oauth2/v2.0/authorize\
             ?client_id={}\
             &redirect_uri={}\
             &response_type=code\
             &response_mode=query\
             &scope={}\
             &prompt=select_account\
             &code_challenge={}\
             &code_challenge_method=S256\
             &state={}",
            percent_encode(&config.tenant_id),
            percent_encode(&config.client_id),
            percent_encode(redirect_uri),
            percent_encode(MICROSOFT_GRAPH_SCOPE),
            percent_encode(code_challenge),
            percent_encode(state),
        ),
    }
}

pub fn open_system_browser(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Refusing to open non-HTTPS authorization URL.".to_string());
    }
    if gio::AppInfo::launch_default_for_uri(url, None::<&gio::AppLaunchContext>).is_ok() {
        return Ok(());
    }
    Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("xdg-open failed: {err}"))
}

enum CallbackResult {
    Code(String),
    Cancelled,
    Error(String),
}

fn wait_for_callback(
    listener: &TcpListener,
    expected_state: &str,
    cancel: &AtomicBool,
) -> CallbackResult {
    let deadline = Instant::now() + Duration::from_secs(OAUTH_TIMEOUT_SECS);
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return CallbackResult::Cancelled;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; MAX_CALLBACK_BYTES];
                let Ok(n) = stream.read(&mut buf) else {
                    continue;
                };
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let target = parts.next().unwrap_or("");
                if method != "GET" {
                    let _ = write_http_html(&mut stream, 405, "Method Not Allowed", "Invalid.");
                    continue;
                }
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                if path != "/callback" {
                    let _ = write_http_html(&mut stream, 404, "Not Found", "Not found.");
                    continue;
                }

                let mut code: Option<String> = None;
                let mut state: Option<String> = None;
                let mut err_code: Option<String> = None;
                let mut err_desc: Option<String> = None;
                for pair in query.split('&') {
                    if let Some((k, v)) = pair.split_once('=') {
                        match k {
                            "code" => code = Some(percent_decode(v)),
                            "state" => state = Some(percent_decode(v)),
                            "error" => err_code = Some(percent_decode(v)),
                            "error_description" => err_desc = Some(percent_decode(v)),
                            _ => {}
                        }
                    }
                }

                let state_ok = state
                    .as_deref()
                    .map(|s| constant_time_eq(s.as_bytes(), expected_state.as_bytes()))
                    .unwrap_or(false);
                if !state_ok {
                    let _ = write_http_html(
                        &mut stream,
                        400,
                        "Authentication Failed",
                        "Invalid OAuth state parameter. Please retry from Stickly.",
                    );
                    return CallbackResult::Error("Invalid OAuth state parameter.".to_string());
                }

                if let Some(ec) = err_code {
                    let msg = err_desc.unwrap_or_else(|| ec.clone());
                    let _ = write_http_html(
                        &mut stream,
                        400,
                        "Authentication Cancelled",
                        &format!("You can close this window. Details: {msg}"),
                    );
                    if ec == "access_denied" {
                        return CallbackResult::Cancelled;
                    }
                    return CallbackResult::Error(msg);
                }

                if let Some(c) = code.filter(|s| !s.is_empty()) {
                    let _ = write_http_html(
                        &mut stream,
                        200,
                        "Stickly Connected",
                        "Authentication succeeded. You may close this browser tab \
                         and return to Stickly.",
                    );
                    return CallbackResult::Code(c);
                }

                let _ = write_http_html(
                    &mut stream,
                    400,
                    "Authentication Failed",
                    "Missing authorization code in callback.",
                );
                return CallbackResult::Error("Missing authorization code.".to_string());
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(err) => {
                return CallbackResult::Error(format!("Local callback listener error: {err}"));
            }
        }
    }
    CallbackResult::Error("Authentication timed out waiting for browser callback.".to_string())
}

fn write_http_html(
    stream: &mut std::net::TcpStream,
    status_code: u16,
    title: &str,
    message: &str,
) -> std::io::Result<()> {
    let safe_title = escape_html(title);
    let safe_msg = escape_html(message);
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <title>{safe_title}</title></head>\
         <body style=\"font-family:sans-serif;max-width:520px;margin:64px auto;padding:0 20px;\">\
         <h2>{safe_title}</h2><p>{safe_msg}</p></body></html>"
    );
    let reason = match status_code {
        200 => "OK",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Bad Request",
    };
    let resp = format!(
        "HTTP/1.1 {status_code} {reason}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes())
}

fn exchange_code_for_refresh_token(
    provider: CalendarProvider,
    config: &ProviderOAuthConfig,
    redirect_uri: &str,
    code: &str,
    code_verifier: &str,
) -> Result<String, String> {
    let (endpoint, mut body) = match provider {
        CalendarProvider::Google => (
            GOOGLE_TOKEN_ENDPOINT.to_string(),
            format!(
                "grant_type=authorization_code&client_id={}&code={}\
                 &code_verifier={}&redirect_uri={}",
                percent_encode(&config.client_id),
                percent_encode(code),
                percent_encode(code_verifier),
                percent_encode(redirect_uri),
            ),
        ),
        CalendarProvider::Outlook => {
            if !is_valid_tenant(&config.tenant_id) {
                return Err("Invalid Microsoft tenant ID.".to_string());
            }
            (
                format!(
                    "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
                    percent_encode(&config.tenant_id)
                ),
                format!(
                    "grant_type=authorization_code&client_id={}&code={}\
                     &code_verifier={}&redirect_uri={}&scope={}",
                    percent_encode(&config.client_id),
                    percent_encode(code),
                    percent_encode(code_verifier),
                    percent_encode(redirect_uri),
                    percent_encode(MICROSOFT_GRAPH_SCOPE),
                ),
            )
        }
    };

    if let Some(secret) = config.client_secret.as_deref() {
        body.push_str("&client_secret=");
        body.push_str(&percent_encode(secret));
    }

    // Pass form body via stdin so authorization codes, PKCE verifiers, and optional
    // client secrets never appear in process arguments or shell commands.
    let mut child = Command::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--tlsv1.2",
            "--max-time",
            "20",
            "-H",
            "Content-Type: application/x-www-form-urlencoded",
            "-X",
            "POST",
            "--data-binary",
            "@-",
            &endpoint,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "HTTPS client `curl` is not installed (run: sudo apt install curl).".to_string()
            } else {
                format!("Failed to start HTTPS token exchange: {err}")
            }
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(body.as_bytes())
            .map_err(|err| format!("Failed writing token request body: {err}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|err| format!("Token exchange failed: {err}"))?;
    if !output.status.success() {
        return Err("HTTPS token endpoint request failed. Check network and OAuth config.".into());
    }

    let parsed: TokenResponse = serde_json::from_slice(&output.stdout)
        .map_err(|_| "Invalid JSON returned by OAuth token endpoint.".to_string())?;

    if let Some(err_code) = parsed.error {
        let detail = parsed.error_description.unwrap_or(err_code);
        return Err(format!("OAuth error: {detail}"));
    }

    if parsed.access_token.as_deref().unwrap_or("").is_empty() {
        return Err("OAuth token endpoint did not return an access token.".to_string());
    }

    parsed
        .refresh_token
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| {
            "Provider did not return a refresh token. Ensure offline access is enabled \
             and retry sign-in."
                .to_string()
        })
}

/// Stores the refresh token strictly in Linux Secret Service (via libsecret `secret-tool`).
/// Never writes tokens to SQLite or plaintext files.
pub fn store_refresh_token(provider: CalendarProvider, token: &str) -> Result<(), String> {
    let label = format!("Stickly {} Refresh Token", provider.display_name());
    let mut child = Command::new("secret-tool")
        .args([
            "store",
            &format!("--label={label}"),
            "service",
            SECRET_SERVICE_NAME,
            "provider",
            provider.as_str(),
            "kind",
            "refresh_token",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "Linux Secret Service CLI (`secret-tool`) not found. Install it with: \
                 sudo apt install libsecret-tools"
                    .to_string()
            } else {
                format!("Failed to access Linux Secret Service: {err}")
            }
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(token.as_bytes())
            .map_err(|err| format!("Failed writing token to Secret Service: {err}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|err| format!("Secret Service storage failed: {err}"))?;
    if !output.status.success() {
        return Err("Could not store refresh token in Linux Secret Service.".to_string());
    }
    Ok(())
}

/// Checks whether a refresh token exists in Linux Secret Service without logging its value.
pub fn has_stored_refresh_token(provider: CalendarProvider) -> bool {
    let Ok(output) = Command::new("secret-tool")
        .args([
            "lookup",
            "service",
            SECRET_SERVICE_NAME,
            "provider",
            provider.as_str(),
            "kind",
            "refresh_token",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    output.status.success() && !output.stdout.iter().all(u8::is_ascii_whitespace)
}

/// Removes the stored refresh token from Linux Secret Service.
pub fn clear_refresh_token(provider: CalendarProvider) -> Result<(), String> {
    let status = Command::new("secret-tool")
        .args([
            "clear",
            "service",
            SECRET_SERVICE_NAME,
            "provider",
            provider.as_str(),
            "kind",
            "refresh_token",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(_) => Err("Could not clear token from Linux Secret Service.".to_string()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("Secret Service error: {err}")),
    }
}

fn random_urlsafe_token(num_bytes: usize) -> Result<String, String> {
    let mut file = File::open("/dev/urandom").map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; num_bytes];
    file.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(base64url_encode(&buf))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(hex_upper(b >> 4));
            out.push(hex_upper(b & 0x0f));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        _ => (b'A' + (nibble - 10)) as char,
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        }
    }
    out
}

/// Pure-Rust FIPS 180-4 SHA-256 for PKCE S256 (avoids native libssl-dev dependency).
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (idx, word) in w.iter_mut().take(16).enumerate() {
            let base = idx * 4;
            *word = u32::from_be_bytes([
                block[base],
                block[base + 1],
                block[base + 2],
                block[base + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for (&k_val, &w_val) in K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k_val)
                .wrapping_add(w_val);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (idx, word) in h.iter().enumerate() {
        out[idx * 4..(idx + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_sha256_matches_rfc7636_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = base64url_encode(&sha256(verifier.as_bytes()));
        assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn percent_roundtrip_and_html_escape() {
        let raw = "a+b c/d?e=f&g<h>\"'i";
        let enc = percent_encode(raw);
        assert_eq!(percent_decode(&enc), raw);
        assert_eq!(
            escape_html("<script>&\"'</script>"),
            "&lt;script&gt;&amp;&quot;&#39;&lt;/script&gt;"
        );
    }

    #[test]
    fn tenant_validation_rejects_injection() {
        assert!(is_valid_tenant("common"));
        assert!(is_valid_tenant("organizations"));
        assert!(is_valid_tenant("contoso.onmicrosoft.com"));
        assert!(is_valid_tenant("12345678-1234-1234-1234-1234567890ab"));
        assert!(!is_valid_tenant(""));
        assert!(!is_valid_tenant("../evil"));
        assert!(!is_valid_tenant("common?x=1"));
    }

    #[test]
    fn auth_urls_use_https_and_pkce() {
        let g = build_authorization_url(
            CalendarProvider::Google,
            &ProviderOAuthConfig {
                client_id: "g-id".to_string(),
                client_secret: None,
                tenant_id: String::new(),
            },
            "http://127.0.0.1:43210/callback",
            "state-1",
            "chal-1",
        );
        assert!(g.starts_with("https://accounts.google.com/"));
        assert!(g.contains("code_challenge_method=S256"));
        assert!(g.contains("access_type=offline"));

        let m = build_authorization_url(
            CalendarProvider::Outlook,
            &ProviderOAuthConfig {
                client_id: "m-id".to_string(),
                client_secret: None,
                tenant_id: "common".to_string(),
            },
            "http://127.0.0.1:43210/callback",
            "state-2",
            "chal-2",
        );
        assert!(m.starts_with("https://login.microsoftonline.com/common/"));
        assert!(m.contains("code_challenge_method=S256"));
        assert!(m.contains("offline_access"));
    }

    #[test]
    fn constant_time_eq_checks_length_and_content() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"ab", b"abc"));
    }
}

use gtk4::gio;
use gtk4::glib;
use gtk4::glib::variant::ToVariant;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const SECRET_SERVICE_NAME: &str = "io.github.stickly";
const SECRET_SERVICE_BUS: &str = "org.freedesktop.secrets";
const SECRET_SERVICE_PATH: &str = "/org/freedesktop/secrets";
const OAUTH_TIMEOUT_SECS: u64 = 180;
const MAX_CALLBACK_BYTES: usize = 8192;
const DBUS_TIMEOUT_MS: i32 = 3000;

const GOOGLE_AUTH_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_CALENDAR_SCOPE: &str = "openid email https://www.googleapis.com/auth/calendar.events";

const MICROSOFT_GRAPH_SCOPE: &str = "openid email offline_access User.Read Calendars.ReadWrite";

const UBUNTU_SECRET_INSTALL_CMD: &str = "sudo apt install libsecret-tools gnome-keyring";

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
    Connected { account: Option<String> },
    Failed(String),
}

impl AuthStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::NotConnected => "Not Connected",
            Self::Syncing => "Syncing",
            Self::Connected { .. } => "Connected",
            Self::Failed(_) => "Authentication Failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretBackendKind {
    DBus,
    SecretTool,
}

impl SecretBackendKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::DBus => "Linux Secret Service (D-Bus)",
            Self::SecretTool => "Linux Secret Service (secret-tool)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretServiceStatus {
    Available { backend: SecretBackendKind },
    DaemonUnavailable { cli_installed: bool, detail: String },
    MissingTools { detail: String },
    Error(String),
}

impl SecretServiceStatus {
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }

    pub fn install_command(&self) -> Option<&'static str> {
        match self {
            Self::DaemonUnavailable { .. } | Self::MissingTools { .. } => {
                Some(UBUNTU_SECRET_INSTALL_CMD)
            }
            Self::Available { .. } | Self::Error(_) => None,
        }
    }

    pub fn user_message(&self) -> String {
        match self {
            Self::Available { backend } => format!("{} is available.", backend.label()),
            Self::DaemonUnavailable {
                cli_installed,
                detail,
            } => {
                if *cli_installed {
                    format!(
                        "Secret Service daemon (GNOME Keyring / org.freedesktop.secrets) is not \
                         running. {detail} Start your keyring daemon or install it on Ubuntu:"
                    )
                } else {
                    format!(
                        "GNOME Keyring / Secret Service daemon is not running and 'secret-tool' \
                         is not installed. {detail} Install and start it on Ubuntu:"
                    )
                }
            }
            Self::MissingTools { detail } => format!(
                "Linux Secret Service is unavailable and 'secret-tool' (libsecret-tools) is not \
                 installed. {detail} Install the required packages on Ubuntu:"
            ),
            Self::Error(msg) => format!("Secret Service check failed: {msg}"),
        }
    }

    pub fn error_for_flow(&self) -> String {
        match self.install_command() {
            Some(cmd) => format!("{} Run: {cmd}", self.user_message()),
            None => self.user_message(),
        }
    }
}

/// Stored inside Linux Secret Service only — never written to SQLite or plaintext files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCredential {
    pub refresh_token: String,
    #[serde(default)]
    pub account: Option<String>,
}

impl StoredCredential {
    pub fn encode(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|e| format!("Failed encoding credential payload: {e}"))
    }

    pub fn decode(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(parsed) = serde_json::from_str::<StoredCredential>(trimmed) {
            if !parsed.refresh_token.trim().is_empty() {
                return Some(StoredCredential {
                    refresh_token: parsed.refresh_token,
                    account: sanitize_account_label(parsed.account),
                });
            }
        }
        // Backwards compatibility with raw refresh tokens stored before account metadata existed.
        Some(StoredCredential {
            refresh_token: trimmed.to_string(),
            account: None,
        })
    }
}

pub trait CredentialStore {
    fn status(&self) -> SecretServiceStatus;
    fn store(&self, provider: CalendarProvider, cred: &StoredCredential) -> Result<(), String>;
    fn lookup(&self, provider: CalendarProvider) -> Result<Option<StoredCredential>, String>;
    fn clear(&self, provider: CalendarProvider) -> Result<(), String>;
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
    id_token: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthFlowOutcome {
    Connected { account: Option<String> },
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
                 Tokens are stored securely in Linux Secret Service (GNOME Keyring / D-Bus).\n\
                 Optional fallback package on Ubuntu: {UBUNTU_SECRET_INSTALL_CMD}\n\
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
                 Tokens are stored securely in Linux Secret Service (GNOME Keyring / D-Bus).\n\
                 Optional fallback package on Ubuntu: {UBUNTU_SECRET_INSTALL_CMD}\n\
                 Local SQLite remains your primary storage.",
                path_disp = path.display()
            ),
        ),
    }
}

/// Probes Secret Service availability and any stored credential metadata for `provider`.
pub fn probe_provider_state(provider: CalendarProvider) -> (SecretServiceStatus, AuthStatus) {
    probe_connection_with_store(&SystemCredentialStore, provider)
}

pub fn probe_connection_with_store<S: CredentialStore>(
    store: &S,
    provider: CalendarProvider,
) -> (SecretServiceStatus, AuthStatus) {
    let svc_status = store.status();
    if !svc_status.is_available() {
        return (svc_status, AuthStatus::NotConnected);
    }
    match store.lookup(provider) {
        Ok(Some(cred)) => (
            svc_status,
            AuthStatus::Connected {
                account: cred.account,
            },
        ),
        Ok(None) => (svc_status, AuthStatus::NotConnected),
        Err(err) => (svc_status, AuthStatus::Failed(err)),
    }
}

/// Persists an exchanged credential strictly via `store`; never reports success on failure.
pub fn finalize_oauth_with_store<S: CredentialStore>(
    store: &S,
    provider: CalendarProvider,
    token_result: Result<StoredCredential, String>,
) -> OAuthFlowOutcome {
    let cred = match token_result {
        Ok(c) => c,
        Err(msg) => return OAuthFlowOutcome::Failed(msg),
    };
    let svc_status = store.status();
    if !svc_status.is_available() {
        return OAuthFlowOutcome::Failed(svc_status.error_for_flow());
    }
    if let Err(msg) = store.store(provider, &cred) {
        return OAuthFlowOutcome::Failed(msg);
    }
    OAuthFlowOutcome::Connected {
        account: cred.account,
    }
}

/// Executes the full OAuth 2.0 Authorization Code + PKCE flow on a background thread.
pub fn run_oauth_flow(
    provider: CalendarProvider,
    config: ProviderOAuthConfig,
    cancel: Arc<AtomicBool>,
) -> OAuthFlowOutcome {
    let store = SystemCredentialStore;
    let svc_status = store.status();
    if !svc_status.is_available() {
        return OAuthFlowOutcome::Failed(svc_status.error_for_flow());
    }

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

    let token_res = exchange_code_for_credential(
        provider,
        &config,
        &redirect_uri,
        &code,
        &code_verifier,
    );
    finalize_oauth_with_store(&store, provider, token_res)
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

fn exchange_code_for_credential(
    provider: CalendarProvider,
    config: &ProviderOAuthConfig,
    redirect_uri: &str,
    code: &str,
    code_verifier: &str,
) -> Result<StoredCredential, String> {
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

    let refresh_token = parsed
        .refresh_token
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| {
            "Provider did not return a refresh token. Ensure offline access is enabled \
             and retry sign-in."
                .to_string()
        })?;

    let account = parsed
        .id_token
        .as_deref()
        .and_then(extract_account_from_id_token);

    Ok(StoredCredential {
        refresh_token,
        account,
    })
}

fn secret_attributes(provider: CalendarProvider) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    attrs.insert("service".to_string(), SECRET_SERVICE_NAME.to_string());
    attrs.insert("provider".to_string(), provider.as_str().to_string());
    attrs.insert("kind".to_string(), "refresh_token".to_string());
    attrs
}

fn sanitize_account_label(label: Option<String>) -> Option<String> {
    label
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.len() <= 254 && !s.chars().any(char::is_control))
}

/// Extracts only the non-authoritative account display label from an OAuth ID token payload.
fn extract_account_from_id_token(id_token: &str) -> Option<String> {
    let payload_b64 = id_token.split('.').nth(1)?;
    let decoded = base64url_decode(payload_b64)?;
    let claims: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    let raw = claims
        .get("email")
        .or_else(|| claims.get("preferred_username"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    sanitize_account_label(raw)
}

pub fn is_secret_tool_installed() -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join("secret-tool");
        fs::metadata(&candidate)
            .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
            .unwrap_or(false)
    })
}

/// Native Freedesktop Secret Service D-Bus backend using GLib's built-in `gio::DBusConnection`.
/// Avoids requiring `secret-tool` or `libsecret-1-dev` when a keyring daemon is present.
struct DBusSecretBackend;

impl DBusSecretBackend {
    fn connect() -> Result<gio::DBusConnection, String> {
        let conn = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>)
            .map_err(|err| format!("Session D-Bus is unavailable: {err}"))?;
        let bool_tuple_ty = glib::VariantTy::new("(b)").expect("valid D-Bus type");
        let has_owner = conn
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                Some(&(SECRET_SERVICE_BUS,).to_variant()),
                Some(bool_tuple_ty),
                gio::DBusCallFlags::NONE,
                DBUS_TIMEOUT_MS,
                None::<&gio::Cancellable>,
            )
            .ok()
            .and_then(|v| v.child_value(0).get::<bool>())
            .unwrap_or(false);
        if has_owner {
            return Ok(conn);
        }

        let str_arr_tuple_ty = glib::VariantTy::new("(as)").expect("valid D-Bus type");
        let activatable = conn
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "ListActivatableNames",
                None,
                Some(str_arr_tuple_ty),
                gio::DBusCallFlags::NONE,
                DBUS_TIMEOUT_MS,
                None::<&gio::Cancellable>,
            )
            .ok()
            .map(|v| {
                let arr = v.child_value(0);
                (0..arr.n_children()).any(|i| arr.child_value(i).str() == Some(SECRET_SERVICE_BUS))
            })
            .unwrap_or(false);
        if activatable {
            return Ok(conn);
        }

        Err("No Secret Service daemon (org.freedesktop.secrets) is registered on D-Bus.".into())
    }

    fn open_session(conn: &gio::DBusConnection) -> Result<String, String> {
        let empty = "".to_variant();
        let params = glib::Variant::tuple_from_iter([
            "plain".to_variant(),
            glib::Variant::from_variant(&empty),
        ]);
        let reply_ty = glib::VariantTy::new("(vo)").expect("valid D-Bus type");
        let res = conn
            .call_sync(
                Some(SECRET_SERVICE_BUS),
                SECRET_SERVICE_PATH,
                "org.freedesktop.Secret.Service",
                "OpenSession",
                Some(&params),
                Some(reply_ty),
                gio::DBusCallFlags::NONE,
                DBUS_TIMEOUT_MS,
                None::<&gio::Cancellable>,
            )
            .map_err(|err| format!("Could not open Secret Service session: {err}"))?;
        res.child_value(1)
            .str()
            .map(str::to_string)
            .ok_or_else(|| "Secret Service returned an invalid session path.".to_string())
    }

    fn close_session(conn: &gio::DBusConnection, session_path: &str) {
        let _ = conn.call_sync(
            Some(SECRET_SERVICE_BUS),
            session_path,
            "org.freedesktop.Secret.Session",
            "Close",
            None,
            None,
            gio::DBusCallFlags::NONE,
            DBUS_TIMEOUT_MS,
            None::<&gio::Cancellable>,
        );
    }

    fn default_collection(conn: &gio::DBusConnection) -> Result<String, String> {
        let reply_ty = glib::VariantTy::new("(o)").expect("valid D-Bus type");
        let res = conn
            .call_sync(
                Some(SECRET_SERVICE_BUS),
                SECRET_SERVICE_PATH,
                "org.freedesktop.Secret.Service",
                "ReadAlias",
                Some(&("default",).to_variant()),
                Some(reply_ty),
                gio::DBusCallFlags::NONE,
                DBUS_TIMEOUT_MS,
                None::<&gio::Cancellable>,
            )
            .map_err(|err| format!("Could not locate default keyring collection: {err}"))?;
        let path = res
            .child_value(0)
            .str()
            .map(str::to_string)
            .unwrap_or_else(|| "/".to_string());
        if path == "/" {
            return Err(
                "No default keyring collection exists. Open GNOME Keyring (Passwords and Keys) \
                 to create a login keyring and retry."
                    .to_string(),
            );
        }
        Ok(path)
    }

    fn trigger_prompt_best_effort(conn: &gio::DBusConnection, prompt_path: &str) {
        let _ = conn.call_sync(
            Some(SECRET_SERVICE_BUS),
            prompt_path,
            "org.freedesktop.Secret.Prompt",
            "Prompt",
            Some(&("",).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            DBUS_TIMEOUT_MS,
            None::<&gio::Cancellable>,
        );
    }

    fn unlock_object(conn: &gio::DBusConnection, object_path: &str) -> Result<(), String> {
        let obj = glib::variant::ObjectPath::try_from(object_path)
            .map_err(|_| "Invalid Secret Service object path.".to_string())?;
        let reply_ty = glib::VariantTy::new("(aoo)").expect("valid D-Bus type");
        let res = conn
            .call_sync(
                Some(SECRET_SERVICE_BUS),
                SECRET_SERVICE_PATH,
                "org.freedesktop.Secret.Service",
                "Unlock",
                Some(&(vec![obj],).to_variant()),
                Some(reply_ty),
                gio::DBusCallFlags::NONE,
                DBUS_TIMEOUT_MS,
                None::<&gio::Cancellable>,
            )
            .map_err(|err| format!("Could not unlock keyring: {err}"))?;
        let prompt = res.child_value(1).str().unwrap_or("/").to_string();
        if prompt != "/" {
            Self::trigger_prompt_best_effort(conn, &prompt);
            return Err(
                "Your Linux keyring is locked. Please unlock GNOME Keyring and retry.".to_string(),
            );
        }
        Ok(())
    }

    fn search_items(
        conn: &gio::DBusConnection,
        provider: CalendarProvider,
    ) -> Result<(Vec<String>, Vec<String>), String> {
        let attrs = secret_attributes(provider);
        let reply_ty = glib::VariantTy::new("(aoao)").expect("valid D-Bus type");
        let res = conn
            .call_sync(
                Some(SECRET_SERVICE_BUS),
                SECRET_SERVICE_PATH,
                "org.freedesktop.Secret.Service",
                "SearchItems",
                Some(&(attrs,).to_variant()),
                Some(reply_ty),
                gio::DBusCallFlags::NONE,
                DBUS_TIMEOUT_MS,
                None::<&gio::Cancellable>,
            )
            .map_err(|err| format!("Could not search Linux Secret Service: {err}"))?;
        let read_paths = |idx: usize| {
            let arr = res.child_value(idx);
            (0..arr.n_children())
                .filter_map(|i| arr.child_value(i).str().map(str::to_string))
                .collect::<Vec<_>>()
        };
        Ok((read_paths(0), read_paths(1)))
    }

    fn store(provider: CalendarProvider, cred: &StoredCredential) -> Result<(), String> {
        let conn = Self::connect()?;
        let session = Self::open_session(&conn)?;
        let result = (|| {
            let collection = Self::default_collection(&conn)?;
            Self::unlock_object(&conn, &collection)?;

            let payload = cred.encode()?;
            let session_obj = glib::variant::ObjectPath::try_from(session.as_str())
                .map_err(|_| "Invalid Secret Service session path.".to_string())?;
            let label = format!("Stickly {} Refresh Token", provider.display_name());
            let attrs = secret_attributes(provider);

            let props = glib::VariantDict::new(None);
            props.insert_value("org.freedesktop.Secret.Item.Label", &label.to_variant());
            props.insert_value("org.freedesktop.Secret.Item.Attributes", &attrs.to_variant());

            let empty_params: Vec<u8> = Vec::new();
            let secret_bytes: Vec<u8> = payload.into_bytes();
            let secret_struct = glib::Variant::tuple_from_iter([
                session_obj.to_variant(),
                empty_params.to_variant(),
                secret_bytes.to_variant(),
                "application/json".to_variant(),
            ]);

            let params =
                glib::Variant::tuple_from_iter([props.end(), secret_struct, true.to_variant()]);
            let reply_ty = glib::VariantTy::new("(oo)").expect("valid D-Bus type");
            let res = conn
                .call_sync(
                    Some(SECRET_SERVICE_BUS),
                    &collection,
                    "org.freedesktop.Secret.Collection",
                    "CreateItem",
                    Some(&params),
                    Some(reply_ty),
                    gio::DBusCallFlags::NONE,
                    DBUS_TIMEOUT_MS,
                    None::<&gio::Cancellable>,
                )
                .map_err(|err| format!("Failed saving token in Secret Service: {err}"))?;

            let prompt = res.child_value(1).str().unwrap_or("/").to_string();
            if prompt != "/" {
                Self::trigger_prompt_best_effort(&conn, &prompt);
                return Err(
                    "Your Linux keyring is locked. Please unlock GNOME Keyring and retry."
                        .to_string(),
                );
            }
            Ok(())
        })();
        Self::close_session(&conn, &session);
        result
    }

    fn lookup(provider: CalendarProvider) -> Result<Option<StoredCredential>, String> {
        let conn = Self::connect()?;
        let session = Self::open_session(&conn)?;
        let result = (|| {
            let (unlocked, locked) = Self::search_items(&conn, provider)?;
            let target = if let Some(first) = unlocked.into_iter().next() {
                first
            } else if let Some(first_locked) = locked.into_iter().next() {
                Self::unlock_object(&conn, &first_locked)?;
                first_locked
            } else {
                return Ok(None);
            };

            let item_obj = glib::variant::ObjectPath::try_from(target.as_str())
                .map_err(|_| "Invalid Secret Service item path.".to_string())?;
            let session_obj = glib::variant::ObjectPath::try_from(session.as_str())
                .map_err(|_| "Invalid Secret Service session path.".to_string())?;
            let params = glib::Variant::tuple_from_iter([
                vec![item_obj].to_variant(),
                session_obj.to_variant(),
            ]);
            let reply_ty = glib::VariantTy::new("(a{o(oayays)})").expect("valid D-Bus type");
            let res = conn
                .call_sync(
                    Some(SECRET_SERVICE_BUS),
                    SECRET_SERVICE_PATH,
                    "org.freedesktop.Secret.Service",
                    "GetSecrets",
                    Some(&params),
                    Some(reply_ty),
                    gio::DBusCallFlags::NONE,
                    DBUS_TIMEOUT_MS,
                    None::<&gio::Cancellable>,
                )
                .map_err(|err| format!("Failed reading token from Secret Service: {err}"))?;

            let map = res.child_value(0);
            if map.n_children() == 0 {
                return Ok(None);
            }
            let entry = map.child_value(0);
            let secret_tuple = entry.child_value(1);
            let Some(bytes) = secret_tuple.child_value(2).get::<Vec<u8>>() else {
                return Err("Secret Service returned an unreadable credential format.".to_string());
            };
            let raw = String::from_utf8(bytes)
                .map_err(|_| "Stored Secret Service credential is not valid UTF-8.".to_string())?;
            Ok(StoredCredential::decode(&raw))
        })();
        Self::close_session(&conn, &session);
        result
    }

    fn clear(provider: CalendarProvider) -> Result<(), String> {
        let conn = Self::connect()?;
        let (mut unlocked, locked) = Self::search_items(&conn, provider)?;
        for item in &locked {
            Self::unlock_object(&conn, item)?;
        }
        unlocked.extend(locked);
        for item_path in unlocked {
            let reply_ty = glib::VariantTy::new("(o)").expect("valid D-Bus type");
            let res = conn
                .call_sync(
                    Some(SECRET_SERVICE_BUS),
                    &item_path,
                    "org.freedesktop.Secret.Item",
                    "Delete",
                    None,
                    Some(reply_ty),
                    gio::DBusCallFlags::NONE,
                    DBUS_TIMEOUT_MS,
                    None::<&gio::Cancellable>,
                )
                .map_err(|err| format!("Could not remove token from Secret Service: {err}"))?;
            let prompt = res.child_value(0).str().unwrap_or("/").to_string();
            if prompt != "/" {
                Self::trigger_prompt_best_effort(&conn, &prompt);
                return Err(
                    "Your Linux keyring is locked. Unlock GNOME Keyring and retry disconnect."
                        .to_string(),
                );
            }
        }
        Ok(())
    }
}

/// CLI fallback backend using `secret-tool` (from Ubuntu package `libsecret-tools`).
struct SecretToolBackend;

impl SecretToolBackend {
    fn store(provider: CalendarProvider, cred: &StoredCredential) -> Result<(), String> {
        let payload = cred.encode()?;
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
                    format!(
                        "Linux Secret Service CLI ('secret-tool') not found. Install it with: \
                         {UBUNTU_SECRET_INSTALL_CMD}"
                    )
                } else {
                    format!("Failed to access Linux Secret Service: {err}")
                }
            })?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(payload.as_bytes())
                .map_err(|err| format!("Failed writing token to Secret Service: {err}"))?;
        }

        let output = child
            .wait_with_output()
            .map_err(|err| format!("Secret Service storage failed: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "Could not store refresh token via secret-tool. Ensure GNOME Keyring is running \
                 ({UBUNTU_SECRET_INSTALL_CMD})."
            ));
        }
        Ok(())
    }

    fn lookup(provider: CalendarProvider) -> Result<Option<StoredCredential>, String> {
        let output = Command::new("secret-tool")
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
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    format!(
                        "Linux Secret Service CLI ('secret-tool') not found. Install it with: \
                         {UBUNTU_SECRET_INSTALL_CMD}"
                    )
                } else {
                    format!("Failed to query Linux Secret Service: {err}")
                }
            })?;
        if !output.status.success() {
            return Ok(None);
        }
        let raw = String::from_utf8(output.stdout)
            .map_err(|_| "Stored Secret Service credential is not valid UTF-8.".to_string())?;
        Ok(StoredCredential::decode(&raw))
    }

    fn clear(provider: CalendarProvider) -> Result<(), String> {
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
}

struct SystemCredentialStore;

impl CredentialStore for SystemCredentialStore {
    fn status(&self) -> SecretServiceStatus {
        let cli_installed = is_secret_tool_installed();
        match DBusSecretBackend::connect() {
            Ok(_) => SecretServiceStatus::Available {
                backend: SecretBackendKind::DBus,
            },
            Err(detail) if cli_installed => SecretServiceStatus::DaemonUnavailable {
                cli_installed: true,
                detail,
            },
            Err(detail) => SecretServiceStatus::MissingTools { detail },
        }
    }

    fn store(&self, provider: CalendarProvider, cred: &StoredCredential) -> Result<(), String> {
        match DBusSecretBackend::store(provider, cred) {
            Ok(()) => Ok(()),
            Err(dbus_err) if is_secret_tool_installed() => SecretToolBackend::store(provider, cred)
                .map_err(|cli_err| format!("{dbus_err} Fallback secret-tool error: {cli_err}")),
            Err(dbus_err) => Err(dbus_err),
        }
    }

    fn lookup(&self, provider: CalendarProvider) -> Result<Option<StoredCredential>, String> {
        match DBusSecretBackend::lookup(provider) {
            Ok(found) => Ok(found),
            Err(dbus_err) if is_secret_tool_installed() => {
                SecretToolBackend::lookup(provider).map_err(|_| dbus_err)
            }
            Err(dbus_err) => Err(dbus_err),
        }
    }

    fn clear(&self, provider: CalendarProvider) -> Result<(), String> {
        let dbus_res = DBusSecretBackend::clear(provider);
        let cli_res = if is_secret_tool_installed() {
            SecretToolBackend::clear(provider)
        } else {
            Ok(())
        };
        match (dbus_res, cli_res) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(err), _) | (_, Err(err)) => Err(err),
        }
    }
}

/// Removes the stored refresh token from Linux Secret Service.
pub fn clear_refresh_token(provider: CalendarProvider) -> Result<(), String> {
    SystemCredentialStore.clear(provider)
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

fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    };
    let clean = input.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for &b in clean {
        buf = (buf << 6) | u32::from(val(b)?);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1u32 << bits) - 1;
        }
    }
    Some(out)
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

    struct MockStore {
        status: SecretServiceStatus,
        fail_store: Option<String>,
        items: std::sync::Mutex<BTreeMap<String, StoredCredential>>,
    }

    impl MockStore {
        fn available() -> Self {
            Self {
                status: SecretServiceStatus::Available {
                    backend: SecretBackendKind::DBus,
                },
                fail_store: None,
                items: std::sync::Mutex::new(BTreeMap::new()),
            }
        }
    }

    impl CredentialStore for MockStore {
        fn status(&self) -> SecretServiceStatus {
            self.status.clone()
        }

        fn store(&self, provider: CalendarProvider, cred: &StoredCredential) -> Result<(), String> {
            if let Some(err) = &self.fail_store {
                return Err(err.clone());
            }
            self.items
                .lock()
                .expect("mock lock")
                .insert(provider.as_str().to_string(), cred.clone());
            Ok(())
        }

        fn lookup(&self, provider: CalendarProvider) -> Result<Option<StoredCredential>, String> {
            Ok(self
                .items
                .lock()
                .expect("mock lock")
                .get(provider.as_str())
                .cloned())
        }

        fn clear(&self, provider: CalendarProvider) -> Result<(), String> {
            self.items
                .lock()
                .expect("mock lock")
                .remove(provider.as_str());
            Ok(())
        }
    }

    #[test]
    fn secret_service_available_roundtrip_stores_and_clears() {
        let store = MockStore::available();
        let cred = StoredCredential {
            refresh_token: "rt-12345".to_string(),
            account: Some("alice@example.com".to_string()),
        };
        let outcome =
            finalize_oauth_with_store(&store, CalendarProvider::Google, Ok(cred.clone()));
        assert_eq!(
            outcome,
            OAuthFlowOutcome::Connected {
                account: Some("alice@example.com".to_string()),
            }
        );
        assert_eq!(
            store.lookup(CalendarProvider::Google).expect("lookup ok"),
            Some(cred)
        );
        store.clear(CalendarProvider::Google).expect("clear ok");
        assert_eq!(
            store.lookup(CalendarProvider::Google).expect("lookup ok"),
            None
        );
    }

    #[test]
    fn missing_secret_tool_reports_ubuntu_install_command() {
        let store = MockStore {
            status: SecretServiceStatus::MissingTools {
                detail: "org.freedesktop.secrets not found.".to_string(),
            },
            fail_store: None,
            items: std::sync::Mutex::new(BTreeMap::new()),
        };
        let (svc, auth) = probe_connection_with_store(&store, CalendarProvider::Google);
        assert!(!svc.is_available());
        assert_eq!(svc.install_command(), Some(UBUNTU_SECRET_INSTALL_CMD));
        assert!(svc.error_for_flow().contains("libsecret-tools"));
        assert_eq!(auth, AuthStatus::NotConnected);

        let outcome = finalize_oauth_with_store(
            &store,
            CalendarProvider::Google,
            Ok(StoredCredential {
                refresh_token: "rt-abc".to_string(),
                account: None,
            }),
        );
        match outcome {
            OAuthFlowOutcome::Failed(msg) => assert!(msg.contains("sudo apt install")),
            other => panic!("expected failure when secret-tool missing, got {other:?}"),
        }
    }

    #[test]
    fn gnome_keyring_daemon_unavailable_reports_clear_error() {
        let store = MockStore {
            status: SecretServiceStatus::DaemonUnavailable {
                cli_installed: true,
                detail: "Session D-Bus owner missing.".to_string(),
            },
            fail_store: None,
            items: std::sync::Mutex::new(BTreeMap::new()),
        };
        let (svc, auth) = probe_connection_with_store(&store, CalendarProvider::Outlook);
        assert!(!svc.is_available());
        assert!(svc.user_message().contains("GNOME Keyring"));
        assert_eq!(svc.install_command(), Some(UBUNTU_SECRET_INSTALL_CMD));
        assert_eq!(auth, AuthStatus::NotConnected);
    }

    #[test]
    fn oauth_succeeds_but_storage_fails_never_reports_connected() {
        let store = MockStore {
            status: SecretServiceStatus::Available {
                backend: SecretBackendKind::DBus,
            },
            fail_store: Some("Your Linux keyring is locked.".to_string()),
            items: std::sync::Mutex::new(BTreeMap::new()),
        };
        let outcome = finalize_oauth_with_store(
            &store,
            CalendarProvider::Google,
            Ok(StoredCredential {
                refresh_token: "rt-secret".to_string(),
                account: Some("bob@example.com".to_string()),
            }),
        );
        assert_eq!(
            outcome,
            OAuthFlowOutcome::Failed("Your Linux keyring is locked.".to_string())
        );
        assert_eq!(
            store.lookup(CalendarProvider::Google).expect("lookup ok"),
            None
        );
    }

    #[test]
    fn restart_after_auth_restores_connected_state_and_refresh_token() {
        let store = MockStore::available();
        let saved = StoredCredential {
            refresh_token: "rt-persisted-token".to_string(),
            account: Some("user@example.com".to_string()),
        };
        let encoded = saved.encode().expect("encode ok");
        let decoded = StoredCredential::decode(&encoded).expect("decode ok");
        assert_eq!(decoded, saved);

        let _ = finalize_oauth_with_store(&store, CalendarProvider::Google, Ok(decoded));

        // Simulate restart by probing state fresh from the backing store.
        let (svc, auth) = probe_connection_with_store(&store, CalendarProvider::Google);
        assert!(svc.is_available());
        assert_eq!(
            auth,
            AuthStatus::Connected {
                account: Some("user@example.com".to_string()),
            }
        );

        let retrieved = store
            .lookup(CalendarProvider::Google)
            .expect("lookup ok")
            .expect("token present after restart");
        assert_eq!(retrieved.refresh_token, "rt-persisted-token");
        assert_eq!(retrieved.account.as_deref(), Some("user@example.com"));
    }

    #[test]
    fn legacy_plain_token_and_id_token_email_decode() {
        let legacy = StoredCredential::decode("raw-legacy-rt").expect("legacy decode");
        assert_eq!(legacy.refresh_token, "raw-legacy-rt");
        assert_eq!(legacy.account, None);

        let header = base64url_encode(br#"{"alg":"RS256"}"#);
        let payload = base64url_encode(br#"{"email":"calendar@example.org"}"#);
        let fake_jwt = format!("{header}.{payload}.sig");
        assert_eq!(
            extract_account_from_id_token(&fake_jwt).as_deref(),
            Some("calendar@example.org")
        );
    }
}

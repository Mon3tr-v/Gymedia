use std::env;
use std::fmt;

const MIN_SECRET_BYTES: usize = 32;
const SECRET_GEN_HINT: &str = "generate one with `openssl rand -hex 32` (or an equivalent CSPRNG)";

const KNOWN_WEAK_SECRETS: &[&str] = &[
    "gymedia-dev-app-secret-change-me",
    "gymedia-dev-jwt-secret-change-me",
    "please-change-to-a-long-random-app-secret",
    "please-change-to-another-long-random-jwt-secret",
    "dev-secret-change-me",
    "dev-jwt-change-me",
];

const FORBIDDEN_SECRET_SUBSTRINGS: &[&str] = &["change-me", "changeme", "please-change", "replace-me"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    issues: Vec<String>,
}

impl ConfigError {
    pub fn issues(&self) -> &[String] {
        &self.issues
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "invalid configuration:")?;
        for issue in self.issues() {
            writeln!(f, "  - {issue}")?;
        }
        write!(
            f,
            "Set secure values in the environment or .env and restart (no validation bypass is available)."
        )
    }
}

impl std::error::Error for ConfigError {}

#[derive(Clone)]
pub struct AppConfig {
    pub database_url: String,
    pub redis_url: String,
    pub app_secret: String,
    pub jwt_secret: String,
    /// Optional dedicated key for `/playgy` URL signing; falls back to a
    /// domain-separated derivation from `APP_SECRET` when unset.
    pub playgy_secret: Option<String>,
    pub bind_addr: String,
    pub emby_proxy_bind: String,
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field("database_url", &self.database_url)
            .field("redis_url", &self.redis_url)
            .field("app_secret", &"<redacted>")
            .field("jwt_secret", &"<redacted>")
            .field(
                "playgy_secret",
                &self.playgy_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("bind_addr", &self.bind_addr)
            .field("emby_proxy_bind", &self.emby_proxy_bind)
            .finish()
    }
}

fn validate_secret_var(name: &str, value: Option<&str>, issues: &mut Vec<String>) {
    let Some(value) = value else {
        issues.push(format!("{name} is missing; {SECRET_GEN_HINT}"));
        return;
    };
    if value.trim().is_empty() {
        issues.push(format!(
            "{name} is empty or whitespace-only; {SECRET_GEN_HINT}"
        ));
        return;
    }
    if value.len() < MIN_SECRET_BYTES {
        issues.push(format!(
            "{name} must be at least {MIN_SECRET_BYTES} UTF-8 bytes long (got {} bytes); {SECRET_GEN_HINT}",
            value.len()
        ));
    }
    let lower = value.to_lowercase();
    if KNOWN_WEAK_SECRETS.iter().any(|weak| lower.contains(weak))
        || FORBIDDEN_SECRET_SUBSTRINGS
            .iter()
            .any(|needle| lower.contains(needle))
    {
        issues.push(format!(
            "{name} uses a known weak/placeholder value or contains a forbidden marker (change-me / changeme / please-change / replace-me); {SECRET_GEN_HINT}"
        ));
    }
}

#[cfg(test)]
fn validate_secrets(app_secret: Option<&str>, jwt_secret: Option<&str>) -> Result<(), ConfigError> {
    validate_secrets_with_play(app_secret, jwt_secret, None)
}

fn validate_secrets_with_play(
    app_secret: Option<&str>,
    jwt_secret: Option<&str>,
    playgy_secret: Option<&str>,
) -> Result<(), ConfigError> {
    let mut issues = Vec::new();
    validate_secret_var("APP_SECRET", app_secret, &mut issues);
    validate_secret_var("JWT_SECRET", jwt_secret, &mut issues);
    if let (Some(app), Some(jwt)) = (app_secret, jwt_secret) {
        if !app.trim().is_empty() && app == jwt {
            issues.push(format!(
                "APP_SECRET and JWT_SECRET must not be the same value; only changing JWT_SECRET is enough: already-encrypted data remains readable, but existing admin logins will be invalidated; {SECRET_GEN_HINT}"
            ));
        }
    }
    if let Some(play) = playgy_secret.filter(|v| !v.trim().is_empty()) {
        validate_secret_var("PLAYGY_SECRET", Some(play), &mut issues);
        if let Some(app) = app_secret.filter(|v| !v.trim().is_empty()) {
            if app == play {
                issues.push(format!(
                    "PLAYGY_SECRET must not be the same value as APP_SECRET; generate a separate random value so playback URL signing can be rotated independently; {SECRET_GEN_HINT}"
                ));
            }
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(ConfigError { issues })
    }
}

impl AppConfig {
    pub fn from_env() -> Result<Self, ConfigError> {
        let _ = dotenvy::dotenv();
        let app_secret = env::var("APP_SECRET").ok();
        let jwt_secret = env::var("JWT_SECRET").ok();
        let playgy_secret = env::var("PLAYGY_SECRET")
            .ok()
            .filter(|v| !v.trim().is_empty());
        validate_secrets_with_play(
            app_secret.as_deref(),
            jwt_secret.as_deref(),
            playgy_secret.as_deref(),
        )?;

        Ok(Self {
            database_url: env::var("DATABASE_URL")
                .unwrap_or_else(|_| "postgres://gymedia:gymedia@gymedia-db:5432/gymedia".into()),
            redis_url: env::var("REDIS_URL")
                .unwrap_or_else(|_| "redis://gymedia-redis:6379".into()),
            app_secret: app_secret.unwrap_or_default(),
            jwt_secret: jwt_secret.unwrap_or_default(),
            playgy_secret,
            bind_addr: env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into()),
            emby_proxy_bind: env::var("EMBY_PROXY_BIND").unwrap_or_else(|_| "0.0.0.0:8099".into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_APP: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const VALID_JWT: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    #[test]
    fn valid_random_secrets_pass() {
        assert!(validate_secrets(Some(VALID_APP), Some(VALID_JWT)).is_ok());
    }

    #[test]
    fn app_config_debug_redacts_secrets_and_keeps_other_fields() {
        let app_secret = "app-secret-value-that-must-never-appear-in-logs";
        let jwt_secret = "jwt-secret-value-that-must-never-appear-in-logs";
        let playgy_secret = "playgy-secret-value-that-must-never-appear-in-logs";
        let cfg = AppConfig {
            database_url: "postgres://gymedia:gymedia@localhost:5432/gymedia".into(),
            redis_url: "redis://localhost:6379".into(),
            app_secret: app_secret.into(),
            jwt_secret: jwt_secret.into(),
            playgy_secret: Some(playgy_secret.into()),
            bind_addr: "127.0.0.1:8080".into(),
            emby_proxy_bind: "127.0.0.1:8099".into(),
        };
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains(app_secret), "debug output leaked app_secret");
        assert!(!rendered.contains(jwt_secret), "debug output leaked jwt_secret");
        assert!(!rendered.contains(playgy_secret), "debug output leaked playgy_secret");
        assert!(rendered.contains("<redacted>"));
        assert!(rendered.contains("AppConfig"));
        assert!(rendered.contains("postgres://gymedia:gymedia@localhost:5432/gymedia"));
        assert!(rendered.contains("redis://localhost:6379"));
        assert!(rendered.contains("127.0.0.1:8080"));
        assert!(rendered.contains("127.0.0.1:8099"));
    }

    #[test]
    fn optional_playgy_secret_is_validated_when_present() {
        assert!(validate_secrets_with_play(Some(VALID_APP), Some(VALID_JWT), None).is_ok());
        assert!(validate_secrets_with_play(Some(VALID_APP), Some(VALID_JWT), Some("  ")).is_ok());
        let valid_play = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
        assert!(validate_secrets_with_play(
            Some(VALID_APP),
            Some(VALID_JWT),
            Some(valid_play)
        )
        .is_ok());

        let short = "short-play-secret";
        let err = validate_secrets_with_play(Some(VALID_APP), Some(VALID_JWT), Some(short))
            .unwrap_err()
            .to_string();
        assert!(err.contains("PLAYGY_SECRET"));
        assert!(err.contains("at least 32 UTF-8 bytes"));
        assert!(!err.contains(short));

        let placeholder = "please-change-to-a-long-random-playgy-secret";
        let err = validate_secrets_with_play(Some(VALID_APP), Some(VALID_JWT), Some(placeholder))
            .unwrap_err()
            .to_string();
        assert!(err.contains("PLAYGY_SECRET"));
        assert!(err.contains("weak/placeholder"));
        assert!(!err.contains(placeholder));

        let err = validate_secrets_with_play(Some(VALID_APP), Some(VALID_JWT), Some(VALID_APP))
            .unwrap_err()
            .to_string();
        assert!(err.contains("PLAYGY_SECRET must not be the same value as APP_SECRET"));
        assert!(!err.contains(VALID_APP));
    }

    #[test]
    fn missing_and_empty_secrets_are_rejected() {
        let err = validate_secrets(None, None).unwrap_err().to_string();
        assert!(err.contains("APP_SECRET"));
        assert!(err.contains("JWT_SECRET"));
        assert!(err.contains("missing"));
        assert!(err.contains("openssl rand -hex 32"));

        let err = validate_secrets(Some(""), Some("   \t\n ")).unwrap_err().to_string();
        assert!(err.contains("APP_SECRET"));
        assert!(err.contains("JWT_SECRET"));
        assert!(err.contains("empty or whitespace-only"));
    }

    #[test]
    fn short_secret_is_rejected() {
        let short = "abc123abc123abc123abc123abc12"; // 29 bytes
        let err = validate_secrets(Some(short), Some(VALID_JWT)).unwrap_err().to_string();
        assert!(err.contains("APP_SECRET"));
        assert!(err.contains("at least 32 UTF-8 bytes"));
        assert!(err.contains("openssl rand -hex 32"));
        assert!(!err.contains(short));
    }

    #[test]
    fn known_weak_placeholders_are_rejected() {
        for weak in KNOWN_WEAK_SECRETS {
            let upper = weak.to_uppercase();
            let err = validate_secrets(Some(upper.as_str()), Some(VALID_JWT))
                .unwrap_err()
                .to_string();
            assert!(err.contains("APP_SECRET"), "missing var name for {weak}");
            assert!(err.contains("weak/placeholder"), "missing reason for {weak}");
            assert!(!err.contains(&upper), "leaked secret value for {weak}");
        }
    }

    #[test]
    fn forbidden_substrings_are_rejected_case_insensitively() {
        let base = "a".repeat(40);
        for marker in FORBIDDEN_SECRET_SUBSTRINGS {
            let value = format!("{base}-{marker}-{base}");
            let upper = value.to_uppercase();
            let err = validate_secrets(Some(VALID_APP), Some(upper.as_str()))
                .unwrap_err()
                .to_string();
            assert!(err.contains("JWT_SECRET"));
            assert!(err.contains("forbidden marker"));
            assert!(!err.contains(&upper));
        }
    }

    #[test]
    fn identical_secrets_are_rejected_with_actionable_hint() {
        let err = validate_secrets(Some(VALID_APP), Some(VALID_APP))
            .unwrap_err()
            .to_string();
        assert!(err.contains("APP_SECRET"));
        assert!(err.contains("JWT_SECRET"));
        assert!(err.contains("must not be the same value"));
        assert!(err.contains("only changing JWT_SECRET"));
        assert!(err.contains("existing admin logins will be invalidated"));
        assert!(!err.contains(VALID_APP));
    }

    #[test]
    fn all_issues_are_reported_together_without_leaking_values() {
        let app = "short-change-me-XYZ";
        let jwt = "short-change-me-XYZ";
        let err = validate_secrets(Some(app), Some(jwt)).unwrap_err().to_string();
        assert!(err.contains("APP_SECRET"));
        assert!(err.contains("JWT_SECRET"));
        assert!(err.contains("at least 32 UTF-8 bytes"));
        assert!(err.contains("weak/placeholder"));
        assert!(err.contains("must not be the same value"));
        assert!(!err.contains(app));
        for issue in validate_secrets(Some(app), Some(jwt)).unwrap_err().issues() {
            assert!(!issue.contains(app));
        }
    }
}

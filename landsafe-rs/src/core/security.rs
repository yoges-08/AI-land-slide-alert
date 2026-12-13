//! Constant-time `X-API-Key` validation for operator-only endpoints.

use axum::http::HeaderMap;
use subtle::ConstantTimeEq;

use crate::config::Settings;
use crate::error::AppError;

pub fn is_admin_key(settings: &Settings, candidate: Option<&str>) -> bool {
    let expected = settings.admin_api_key.as_bytes();
    let Some(cand) = candidate else {
        return false;
    };
    let cand_bytes = cand.as_bytes();
    if expected.is_empty() || cand_bytes.is_empty() || expected.len() != cand_bytes.len() {
        return false;
    }
    bool::from(expected.ct_eq(cand_bytes))
}

pub fn require_admin(settings: &Settings, headers: &HeaderMap) -> Result<(), AppError> {
    if settings.admin_api_key.is_empty() {
        return Err(AppError::ServiceUnavailable(
            "Admin endpoints are disabled: ADMIN_API_KEY is not configured.".to_string(),
        ));
    }
    let header_val = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    if !is_admin_key(settings, header_val) {
        return Err(AppError::Unauthorized(
            "Invalid or missing API key.".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn empty_admin_key_returns_503_and_wrong_key_returns_401() {
        let mut settings = Settings::from_env();
        settings.admin_api_key = String::new();
        let headers = HeaderMap::new();
        assert!(matches!(
            require_admin(&settings, &headers),
            Err(AppError::ServiceUnavailable(_))
        ));

        settings.admin_api_key = "secret-admin-key".to_string();
        assert!(matches!(
            require_admin(&settings, &headers),
            Err(AppError::Unauthorized(_))
        ));

        let mut bad = HeaderMap::new();
        bad.insert("x-api-key", HeaderValue::from_static("wrong-key"));
        assert!(matches!(
            require_admin(&settings, &bad),
            Err(AppError::Unauthorized(_))
        ));

        let mut good = HeaderMap::new();
        good.insert("x-api-key", HeaderValue::from_static("secret-admin-key"));
        assert!(require_admin(&settings, &good).is_ok());
    }
}

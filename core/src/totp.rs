//! TOTP (Time-based One-Time Password) implementation

use base32::Alphabet;
use totp_rs::{Algorithm, Secret, TOTP};

use crate::errors::{Error, Result};

/// TOTP configuration
pub struct TotpConfig {
    pub secret: String,
    pub issuer: Option<String>,
    pub account_name: Option<String>,
    pub algorithm: Algorithm,
    pub digits: usize,
    pub period: u64,
}

impl TotpConfig {
    /// Create from otpauth:// URI.
    ///
    /// `TOTP::from_url` rejects secrets whose bit length is not a multiple of 40
    /// (`SecretSize`). Authenticators commonly emit 80-bit (16-char) or 26-char
    /// secrets, so the URL is parsed by hand here and the secret decoded with a
    /// tolerant base32 decoder instead.
    pub fn from_uri(uri: &str) -> Result<Self> {
        let parsed = Self::parse_otpauth(uri)?;
        Ok(Self {
            secret: parsed.0,
            issuer: parsed.1,
            account_name: parsed.2,
            algorithm: parsed.3,
            digits: parsed.4,
            period: parsed.5,
        })
    }

    /// `(secret, issuer, account, algorithm, digits, period)` from an otpauth URL.
    fn parse_otpauth(uri: &str) -> Result<(String, Option<String>, Option<String>, Algorithm, usize, u64)> {
        let query = uri.split_once('?').map(|(_, q)| q).ok_or(Error::InvalidTotp)?;

        let mut secret = None;
        let mut issuer = None;
        let mut account = None;
        let mut algorithm = Algorithm::SHA1;
        let mut digits = 6usize;
        let mut period = 30u64;

        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').ok_or(Error::InvalidTotp)?;
            let value = percent_decode(value);
            match key.to_ascii_lowercase().as_str() {
                "secret" => secret = Some(value.to_uppercase()),
                "issuer" => issuer = Some(value),
                "algorithm" => {
                    algorithm = match value.to_ascii_uppercase().as_str() {
                        "SHA1" => Algorithm::SHA1,
                        "SHA256" => Algorithm::SHA256,
                        "SHA512" => Algorithm::SHA512,
                        _ => return Err(Error::InvalidTotp),
                    }
                }
                "digits" => digits = value.parse().map_err(|_| Error::InvalidTotp)?,
                "period" => period = value.parse().map_err(|_| Error::InvalidTotp)?,
                _ => {}
            }
        }

        let secret = secret.ok_or(Error::InvalidTotp)?;
        let cleaned: String = secret.chars().filter(|c| !c.is_whitespace()).collect();
        // Tolerant decode: accepts any length; rejects non-base32 characters.
        base32::decode(Alphabet::RFC4648 { padding: false }, &cleaned).ok_or(Error::InvalidTotp)?;

        // Label is the path portion: `/issuer:account` or `/account`.
        let label = uri
            .strip_prefix("otpauth://totp/")
            .and_then(|rest| rest.split_once('?').map(|(l, _)| l))
            .ok_or(Error::InvalidTotp)?;
        let label = percent_decode(label);
        if let Some((i, a)) = label.split_once(':') {
            if issuer.is_none() {
                issuer = Some(i.to_string());
            }
            account = Some(a.to_string());
        } else {
            account = Some(label);
        }

        Ok((cleaned, issuer, account, algorithm, digits, period))
    }

    /// Create with default settings
    pub fn new(secret: String) -> Self {
        Self {
            secret,
            issuer: None,
            account_name: None,
            algorithm: Algorithm::SHA1,
            digits: 6,
            period: 30,
        }
    }

    /// Generate current TOTP code
    pub fn generate(&self) -> Result<String> {
        let totp = self.to_totp()?;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| Error::Other(format!("System time error: {}", e)))?
            .as_secs();

        Ok(totp.generate(timestamp))
    }

    /// Generate TOTP code with custom timestamp
    pub fn generate_at(&self, timestamp: u64) -> Result<String> {
        let totp = self.to_totp()?;
        Ok(totp.generate(timestamp))
    }

    /// Get remaining seconds until code expires
    pub fn ttl(&self) -> u64 {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        self.period - (timestamp % self.period)
    }

    /// Convert to totp-rs TOTP instance
    fn to_totp(&self) -> Result<TOTP> {
        let secret = Secret::Encoded(self.secret.clone())
            .to_bytes()
            .map_err(|e| {
                eprintln!(
                    "[TOTP] Secret::to_bytes() failed for '{}': {:?}",
                    self.secret, e
                );
                Error::InvalidTotp
            })?;

        eprintln!(
            "[TOTP] Secret decoded successfully, creating TOTP with {} bytes",
            secret.len()
        );

        // Use new_unchecked to allow shorter secrets (like 10 bytes)
        // Many TOTP secrets in the wild are shorter than the 16-byte minimum of TOTP::new()
        Ok(TOTP {
            algorithm: self.algorithm,
            digits: self.digits,
            skew: 1,
            step: self.period,
            secret,
            issuer: self.issuer.clone(),
            account_name: self.account_name.clone().unwrap_or_default(),
        })
    }

    /// Generate otpauth:// URI
    pub fn to_uri(&self) -> Result<String> {
        let totp = self.to_totp()?;
        Ok(totp.get_url())
    }

    /// Generate QR code as PNG bytes
    pub fn to_qr_png(&self) -> Result<Vec<u8>> {
        let totp = self.to_totp()?;
        totp.get_qr_png()
            .map_err(|e| Error::Other(format!("QR generation failed: {}", e)))
    }
}

/// Minimal percent-decoding for query values and the label.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse TOTP secret from various formats
pub fn parse_totp_secret(input: &str) -> Result<String> {
    let input = input.trim();

    // Check if it's an otpauth:// URI
    if input.starts_with("otpauth://") {
        let config = TotpConfig::from_uri(input)?;
        return Ok(config.secret);
    }

    // Remove spaces and convert to uppercase
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_uppercase();

    // Validate base32
    if base32::decode(Alphabet::RFC4648 { padding: false }, &cleaned).is_none() {
        return Err(Error::InvalidTotp);
    }

    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn otpauth_parser_accepts_common_secret_lengths() {
        // 80-bit (16 chars): the shape Google Authenticator and many sites emit;
        // `TOTP::from_url` rejects it with SecretSize(80).
        let short = TotpConfig::from_uri("otpauth://totp/Acme:alice?secret=JBSWY3DPEHPK3PXP").unwrap();
        assert_eq!(short.secret, "JBSWY3DPEHPK3PXP");
        assert_eq!(short.issuer.as_deref(), Some("Acme"));
        assert_eq!(short.account_name.as_deref(), Some("alice"));
        assert_eq!(short.generate().unwrap().len(), 6);

        // 128-bit with algorithm/digits/period overrides and percent-encoded issuer.
        let full = TotpConfig::from_uri(
            "otpauth://totp/Big%20Corp:bob?secret=JBSWY3DPEHPK3PXPFV4EKRKCIZA&issuer=Big%20Corp&algorithm=SHA256&digits=8&period=60",
        )
        .unwrap();
        assert_eq!(full.algorithm, Algorithm::SHA256);
        assert_eq!(full.digits, 8);
        assert_eq!(full.period, 60);
        assert_eq!(full.issuer.as_deref(), Some("Big Corp"));
        assert_eq!(full.generate().unwrap().len(), 8);
    }

    #[test]
    fn otpauth_parser_rejects_garbage() {
        assert!(TotpConfig::from_uri("otpauth://totp/x?secret=not@base32!").is_err());
        assert!(TotpConfig::from_uri("otpauth://totp/x?digits=6").is_err(), "missing secret");
        assert!(TotpConfig::from_uri("https://example.com/?secret=ABC").is_err(), "wrong scheme");
    }

    #[test]
    fn test_totp_generation() {
        let config = TotpConfig::new("JBSWY3DPEHPK3PXP".to_string());
        let code = config.generate().unwrap();
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn test_totp_from_uri() {
        // Use a longer secret that meets minimum length requirement (128 bits / 16 bytes)
        // JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP is 32 chars = 20 bytes
        let secret = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
        let uri = format!(
            "otpauth://totp/alice@example.com?secret={}&issuer=Example",
            secret
        );

        let config = TotpConfig::from_uri(&uri).unwrap();
        assert_eq!(config.secret, secret);
        assert_eq!(config.issuer, Some("Example".to_string()));
    }

    #[test]
    fn test_ttl() {
        let config = TotpConfig::new("JBSWY3DPEHPK3PXP".to_string());
        let ttl = config.ttl();
        assert!(ttl > 0 && ttl <= 30);
    }

    #[test]
    fn test_parse_secret() {
        assert_eq!(
            parse_totp_secret("jbswy3dp ehpk3pxp").unwrap(),
            "JBSWY3DPEHPK3PXP"
        );

        assert_eq!(
            parse_totp_secret("JBSWY3DPEHPK3PXP").unwrap(),
            "JBSWY3DPEHPK3PXP"
        );
    }

    #[test]
    fn test_user_totp_key() {
        let secret = "UVOCZBWWKFWAKOLM";

        // Test parse
        match parse_totp_secret(secret) {
            Ok(cleaned) => {
                println!("Parsed secret: {}", cleaned);

                // Test generation
                let config = TotpConfig::new(cleaned);
                match config.generate() {
                    Ok(code) => println!("Generated code: {}", code),
                    Err(e) => println!("Generate error: {:?}", e),
                }
            }
            Err(e) => println!("Parse error: {:?}", e),
        }
    }
}

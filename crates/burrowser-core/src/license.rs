//! Kernel license tokens (`--fp-license`). Production: the Burrowser shell implements
//! `LicenseProvider` with its account API client. Development: `FP_LICENSE`.
use async_trait::async_trait;

use crate::error::{CoreError, Result};

#[async_trait]
pub trait LicenseProvider: Send + Sync {
    async fn token(&self) -> Result<String>;
}

/// `FP_LICENSE`, read when constructed.
pub struct EnvLicense {
    value: Option<String>,
}

impl EnvLicense {
    pub fn from_env() -> Self {
        Self::from_value(std::env::var("FP_LICENSE").ok())
    }

    pub fn from_value(value: Option<String>) -> Self {
        EnvLicense { value: value.filter(|v| !v.trim().is_empty()) }
    }
}

#[async_trait]
impl LicenseProvider for EnvLicense {
    async fn token(&self) -> Result<String> {
        self.value.clone().ok_or_else(|| CoreError::NoLicense("FP_LICENSE is not set; sign in to Burrowser".into()))
    }
}

/// A fixed token (tests, embedding).
pub struct StaticLicense(pub String);

#[async_trait]
impl LicenseProvider for StaticLicense {
    async fn token(&self) -> Result<String> {
        Ok(self.0.clone())
    }
}

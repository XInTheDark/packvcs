//! `config.toml`: written once at `init` and never changed.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::ids::ObjectFormat;

pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoConfig {
    pub repo_uuid: uuid::Uuid,
    pub format_version: u32,
    pub object_format: ObjectFormat,
    pub history_mode: String,
    pub cdc: CdcConfig,
}

/// Frozen content-defined chunking parameters (SPEC §3.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CdcConfig {
    /// Blobs smaller than this always stay in Git packs.
    pub min_blob_size: u64,
    pub min_chunk_size: u32,
    pub avg_chunk_size: u32,
    pub max_chunk_size: u32,
    /// FastCDC normalization level, 1 to 3.
    pub normalization: u32,
    /// Blobs larger than this are chunked whatever their attributes say.
    pub hard_text_ceiling: u64,
}

impl Default for CdcConfig {
    fn default() -> Self {
        CdcConfig {
            min_blob_size: 2 << 20,
            min_chunk_size: 256 << 10,
            avg_chunk_size: 1 << 20,
            max_chunk_size: 4 << 20,
            normalization: 2,
            hard_text_ceiling: 128 << 20,
        }
    }
}

impl CdcConfig {
    /// `fastcdc` only debug-asserts its bounds, so they are enforced here.
    pub fn validate(&self) -> Result<()> {
        use fastcdc::v2020 as cdc;
        let ranges = [
            (
                "min_chunk_size",
                self.min_chunk_size,
                cdc::MINIMUM_MIN,
                cdc::MINIMUM_MAX,
            ),
            (
                "avg_chunk_size",
                self.avg_chunk_size,
                cdc::AVERAGE_MIN,
                cdc::AVERAGE_MAX,
            ),
            (
                "max_chunk_size",
                self.max_chunk_size,
                cdc::MAXIMUM_MIN,
                cdc::MAXIMUM_MAX,
            ),
        ];
        for (name, value, low, high) in ranges {
            let value = value as usize;
            if value < low || value > high || !value.is_multiple_of(2) {
                return invalid(format!("{name} must be even and within {low}..={high}"));
            }
        }
        if !(self.min_chunk_size <= self.avg_chunk_size
            && self.avg_chunk_size <= self.max_chunk_size)
        {
            return invalid("chunk sizes must satisfy min <= avg <= max".into());
        }
        if !(1..=3).contains(&self.normalization) {
            return invalid("normalization must be 1, 2 or 3".into());
        }
        if self.min_blob_size == 0 || self.hard_text_ceiling < self.min_blob_size {
            return invalid("hard_text_ceiling must be at least min_blob_size".into());
        }
        Ok(())
    }
}

impl RepoConfig {
    pub fn new(object_format: ObjectFormat, cdc: CdcConfig) -> Self {
        RepoConfig {
            repo_uuid: uuid::Uuid::new_v4(),
            format_version: FORMAT_VERSION,
            object_format,
            history_mode: "full".to_string(),
            cdc,
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        toml::to_string(self)
            .map(String::into_bytes)
            .map_err(|e| Error::Usage(format!("cannot encode config.toml: {e}")))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| Error::Integrity("config.toml is not UTF-8".into()))?;
        let config: RepoConfig =
            toml::from_str(text).map_err(|e| Error::Usage(format!("invalid config.toml: {e}")))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if self.format_version != FORMAT_VERSION {
            return invalid(format!(
                "repository format {} is not supported",
                self.format_version
            ));
        }
        if self.history_mode != "full" {
            return invalid(format!(
                "history mode `{}` is not supported",
                self.history_mode
            ));
        }
        self.cdc.validate()
    }
}

fn invalid(message: String) -> Result<()> {
    Err(Error::Usage(format!("invalid configuration: {message}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_configuration_round_trips() {
        let config = RepoConfig::new(ObjectFormat::Sha256, CdcConfig::default());
        let decoded = RepoConfig::decode(&config.encode().unwrap()).unwrap();
        assert_eq!(decoded, config);
    }

    #[test]
    fn values_that_would_panic_fastcdc_exit_with_usage_errors() {
        let cases = [
            CdcConfig {
                avg_chunk_size: 16 << 20,
                ..Default::default()
            },
            CdcConfig {
                min_chunk_size: 2 << 20,
                ..Default::default()
            },
            CdcConfig {
                min_chunk_size: 1 << 20,
                avg_chunk_size: 512 << 10,
                ..Default::default()
            },
            CdcConfig {
                avg_chunk_size: (1 << 20) + 1,
                ..Default::default()
            },
            CdcConfig {
                max_chunk_size: 512,
                ..Default::default()
            },
            CdcConfig {
                normalization: 0,
                ..Default::default()
            },
            CdcConfig {
                hard_text_ceiling: 1,
                ..Default::default()
            },
        ];
        for case in cases {
            assert_eq!(case.validate().unwrap_err().exit_code(), 2, "{case:?}");
        }
    }
}

//! What a model is meant for. The operator designates every model with purposes and complexity
//! levels; the planner classifies every agent with exactly one of each, and only a model designated
//! for both may serve it (docs/ORCHESTRATOR.md §5).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::{Error, Result};

/// A kind of output a model generates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SolverPurpose {
    #[serde(alias = "Text", alias = "TEXT")]
    Text,
    #[serde(alias = "Image", alias = "IMAGE")]
    Image,
    #[serde(alias = "Audio", alias = "AUDIO")]
    Audio,
    #[serde(alias = "Video", alias = "VIDEO")]
    Video,
}

impl SolverPurpose {
    pub const ALL: [Self; 4] = [Self::Text, Self::Image, Self::Audio, Self::Video];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
        }
    }

    /// As shown to people.
    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text Generation",
            Self::Image => "Image Generation",
            Self::Audio => "Audio Generation",
            Self::Video => "Video Generation",
        }
    }
}

/// How demanding a task a model is meant for. The levels are not a ladder to climb: a model serves
/// exactly the levels it is designated for, never one below or above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SolverComplexity {
    #[serde(alias = "Low", alias = "LOW")]
    Low,
    #[serde(alias = "Medium", alias = "MEDIUM")]
    Medium,
    #[serde(alias = "High", alias = "HIGH")]
    High,
}

impl SolverComplexity {
    pub const ALL: [Self; 3] = [Self::Low, Self::Medium, Self::High];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// A model's selection as stored: at least one, in canonical order, without duplicates.
pub(crate) fn stored<T: Copy + Ord>(values: &[T], name: fn(T) -> &'static str, what: &str) -> Result<Vec<String>> {
    let mut values = values.to_vec();
    values.sort_unstable();
    values.dedup();
    if values.is_empty() {
        return Err(Error::InvalidInput(format!("{what} needs at least one value")));
    }
    Ok(values.into_iter().map(|v| name(v).to_string()).collect())
}

/// The stored names back as values; the database allows no others.
pub(crate) fn parsed<T: Copy>(all: &[T], name: fn(T) -> &'static str, stored: &[String]) -> Vec<T> {
    all.iter().copied().filter(|v| stored.iter().any(|s| s == name(*v))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selections_are_non_empty_canonical_and_round_trip() {
        use SolverPurpose::{Image, Text};
        let names = stored(&[Image, Text, Image], SolverPurpose::as_str, "purposes").unwrap();
        assert_eq!(names, ["text", "image"]);
        assert_eq!(parsed(&SolverPurpose::ALL, SolverPurpose::as_str, &names), [Text, Image]);
        assert!(stored(&[], SolverComplexity::as_str, "complexities").is_err());
        assert_eq!(serde_json::from_str::<SolverComplexity>("\"High\"").unwrap(), SolverComplexity::High);
        assert_eq!(serde_json::to_value(Text).unwrap(), "text");
    }
}

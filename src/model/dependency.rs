#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyEdge {
    pub kind: EdgeKind,
    pub confidence: Confidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    Real,
    Inferred,
}

/// Best to worst, so `max()` keeps the worst label of a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    Confirmed,
    Inferred,
    Unknown,
}

impl std::fmt::Display for Confidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Confidence::Confirmed => "confirmed",
            Confidence::Inferred => "inferred",
            Confidence::Unknown => "unknown",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confidence_serializes_like_its_display_label() {
        for confidence in [
            Confidence::Confirmed,
            Confidence::Inferred,
            Confidence::Unknown,
        ] {
            assert_eq!(
                serde_json::to_value(confidence).unwrap(),
                confidence.to_string()
            );
        }
    }

    #[test]
    fn confidence_displays_lowercase_labels() {
        assert_eq!(Confidence::Confirmed.to_string(), "confirmed");
        assert_eq!(Confidence::Inferred.to_string(), "inferred");
        assert_eq!(Confidence::Unknown.to_string(), "unknown");
    }

    #[test]
    fn confidence_orders_from_best_to_worst() {
        assert!(Confidence::Confirmed < Confidence::Inferred);
        assert!(Confidence::Inferred < Confidence::Unknown);
    }
}

use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result};
use serde::Deserialize;
use tracing::{info, warn};

use crate::releases::Torrent;

pub const SCORING_FILE: &str = "scoring.toml";

/// Labels releases.moe stores as separate fields instead of tags. The tag filters
/// accept them as if they were tags.
const BEST_LABEL: &str = "Best";
const DUAL_AUDIO_LABEL: &str = "Dual Audio";

/// Every label the tag filters are known to match, used to warn about typos.
const KNOWN_LABELS: &[&str] = &[
    BEST_LABEL,
    DUAL_AUDIO_LABEL,
    "Broken",
    "Deband Recommended",
    "Deband Required",
    "Dolby Vision",
    "HDR",
    "Incomplete",
    "Misplaced Special",
    "VFR",
    "YUV444P",
];

/// Default weight for releases marked Best, applied when `best` is unset.
/// Large enough to dominate, so an empty/absent table just prioritizes Best.
fn default_best() -> i32 {
    100
}

/// The scoring table that decides which release(s) get the seeder boost
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScoringConfig {
    /// Weight for releases marked Best on releases.moe
    #[serde(default = "default_best")]
    pub best: i32,
    /// Weight for releases marked Dual Audio on releases.moe
    #[serde(default)]
    pub dual_audio: i32,
    /// Applied to the size factor: `<0` favors smaller, `>0` larger, `0` ignores
    #[serde(default)]
    pub size_weight: i32,
    /// Labels a release must all have to be returned (exact releases.moe label,
    /// including `Best` and `Dual Audio`). Empty requires nothing.
    #[serde(default)]
    pub require_tags: Vec<String>,
    /// Labels that remove a release from results entirely (exact releases.moe label,
    /// including `Best` and `Dual Audio`)
    #[serde(default)]
    pub exclude_tags: Vec<String>,
    /// Per-tag weights, keyed by the exact releases.moe tag label
    #[serde(default)]
    pub tags: HashMap<String, i32>,
}

impl Default for ScoringConfig {
    fn default() -> Self {
        Self {
            best: default_best(),
            dual_audio: 0,
            size_weight: 0,
            require_tags: Vec::new(),
            exclude_tags: Vec::new(),
            tags: HashMap::new(),
        }
    }
}

impl ScoringConfig {
    /// Load the scoring table from `<data_path>/scoring.toml`, falling back to defaults if absent
    pub fn load(data_path: &Path) -> Result<Self> {
        let path = data_path.join(SCORING_FILE);

        match std::fs::read_to_string(&path) {
            Ok(contents) => {
                info!("loaded scoring config from {}", path.display());
                let scoring: Self = toml::from_str(&contents)
                    .with_context(|| format!("failed to parse {}", path.display()))?;
                for label in scoring.unknown_filter_labels() {
                    warn!(
                        label,
                        "unrecognized label in require_tags or exclude_tags; check its spelling and capitalization"
                    );
                }
                Ok(scoring)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("failed to read {}", path.display())),
        }
    }

    /// Whether a release should be removed from results, either because it has an
    /// excluded label or because it is missing a required one.
    pub fn is_excluded(&self, release: &Torrent) -> bool {
        self.exclude_tags
            .iter()
            .any(|label| has_label(release, label))
            || !self
                .require_tags
                .iter()
                .all(|label| has_label(release, label))
    }

    /// Labels in the tag filters that releases.moe isn't known to use.
    fn unknown_filter_labels(&self) -> impl Iterator<Item = &str> {
        self.require_tags
            .iter()
            .chain(&self.exclude_tags)
            .map(String::as_str)
            .filter(|label| !KNOWN_LABELS.contains(label))
    }

    /// For each release, whether it is among the highest scorers in the set.
    pub fn priorities(&self, releases: &[Torrent]) -> Vec<bool> {
        if releases.is_empty() {
            return Vec::new();
        }

        let max_size = releases.iter().map(|r| r.size_bytes).max().unwrap_or(0);
        let min_size = releases.iter().map(|r| r.size_bytes).min().unwrap_or(0);
        let span = i128::from(max_size - min_size);

        let scores: Vec<i128> = releases
            .iter()
            .map(|release| {
                let mut base = 0i128;

                if release.is_best {
                    base += i128::from(self.best);
                }
                if release.dual_audio {
                    base += i128::from(self.dual_audio);
                }
                for tag in &release.tags {
                    if let Some(tag_weight) = self.tags.get(tag) {
                        base += i128::from(*tag_weight);
                    }
                }

                if span == 0 {
                    base
                } else {
                    // Scaled by `span`, so this is a large comparison key, not a real score.
                    base * span
                        + i128::from(self.size_weight) * i128::from(release.size_bytes - min_size)
                }
            })
            .collect();

        let best = scores.iter().copied().max().unwrap_or(0);
        scores.iter().map(|&score| score == best).collect()
    }
}

/// Whether a release carries `label`, either as a tag or as one of the labels
/// releases.moe stores in its own field.
fn has_label(release: &Torrent, label: &str) -> bool {
    match label {
        BEST_LABEL => release.is_best,
        DUAL_AUDIO_LABEL => release.dual_audio,
        _ => release.tags.iter().any(|tag| tag == label),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::releases::{Torrent, Tracker};

    fn torrent(id: &str, size: u64) -> Torrent {
        Torrent {
            id: id.to_string(),
            download_url: String::new(),
            source_url: String::new(),
            info_hash: None,
            published: None,
            feature_count: 0,
            size_bytes: size,
            is_best: false,
            dual_audio: false,
            tags: Vec::new(),
            anilist_id: None,
            tracker: Tracker::Nyaa,
        }
    }

    fn tagged(tags: &[&str]) -> Torrent {
        Torrent {
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            ..torrent("tagged", 100)
        }
    }

    #[test]
    fn parses_table() {
        let toml = r#"
            best = 100
            dual_audio = 50
            size_weight = 30
            require_tags = ["Dual Audio"]
            exclude_tags = ["Deband Required"]

            [tags]
            "HDR" = 20
            "VFR" = -10
        "#;

        let scoring: ScoringConfig = toml::from_str(toml).unwrap();
        assert_eq!(scoring.best, 100);
        assert_eq!(scoring.dual_audio, 50);
        assert_eq!(scoring.size_weight, 30);
        assert_eq!(scoring.require_tags, vec!["Dual Audio".to_string()]);
        assert_eq!(scoring.exclude_tags, vec!["Deband Required".to_string()]);
        assert_eq!(scoring.tags.get("HDR"), Some(&20));
        assert_eq!(scoring.tags.get("VFR"), Some(&-10));
    }

    #[test]
    fn minimal_table_uses_defaults() {
        let scoring: ScoringConfig = toml::from_str("best = 100\n").unwrap();
        assert_eq!(scoring.best, 100);
        assert_eq!(scoring.dual_audio, 0);
        assert!(scoring.require_tags.is_empty());
        assert!(scoring.exclude_tags.is_empty());
        assert!(scoring.tags.is_empty());
    }

    #[test]
    fn best_weight_wins() {
        let scoring = ScoringConfig {
            best: 100,
            ..Default::default()
        };
        let mut a = torrent("a", 100);
        a.is_best = true;
        let b = torrent("b", 50);

        assert_eq!(scoring.priorities(&[a, b]), vec![true, false]);
    }

    #[test]
    fn size_weight_favors_smaller() {
        let scoring = ScoringConfig {
            size_weight: -30,
            ..Default::default()
        };
        let big = torrent("big", 1000);
        let small = torrent("small", 100);

        assert_eq!(scoring.priorities(&[big, small]), vec![false, true]);
    }

    #[test]
    fn ties_all_win() {
        let scoring = ScoringConfig {
            best: 100,
            ..Default::default()
        };
        let mut a = torrent("a", 100);
        a.is_best = true;
        let mut b = torrent("b", 100);
        b.is_best = true;

        assert_eq!(scoring.priorities(&[a, b]), vec![true, true]);
    }

    #[test]
    fn empty_set_has_no_priorities() {
        let scoring = ScoringConfig::default();
        assert!(scoring.priorities(&[]).is_empty());
    }

    #[test]
    fn exclude_matches_exact_tag() {
        let scoring = ScoringConfig {
            exclude_tags: vec!["Deband Required".to_string()],
            ..Default::default()
        };
        assert!(scoring.is_excluded(&tagged(&["Deband Required"])));
        assert!(!scoring.is_excluded(&tagged(&["HDR"])));
        assert!(!scoring.is_excluded(&tagged(&[])));
    }

    #[test]
    fn exclude_accepts_dual_audio() {
        let scoring = ScoringConfig {
            exclude_tags: vec!["Dual Audio".to_string()],
            ..Default::default()
        };
        let mut dual = tagged(&[]);
        dual.dual_audio = true;

        assert!(scoring.is_excluded(&dual));
        assert!(!scoring.is_excluded(&tagged(&[])));
    }

    #[test]
    fn require_dual_audio_drops_everything_else() {
        let scoring = ScoringConfig {
            require_tags: vec!["Dual Audio".to_string()],
            ..Default::default()
        };
        let mut dual = tagged(&[]);
        dual.dual_audio = true;
        let mut best = tagged(&[]);
        best.is_best = true;

        assert!(!scoring.is_excluded(&dual));
        assert!(scoring.is_excluded(&best));
    }

    #[test]
    fn require_needs_every_label() {
        let scoring = ScoringConfig {
            require_tags: vec![
                "Dual Audio".to_string(),
                "Best".to_string(),
                "HDR".to_string(),
            ],
            ..Default::default()
        };
        let mut release = tagged(&["HDR"]);
        release.dual_audio = true;
        assert!(scoring.is_excluded(&release));

        release.is_best = true;
        assert!(!scoring.is_excluded(&release));

        release.tags.clear();
        assert!(scoring.is_excluded(&release));
    }

    #[test]
    fn exclude_wins_over_require() {
        let scoring = ScoringConfig {
            require_tags: vec!["Dual Audio".to_string()],
            exclude_tags: vec!["Broken".to_string()],
            ..Default::default()
        };
        let mut release = tagged(&["Broken"]);
        release.dual_audio = true;

        assert!(scoring.is_excluded(&release));
    }

    #[test]
    fn unknown_filter_labels_are_reported() {
        let scoring = ScoringConfig {
            require_tags: vec!["Dual Audio".to_string(), "dual-audio".to_string()],
            exclude_tags: vec!["Broken".to_string(), "Brokn".to_string()],
            ..Default::default()
        };

        assert_eq!(
            scoring.unknown_filter_labels().collect::<Vec<_>>(),
            vec!["dual-audio", "Brokn"]
        );
    }

    #[test]
    fn load_without_file_uses_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let scoring = ScoringConfig::load(dir.path()).unwrap();
        assert_eq!(scoring.best, default_best());
        assert_eq!(scoring.dual_audio, 0);
        assert_eq!(scoring.size_weight, 0);
        assert!(scoring.exclude_tags.is_empty());
    }

    #[test]
    fn load_empty_file_matches_no_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SCORING_FILE), "\n  \n").unwrap();
        let scoring = ScoringConfig::load(dir.path()).unwrap();
        assert_eq!(scoring.best, default_best());
        assert_eq!(scoring.dual_audio, 0);
        assert_eq!(scoring.size_weight, 0);
        assert!(scoring.exclude_tags.is_empty());
    }

    #[test]
    fn load_reads_file_when_present() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SCORING_FILE), "best = 42\n").unwrap();
        let scoring = ScoringConfig::load(dir.path()).unwrap();
        assert_eq!(scoring.best, 42);
    }
}

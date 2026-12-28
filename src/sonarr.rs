use std::{
    collections::{BTreeSet, HashMap},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
};

use reqwest::Client;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::sync::{Mutex, RwLock};
use tokio::task;
use tracing::{trace, warn};

use crate::config::SonarrConfig;
use crate::ids::TvdbId;

const CACHE_FILENAME: &str = "sonarr_titles.json";

#[derive(Debug, Clone)]
pub struct SonarrClient {
    http: Client,
    config: SonarrConfig,
    cache: Arc<RwLock<HashMap<TvdbId, String>>>,
    persist_lock: Arc<Mutex<()>>,
    cache_path: PathBuf,
}

impl SonarrClient {
    pub fn new(http: Client, config: SonarrConfig, data_path: PathBuf) -> anyhow::Result<Self> {
        let cache_path = data_path.join(CACHE_FILENAME);

        let cache = load_cache(&cache_path)?;

        Ok(Self {
            http,
            config,
            cache: Arc::new(RwLock::new(cache)),
            persist_lock: Arc::new(Mutex::new(())),
            cache_path,
        })
    }

    pub async fn resolve_name(&self, tvdb_id: TvdbId) -> Result<String, SonarrError> {
        if let Some(cached) = self.cached_title(tvdb_id).await {
            trace!(%tvdb_id, "using cached Sonarr title");
            return Ok(cached);
        }

        let mut url = self
            .config
            .url
            .join("api/v3/series/lookup")
            .map_err(SonarrError::Url)?;

        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("term", &format!("tvdb:{tvdb_id}"));
        }

        trace!(
            %tvdb_id,
            url = %url,
            "requesting Sonarr series lookup"
        );

        let response = self
            .http
            .get(url)
            .header("X-Api-Key", &self.config.api_key)
            .send()
            .await?;

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            warn!(
                %tvdb_id,
                status = status.as_u16(),
                body = %body,
                "Sonarr series lookup returned non-success status"
            );
            return Err(SonarrError::Api {
                tvdb_id,
                status: status.as_u16(),
                body,
            });
        }

        let payload: Vec<SeriesLookupEntry> = response.json().await?;

        trace!(
            %tvdb_id,
            results = payload.len(),
            "Sonarr series lookup response received"
        );

        let Some(title) = payload.into_iter().find_map(|entry| entry.title) else {
            return Err(SonarrError::NotFound { tvdb_id });
        };

        if let Err(error) = self.store_title(tvdb_id, &title).await {
            warn!(%error, "failed to save Sonarr cache to disk");
        }

        Ok(title)
    }

    /// Sonarr's own IDs for the library series that use scene numbering, limited to
    /// `tvdb_id` if given.
    pub async fn scene_numbered_series(
        &self,
        tvdb_id: Option<TvdbId>,
    ) -> Result<HashMap<TvdbId, u32>, SonarrError> {
        let query = tvdb_id.map(|id| ("tvdbId", id.to_string()));
        let series: Vec<SeriesEntry> = self.get("api/v3/series", query).await?;
        Ok(series
            .into_iter()
            .filter(|series| series.use_scene_numbering)
            .map(|series| (series.tvdb_id, series.id))
            .collect())
    }

    pub async fn scene_seasons(&self, series_id: u32) -> Result<SceneSeasons, SonarrError> {
        let query = Some(("seriesId", series_id.to_string()));
        Ok(SceneSeasons(self.get("api/v3/episode", query).await?))
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: Option<(&str, String)>,
    ) -> Result<T, SonarrError> {
        let mut url = self.config.url.join(path).map_err(SonarrError::Url)?;
        if let Some((key, value)) = query {
            url.query_pairs_mut().append_pair(key, &value);
        }
        let response = self
            .http
            .get(url)
            .header("X-Api-Key", &self.config.api_key)
            .send()
            .await?
            .error_for_status()?;
        Ok(response.json().await?)
    }

    async fn cached_title(&self, tvdb_id: TvdbId) -> Option<String> {
        let guard = self.cache.read().await;
        guard.get(&tvdb_id).cloned()
    }

    async fn store_title(&self, tvdb_id: TvdbId, title: &str) -> Result<(), SonarrError> {
        {
            let mut guard = self.cache.write().await;
            guard.insert(tvdb_id, title.to_string());
        }
        self.persist_cache().await
    }

    async fn persist_cache(&self) -> Result<(), SonarrError> {
        let _lock = self.persist_lock.lock().await;

        // Clone snapshot under the read lock, then offload serialization + write
        // to a blocking thread to avoid blocking tokio worker threads.
        let snapshot = {
            let guard = self.cache.read().await;
            guard.clone()
        };

        let path = self.cache_path.clone();

        let result = task::spawn_blocking(
            move || -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
                let json = serde_json::to_vec_pretty(&snapshot)?;
                crate::fs::write_atomic(&path, &json)?;
                Ok(())
            },
        )
        .await
        .map_err(|source| SonarrError::CacheWrite {
            source: std::io::Error::other(format!("join error: {source}")),
            path: self.cache_path.clone(),
        })?;

        if let Err(err) = result {
            return Err(SonarrError::CacheWrite {
                source: std::io::Error::other(err.to_string()),
                path: self.cache_path.clone(),
            });
        }

        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeriesEntry {
    id: u32,
    tvdb_id: TvdbId,
    #[serde(default)]
    use_scene_numbering: bool,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpisodeEntry {
    season_number: u32,
    scene_season_number: Option<u32>,
}

/// The scene numbering of a series' episodes, empty if Sonarr doesn't use it.
///
/// Sonarr searches for scene seasons, and reads the season in a release title as a scene
/// season if the series has it, or as a TVDB season if not.
#[derive(Debug, Default)]
pub struct SceneSeasons(Vec<EpisodeEntry>);

impl SceneSeasons {
    /// Builds the numbering from `(tvdb season, scene season)` pairs, one per episode.
    #[cfg(test)]
    pub fn new(episodes: &[(u32, Option<u32>)]) -> Self {
        Self(
            episodes
                .iter()
                .map(|&(season_number, scene_season_number)| EpisodeEntry {
                    season_number,
                    scene_season_number,
                })
                .collect(),
        )
    }

    /// The TVDB seasons Sonarr takes `season` to mean. Returns `None` if they can't be
    /// matched to releases because it only covers part of another season.
    pub fn tvdb_seasons(&self, season: u32) -> Option<BTreeSet<u32>> {
        let regular = || self.0.iter().filter(|episode| episode.season_number > 0);
        let seasons: BTreeSet<u32> = regular()
            .filter(|episode| episode.scene_season_number == Some(season))
            .map(|episode| episode.season_number)
            .collect();

        if seasons.is_empty() || seasons == BTreeSet::from([season]) {
            return Some(BTreeSet::from([season]));
        }

        let whole = regular()
            .filter(|episode| seasons.contains(&episode.season_number))
            .all(|episode| {
                episode
                    .scene_season_number
                    .is_none_or(|scene| scene == season)
            });
        whole.then_some(seasons)
    }

    /// The scene season that a TVDB season starts in.
    pub fn scene_season(&self, season: u32) -> Option<u32> {
        self.0
            .iter()
            .filter(|episode| episode.season_number == season)
            .find_map(|episode| episode.scene_season_number)
    }
}

#[derive(Debug, Deserialize)]
struct SeriesLookupEntry {
    #[serde(default)]
    title: Option<String>,
}

fn load_cache(path: &Path) -> Result<HashMap<TvdbId, String>, SonarrError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| SonarrError::CacheDir {
            source,
            path: parent.to_path_buf(),
        })?;
    }

    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(source) => {
            return Err(SonarrError::CacheRead {
                source,
                path: path.to_path_buf(),
            });
        }
    };

    if bytes.is_empty() {
        return Ok(HashMap::new());
    }

    let data: HashMap<TvdbId, String> =
        serde_json::from_slice(&bytes).map_err(|source| SonarrError::CacheParse {
            source,
            path: path.to_path_buf(),
        })?;

    Ok(data)
}

#[derive(Debug, Error)]
pub enum SonarrError {
    #[error("failed to build Sonarr request url")]
    Url(#[from] url::ParseError),
    #[error("http error when querying Sonarr api")]
    Http(#[from] reqwest::Error),
    #[error("Sonarr api returned {status} for tvdb {tvdb_id}: {body}")]
    Api {
        tvdb_id: TvdbId,
        status: u16,
        body: String,
    },
    #[error("no Sonarr series title found for tvdb {tvdb_id}")]
    NotFound { tvdb_id: TvdbId },
    #[error("failed to read cached Sonarr titles at {path}")]
    CacheRead {
        #[source]
        source: std::io::Error,
        path: PathBuf,
    },
    #[error("failed to write cached Sonarr titles at {path}")]
    CacheWrite {
        #[source]
        source: std::io::Error,
        path: PathBuf,
    },
    #[error("failed to parse cached Sonarr titles at {path}")]
    CacheParse {
        #[source]
        source: serde_json::Error,
        path: PathBuf,
    },
    #[error("failed to create cache directory at {path}")]
    CacheDir {
        #[source]
        source: std::io::Error,
        path: PathBuf,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_config() -> SonarrConfig {
        SonarrConfig {
            url: reqwest::Url::parse("http://localhost:8989/").unwrap(),
            api_key: "test-key".to_string(),
        }
    }

    fn make_client(dir: &TempDir) -> SonarrClient {
        SonarrClient::new(
            crate::http::client().unwrap(),
            make_config(),
            dir.path().to_path_buf(),
        )
        .expect("client construction must succeed")
    }

    #[test]
    fn loads_cache_from_disk() {
        let dir = TempDir::new().unwrap();

        let missing = dir.path().join("missing.json");
        assert!(load_cache(&missing).unwrap().is_empty());

        let empty = dir.path().join("empty.json");
        std::fs::write(&empty, "").unwrap();
        assert!(load_cache(&empty).unwrap().is_empty());

        let populated = dir.path().join("populated.json");
        std::fs::write(&populated, r#"{"42":"Naruto","99":"Bleach"}"#).unwrap();
        let cache = load_cache(&populated).unwrap();
        assert_eq!(cache.get(&TvdbId(42)), Some(&"Naruto".to_string()));
        assert_eq!(cache.get(&TvdbId(99)), Some(&"Bleach".to_string()));

        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, "not json").unwrap();
        assert!(matches!(
            load_cache(&bad),
            Err(SonarrError::CacheParse { .. })
        ));
    }

    #[test]
    fn converts_scene_seasons_to_tvdb() {
        let seasons = |numbers: &[u32]| Some(numbers.iter().copied().collect::<BTreeSet<_>>());

        assert_eq!(SceneSeasons::default().tvdb_seasons(2), seasons(&[2]));

        // Fairy Tail: TVDB seasons 1-4, 5-7 and 8 are scene seasons 1, 2 and 3.
        let fairy_tail = SceneSeasons::new(&[
            (0, Some(2)),
            (1, Some(1)),
            (4, Some(1)),
            (5, Some(2)),
            (7, Some(2)),
            (7, None),
            (8, Some(3)),
        ]);
        assert_eq!(fairy_tail.tvdb_seasons(1), seasons(&[1, 4]));
        assert_eq!(fairy_tail.tvdb_seasons(2), seasons(&[5, 7]));
        assert_eq!(fairy_tail.tvdb_seasons(3), seasons(&[8]));
        // Not a scene season, so it's a TVDB one.
        assert_eq!(fairy_tail.tvdb_seasons(5), seasons(&[5]));
        assert_eq!(fairy_tail.scene_season(5), Some(2));

        // One TVDB season split into two scene seasons.
        let split = SceneSeasons::new(&[(1, Some(1)), (1, Some(2))]);
        assert_eq!(split.tvdb_seasons(1), seasons(&[1]));
        assert_eq!(split.tvdb_seasons(2), None);
    }

    #[test]
    fn parses_series_and_episodes() {
        let series: Vec<SeriesEntry> =
            serde_json::from_str(r#"[{"id":3,"tvdbId":114801,"useSceneNumbering":true}]"#).unwrap();
        assert!(series[0].use_scene_numbering);

        let episodes: Vec<EpisodeEntry> = serde_json::from_str(
            r#"[{"seasonNumber":5,"sceneSeasonNumber":2},{"seasonNumber":9}]"#,
        )
        .unwrap();
        assert_eq!(episodes[0].scene_season_number, Some(2));
        assert_eq!(episodes[1].scene_season_number, None);
    }

    #[tokio::test]
    async fn stores_and_retrieves_titles() {
        let dir = TempDir::new().unwrap();
        let client = make_client(&dir);

        assert_eq!(client.cached_title(TvdbId(42)).await, None);

        client.store_title(TvdbId(42), "Naruto").await.unwrap();
        assert_eq!(
            client.cached_title(TvdbId(42)).await,
            Some("Naruto".to_string())
        );

        let reloaded = load_cache(&dir.path().join(CACHE_FILENAME)).unwrap();
        assert_eq!(reloaded.get(&TvdbId(42)), Some(&"Naruto".to_string()));
    }

    #[tokio::test]
    async fn concurrent_stores_do_not_corrupt_cache() {
        let dir = TempDir::new().unwrap();
        let client = make_client(&dir);

        let mut handles = Vec::new();
        for i in 0..50 {
            let c = client.clone();
            handles.push(tokio::spawn(async move {
                c.store_title(
                    TvdbId(i),
                    &format!("Title {i} with some padding text to vary payload length {i}"),
                )
                .await
                .unwrap();
            }));
        }

        for handle in handles {
            handle.await.unwrap();
        }

        let reloaded = load_cache(&dir.path().join(CACHE_FILENAME)).unwrap();
        assert_eq!(reloaded.len(), 50);
        for i in 0..50 {
            assert_eq!(
                reloaded.get(&TvdbId(i)),
                Some(&format!(
                    "Title {i} with some padding text to vary payload length {i}"
                ))
            );
        }
    }
}

use crate::config::Config;
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use futures_util::StreamExt;
use reqwest::{Client, Method, Response};
use rsa::{pkcs1::DecodeRsaPrivateKey, pkcs8::DecodePrivateKey, RsaPrivateKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet}, path::PathBuf, sync::Arc, time::Duration};
use tokio::{io::AsyncWriteExt, sync::Mutex};
use widevine::device::{DeviceType, SecurityLevel};
use widevine::{Cdm, Device, LicenseType, Pssh};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub duration: f64,
}
impl Track {
    pub fn parse(v: &Value) -> Option<Self> {
        let a = &v["attributes"];
        let id = if v["type"] == "library-songs" {
            a["playParams"]["catalogId"].as_str()?
        } else {
            v["id"].as_str()?
        };
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(Self {
            id: id.into(),
            title: a["name"].as_str().unwrap_or("Без названия").into(),
            artist: a["artistName"].as_str().unwrap_or("").into(),
            duration: a["durationInMillis"].as_f64().unwrap_or(0.) / 1000.,
        })
    }
}
/// An Apple Music radio station. Personal ("Моя станция"), Discovery and
/// artist/song stations are all the same resource for the API: the queue asks
/// the station for the next tracks and refills itself from it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Station {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub live: bool,
}
impl Station {
    pub fn parse(value: &Value) -> Option<Self> {
        let id = value["id"].as_str()?;
        if !valid_station_id(id) {
            return None;
        }
        Some(Self {
            id: id.into(),
            name: value["attributes"]["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or("Станция")
                .into(),
            live: value["attributes"]["isLive"].as_bool().unwrap_or(false),
        })
    }
}
fn valid_station_id(id: &str) -> bool {
    id.len() > 3
        && id.len() <= 128
        && id.starts_with("ra.")
        && id.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}
/// One resolved catalog selection: a queue of tracks and, for radio, the
/// station it keeps refilling from.
#[derive(Clone, Debug)]
pub struct Selection {
    pub tracks: Vec<Track>,
    pub radio: Option<Station>,
    pub name: Option<String>,
    pub source: String,
}
impl Selection {
    pub fn tracks(tracks: Vec<Track>, source: &str, name: Option<String>) -> Self {
        Self {
            tracks,
            radio: None,
            name,
            source: source.into(),
        }
    }
    pub fn radio(station: Station, tracks: Vec<Track>, source: &str) -> Self {
        Self {
            tracks,
            radio: Some(station.clone()),
            name: Some(station.name),
            source: source.into(),
        }
    }
}
#[derive(Clone, Debug, Default)]
struct DiscoveredStations {
    personal: Option<Station>,
    discovery: Option<Station>,
}
#[derive(Clone)]
pub struct Apple {
    pub http: Client,
    pub config: Arc<Config>,
    pub private: PathBuf,
    pub cache: PathBuf,
    pub storefront: String,
    gate: Arc<Mutex<tokio::time::Instant>>,
    prepare_gate: Arc<Mutex<()>>,
    /// The genre table never changes for a storefront; fetched once.
    genres: Arc<Mutex<Option<Vec<(String, String)>>>>,
    /// Personal and Discovery stations are discovered from the account once.
    stations: Arc<Mutex<Option<DiscoveredStations>>>,
}
// Space request starts, not entire HTTP responses. Slow recommendations must
// not hold the foreground search behind a network round trip.
async fn paced<T>(
    gate: &Mutex<tokio::time::Instant>,
    request: impl std::future::Future<Output = T>,
) -> T {
    {
        let mut last = gate.lock().await;
        tokio::time::sleep(Duration::from_millis(300).saturating_sub(last.elapsed())).await;
        *last = tokio::time::Instant::now();
    }
    request.await
}
struct TemporaryAudio {
    input: PathBuf,
    output: PathBuf,
}
impl Drop for TemporaryAudio {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.input);
        let _ = std::fs::remove_file(&self.output);
    }
}
async fn response(r: Result<Response, reqwest::Error>) -> Result<Response> {
    let r = r.map_err(|e| anyhow!(e.without_url()))?;
    ensure!(
        r.status().is_success(),
        "Apple Music HTTP {}",
        r.status().as_u16()
    );
    Ok(r)
}
impl Apple {
    #[cfg(test)]
    pub fn fixture(private: PathBuf) -> Self {
        Self {
            http: Client::new(),
            config: Arc::new(serde_json::from_value(json!({"apple_app_token":"fixture", "apple_user_token":"fixture", "agent_token":"fixture"})).unwrap()),
            cache: private.join("cache"), private, storefront: "fixture".into(),
            gate: Arc::new(Mutex::new(tokio::time::Instant::now() - Duration::from_secs(1))),
            prepare_gate: Arc::new(Mutex::new(())),
            genres: Arc::new(Mutex::new(None)),
            stations: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn new(config: Arc<Config>, private: PathBuf, cache: PathBuf) -> Result<Self> {
        tokio::fs::create_dir_all(&cache).await?;
        let http = Client::builder()
            .timeout(Duration::from_secs(90))
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()?;
        let mut a = Self {
            http,
            config,
            private,
            cache,
            storefront: String::new(),
            gate: Arc::new(Mutex::new(
                tokio::time::Instant::now() - Duration::from_secs(1),
            )),
            prepare_gate: Arc::new(Mutex::new(())),
            genres: Arc::new(Mutex::new(None)),
            stations: Arc::new(Mutex::new(None)),
        };
        a.storefront = a.api("me/storefront", Method::GET, &[]).await?["data"][0]["id"]
            .as_str()
            .context("Missing Apple storefront")?
            .into();
        Ok(a)
    }
    pub async fn api(&self, path: &str, method: Method, params: &[(&str, &str)]) -> Result<Value> {
        ensure!(
            !path.starts_with('/') && !path.contains("://"),
            "Invalid Apple API path"
        );
        for attempt in 0..5 {
            let mut request = self
                .http
                .request(
                    method.clone(),
                    format!("https://api.music.apple.com/v1/{path}"),
                )
                .bearer_auth(&self.config.apple_app_token)
                .header("Music-User-Token", &self.config.apple_user_token)
                // Web-player tokens (iss=AMPWebPlay) are rejected without this origin.
                .header("origin", "https://music.apple.com")
                .query(params);
            if method == Method::POST {
                request = request.json(&json!({}));
            }
            let r = paced(&self.gate, request.send())
                .await
                .map_err(|e| anyhow!(e.without_url()))?;
            let code = r.status().as_u16();
            if [429, 500, 502, 503, 504].contains(&code) {
                tokio::time::sleep(Duration::from_secs(1 << attempt.min(3))).await;
                continue;
            }
            if code == 401 || code == 403 {
                bail!("Нужно заново привязать Apple Music.");
            }
            return Ok(response(Ok(r)).await?.json().await?);
        }
        bail!("Apple Music временно ограничил запросы.")
    }
    /// Rate a song in Apple Music: `1` is a like, `-1` a dislike. This is what
    /// Apple's own player does, so the like shows up on the phone and in
    /// "Любимые треки".
    pub async fn rate(&self, id: &str, liked: bool) -> Result<()> {
        ensure!(
            !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()),
            "Некорректный идентификатор песни."
        );
        let value = if liked { 1 } else { -1 };
        for attempt in 0..3 {
            let request = self
                .http
                .request(
                    Method::PUT,
                    format!("https://api.music.apple.com/v1/me/ratings/songs/{id}"),
                )
                .bearer_auth(&self.config.apple_app_token)
                .header("Music-User-Token", &self.config.apple_user_token)
                .header("origin", "https://music.apple.com")
                .json(&json!({"type": "rating", "attributes": {"value": value}}));
            let r = paced(&self.gate, request.send())
                .await
                .map_err(|e| anyhow!(e.without_url()))?;
            let code = r.status().as_u16();
            if [429, 500, 502, 503, 504].contains(&code) {
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                continue;
            }
            if code == 401 || code == 403 {
                bail!("Нужно заново привязать Apple Music.");
            }
            let data = response(Ok(r)).await?.json::<Value>().await?;
            if data["data"][0]["attributes"]["value"].as_i64() == Some(value) {
                return Ok(());
            }
            bail!("Apple Music отклонил оценку.");
        }
        bail!("Apple Music временно ограничил запросы.")
    }
    /// The account's liked songs: Apple keeps them in a private library playlist
    /// ("Любимые треки" / "Favourite Songs"), so it is found by name.
    pub async fn favorites(&self) -> Result<Vec<Track>> {
        let data = self
            .api("me/library/playlists", Method::GET, &[("limit", "100")])
            .await?;
        let mut found = None;
        for playlist in data["data"].as_array().into_iter().flatten() {
            let name = playlist["attributes"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase();
            if name.contains("favourite")
                || name.contains("favorite")
                || name.contains("любим")
            {
                found = playlist["id"].as_str().map(str::to_string);
                break;
            }
        }
        let Some(id) = found else {
            bail!("Не нашла плейлист любимых треков.");
        };
        ensure!(
            id.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'),
            "Некорректный идентификатор плейлиста."
        );
        let tracks = self
            .tracks(
                format!("me/library/playlists/{id}/tracks"),
                vec![("limit", "100")],
            )
            .await?;
        ensure!(!tracks.is_empty(), "Плейлист любимых треков пуст.");
        Ok(tracks)
    }
    pub async fn search(&self, query: &str, kind: &str) -> Result<Value> {
        self.search_limit(query, kind, 10).await
    }
    pub async fn search_limit(&self, query: &str, kind: &str, limit: usize) -> Result<Value> {
        let limit = limit.to_string();
        self.api(
            &format!("catalog/{}/search", self.storefront),
            Method::GET,
            &[("term", query), ("types", kind), ("limit", &limit)],
        )
        .await
    }
    /// Resolve a request without an explicit "these are lyrics" marker.
    ///
    /// Apple's search returns both title matches and lyric matches for the same
    /// phrase, so the caller does not need to know which one it said. An exact
    /// artist still wins; otherwise an exact canonical title wins, and only
    /// then the lyric ranking is used.
    pub async fn smart(&self, query: &str) -> Result<Selection> {
        let data = self.search_limit(query, "songs,artists", 25).await?;
        let results = &data["results"];
        let exact_artist = results["artists"]["data"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|artist| {
                name_score(
                    query,
                    artist["attributes"]["name"].as_str().unwrap_or(""),
                ) == EXACT
            });
        if exact_artist {
            return self.select(query, "artist").await;
        }
        let songs = results["songs"]["data"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let track = smart_track(query, &songs)
            .or_else(|| lyrics_track(&songs))
            .or_else(|| songs.first().and_then(Track::parse));
        Ok(Selection::tracks(
            track.into_iter().collect(),
            "smart",
            None,
        ))
    }
    /// Apple's catalog search indexes lyrics, even though the API documents
    /// only the `term` parameter. Search by a remembered line and pick the
    /// canonical recording rather than the first cover with the words in its
    /// title.
    pub async fn lyrics(&self, query: &str) -> Result<Selection> {
        let data = self.search_limit(query, "songs", 25).await?;
        let songs = data["results"]["songs"]["data"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let track = lyrics_track(&songs).or_else(|| songs.first().and_then(Track::parse));
        Ok(Selection::tracks(
            track.into_iter().collect(),
            "lyrics",
            None,
        ))
    }
    pub async fn tracks(&self, path: String, params: Vec<(&str, &str)>) -> Result<Vec<Track>> {
        let mut path = path;
        let mut params = params;
        let mut result = vec![];
        let mut ids = HashSet::new();
        let mut pages = HashSet::new();
        while pages.insert(path.clone()) && result.len() < 500 {
            let data = self.api(&path, Method::GET, &params).await?;
            params.clear();
            for raw in data["data"].as_array().into_iter().flatten() {
                if let Some(t) = Track::parse(raw) {
                    if ids.insert(t.id.clone()) {
                        result.push(t);
                        if result.len() == 500 {
                            break;
                        }
                    }
                }
            }
            let Some(next) = data["next"].as_str() else {
                break;
            };
            ensure!(
                next.starts_with("/v1/") && !next.contains("://"),
                "Invalid Apple pagination URL"
            );
            path = next[4..].into();
        }
        Ok(result)
    }
    pub async fn select(&self, query: &str, mode: &str) -> Result<Selection> {
        if mode == "library" {
            let tracks = self
                .tracks("me/library/songs".into(), vec![("limit", "100")])
                .await?;
            return Ok(Selection::tracks(
                tracks,
                "library",
                Some("музыку из медиатеки".into()),
            ));
        }
        // User playlists are not in the catalog: look at the library first.
        if mode == "playlist" {
            return self.playlist(query).await;
        }
        let types = match mode {
            "play" => "songs",
            "album" => "albums",
            "artist" => "artists",
            _ => "songs,artists",
        };
        let data = self.search(query, types).await?;
        let results = &data["results"];
        let best = |resource: &str| -> Option<usize> { best_index(query, results, resource) };
        let mut mode = mode;
        if mode == "auto"
            && best("artists").is_some_and(|index| {
                name_score(
                    query,
                    results["artists"]["data"][index]["attributes"]["name"]
                        .as_str()
                        .unwrap_or(""),
                ) == EXACT
            })
        {
            mode = "artist";
        }
        if mode == "play" || mode == "auto" {
            let songs = results["songs"]["data"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let tracks = songs.iter().filter_map(Track::parse).collect::<Vec<_>>();
            return Ok(Selection::tracks(
                smart_track(query, &songs)
                    .or_else(|| lyrics_track(&songs))
                    .or_else(|| best_track(query, &tracks))
                    .into_iter()
                    .collect(),
                "search",
                None,
            ));
        }
        let resource = match mode {
            "artist" => "artists",
            "album" => "albums",
            _ => bail!("Unknown selection"),
        };
        let Some(index) = best(resource) else {
            return Ok(Selection::tracks(vec![], "search", None));
        };
        let item = &results[resource]["data"][index];
        let Some(id) = item["id"].as_str() else {
            return Ok(Selection::tracks(vec![], "search", None));
        };
        ensure!(valid_catalog_id(id), "Invalid catalog ID");
        let name = item["attributes"]["name"].as_str().unwrap_or("").to_string();
        let tracks = if mode == "artist" {
            self.tracks(
                format!(
                    "catalog/{}/artists/{id}/view/top-songs",
                    self.storefront
                ),
                vec![("limit", "50")],
            )
            .await?
        } else {
            self.tracks(
                format!("catalog/{}/albums/{id}/tracks", self.storefront),
                vec![("limit", "100")],
            )
            .await?
        };
        let name = if mode == "artist" {
            format!("лучшее у {name}")
        } else {
            name
        };
        Ok(Selection::tracks(tracks, mode, Some(name)))
    }
    pub async fn similar(&self, seed: &str) -> Result<Vec<Track>> {
        self.station_tracks(&format!("ra.{seed}"), 10).await
    }

    /// Dispatch a browsing action to the catalog layer.
    pub async fn selection(&self, action: &str, query: &str) -> Result<Selection> {
        match action {
            "radio" => self.radio(query).await,
            "charts" => self.charts(query).await,
            "genre" => self.genre(query).await,
            "for_you" => self.for_you().await,
            "recent" => self.recent().await,
            "library_playlists" => self.library_playlists().await,
            "library_playlist" => self.library_playlist(query).await,
            "library_albums" => self.library_albums().await,
            "library_artists" => self.library_artists().await,
            "artist_albums" => self.artist_albums(query).await,
            "lyrics" => self.lyrics(query).await,
            "smart" => self.smart(query).await,
            other => self.select(query, other).await,
        }
    }

    /// Catalog stations matching a name ("Rock Station", "Apple Music 1").
    pub async fn stations(&self, query: &str) -> Result<Vec<Station>> {
        let data = self.search(query, "stations").await?;
        Ok(data["results"]["stations"]["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Station::parse)
            .collect())
    }

    /// The next batch of a station. Apple answers with two tracks unless asked
    /// for more, so the queue requests a whole batch in one call.
    pub async fn station_tracks(&self, station: &str, limit: usize) -> Result<Vec<Track>> {
        ensure!(valid_station_id(station), "Некорректная станция.");
        let limit = limit.clamp(1, 10).to_string();
        let data = self
            .api(
                &format!("me/stations/next-tracks/{station}"),
                Method::POST,
                &[("include", "artists"), ("limit", limit.as_str())],
            )
            .await?;
        Ok(data["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Track::parse)
            .collect())
    }

    /// The account's own station ("Артём’s Station") and Discovery Station.
    async fn discovered_stations(&self) -> Result<DiscoveredStations> {
        if let Some(cached) = self.stations.lock().await.clone() {
            return Ok(cached);
        }
        let mut found = vec![];
        let recommendations = self
            .api("me/recommendations", Method::GET, &[("limit", "20")])
            .await?;
        collect_stations(&recommendations, &mut found);
        if found.is_empty() {
            // Accounts without "Stations for You" still keep both stations in
            // heavy rotation; this call is the fallback.
            let heavy = self
                .api("me/history/heavy-rotation", Method::GET, &[("limit", "10")])
                .await?;
            collect_stations(&heavy, &mut found);
        }
        let personal = found.iter().find(|s| s.id.starts_with("ra.u-")).cloned();
        let discovery = found
            .iter()
            .find(|s| normalize(&s.name).contains("discovery"))
            .cloned();
        let cache = DiscoveredStations {
            personal,
            discovery,
        };
        *self.stations.lock().await = Some(cache.clone());
        Ok(cache)
    }
    pub async fn personal_station(&self) -> Result<Station> {
        self.discovered_stations()
            .await?
            .personal
            .ok_or_else(|| anyhow!("Не нашла вашу личную станцию в Apple Music."))
    }
    pub async fn discovery_station(&self) -> Result<Station> {
        if let Some(station) = self.discovered_stations().await?.discovery {
            return Ok(station);
        }
        let found = self.stations("Discovery Station").await?;
        best_station("Discovery", &found).ok_or_else(|| anyhow!("Не нашла станцию открытий."))
    }

    /// Stations the account already knows: the last played ones and the two
    /// personal stations. Apple's catalog search does not index names like
    /// "Energy" that exist only for this account.
    async fn account_stations(&self) -> Vec<Station> {
        let mut out: Vec<Station> = vec![];
        if let Ok(data) = self
            .api("me/recent/played", Method::GET, &[("limit", "10")])
            .await
        {
            for item in data["data"].as_array().into_iter().flatten() {
                if item["type"] != "stations" {
                    continue;
                }
                if let Some(station) = Station::parse(item) {
                    if !out.iter().any(|old| old.id == station.id) {
                        out.push(station);
                    }
                }
            }
        }
        if let Ok(discovered) = self.discovered_stations().await {
            for station in [discovered.personal, discovered.discovery]
                .into_iter()
                .flatten()
            {
                if !out.iter().any(|old| old.id == station.id) {
                    out.push(station);
                }
            }
        }
        out
    }

    /// Resolve a radio request. The voice layer passes one of:
    /// `personal`, `discovery`, `artist:<name>`, `song:<name>`, `songid:<id>`,
    /// `genre:<name>`, `station:<name>`, `auto:<name>`.
    pub async fn radio(&self, query: &str) -> Result<Selection> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.personal_radio_selection().await;
        }
        let (kind, value) = match trimmed.split_once(':') {
            Some((kind, value)) => (kind, value.trim()),
            None if matches!(trimmed, "personal" | "discovery") => (trimmed, ""),
            None => ("auto", trimmed),
        };
        match kind {
            "personal" => self.personal_radio_selection().await,
            "discovery" => {
                let station = self.discovery_station().await?;
                self.radio_selection(station, "radio_discovery").await
            }
            "songid" => {
                ensure!(
                    !value.is_empty() && value.chars().all(|c| c.is_ascii_digit()),
                    "Некорректная песня."
                );
                self.radio_selection(
                    Station {
                        id: format!("ra.{value}"),
                        name: "похожие песни".into(),
                        live: false,
                    },
                    "radio_song",
                )
                .await
            }
            "artist" => {
                let (id, name) = self.artist_named(value).await?;
                self.radio_selection(
                    Station {
                        id: format!("ra.{id}"),
                        name: format!("радио {name}"),
                        live: false,
                    },
                    "radio_artist",
                )
                .await
            }
            "song" => {
                let track = self.song_named(value).await?;
                self.radio_selection(
                    Station {
                        id: format!("ra.{}", track.id),
                        name: format!("похожие на {}", track.title),
                        live: false,
                    },
                    "radio_song",
                )
                .await
            }
            "genre" => {
                let stations = self.stations(value).await.unwrap_or_default();
                if let Some(station) = best_station(value, &stations) {
                    return self.radio_selection(station, "radio_genre").await;
                }
                // No station for this genre: the genre chart is still radio-like.
                self.charts(&format!("genre:{value}")).await
            }
            "station" => {
                // The account knows its own stations (Discovery, personalized
                // "Energy"); the catalog search is only a fallback.
                let mut stations = self.account_stations().await;
                for station in self.stations(value).await? {
                    if !stations.iter().any(|known| known.id == station.id) {
                        stations.push(station);
                    }
                }
                let best = best_station(value, &stations);
                let best_score = best
                    .as_ref()
                    .map(|station| station_score(value, &station.name))
                    .unwrap_or(i64::MIN);
                let live_score = stations
                    .iter()
                    .filter(|station| station.live)
                    .map(|station| name_score(value, &station.name))
                    .max()
                    .unwrap_or(i64::MIN);
                if live_score >= 400 && live_score > best_score {
                    bail!("Прямой эфир Apple Music пока не поддерживается.");
                }
                if let Some(station) = best.filter(|_| best_score >= 300) {
                    return self.radio_selection(station, "radio_station").await;
                }
                bail!("Не нашла станцию «{value}».")
            }
            "auto" | _ => {
                let stations = self.stations(value).await?;
                if let Some(station) = best_station(value, &stations) {
                    if station_score(value, &station.name) >= 400 {
                        return self.radio_selection(station, "radio_station").await;
                    }
                }
                // One combined search: an artist seed or a song seed.
                let data = self.search(value, "songs,artists").await?;
                if let Some(item) = best_in(&data["results"], "artists", value) {
                    let name = item["attributes"]["name"].as_str().unwrap_or("");
                    let id = item["id"].as_str().unwrap_or_default();
                    if name_score(value, name) >= 400
                        && id.chars().all(|c| c.is_ascii_digit())
                    {
                        return self
                            .radio_selection(
                                Station {
                                    id: format!("ra.{id}"),
                                    name: format!("радио {name}"),
                                    live: false,
                                },
                                "radio_artist",
                            )
                            .await;
                    }
                }
                let tracks = data["results"]["songs"]["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Track::parse)
                    .collect::<Vec<_>>();
                let track = best_track(value, &tracks)
                    .ok_or_else(|| anyhow!("Не нашла «{value}»."))?;
                self.radio_selection(
                    Station {
                        id: format!("ra.{}", track.id),
                        name: format!("похожие на {}", track.title),
                        live: false,
                    },
                    "radio_song",
                )
                .await
            }
        }
    }
    async fn radio_selection(&self, station: Station, source: &str) -> Result<Selection> {
        ensure!(!station.live, "Прямой эфир Apple Music пока не поддерживается.");
        let tracks = self.station_tracks(&station.id, 10).await?;
        ensure!(!tracks.is_empty(), "Станция пока не отдаёт треки.");
        Ok(Selection::radio(station, tracks, source))
    }
    async fn personal_radio_selection(&self) -> Result<Selection> {
        let station = self.personal_station().await?;
        self.radio_selection(station, "radio_personal").await
    }
    async fn artist_named(&self, query: &str) -> Result<(String, String)> {
        let data = self.search(query, "artists").await?;
        let item = best_in(&data["results"], "artists", query)
            .ok_or_else(|| anyhow!("Не нашла исполнителя «{query}»."))?;
        let id = item["id"]
            .as_str()
            .filter(|id| id.chars().all(|c| c.is_ascii_digit()))
            .context("Некорректный исполнитель.")?;
        Ok((
            id.into(),
            item["attributes"]["name"]
                .as_str()
                .unwrap_or(query)
                .to_string(),
        ))
    }
    async fn song_named(&self, query: &str) -> Result<Track> {
        let data = self.search(query, "songs").await?;
        let tracks = data["results"]["songs"]["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Track::parse)
            .collect::<Vec<_>>();
        best_track(query, &tracks).ok_or_else(|| anyhow!("Не нашла песню «{query}»."))
    }

    /// Apple's storefront chart, optionally narrowed to a genre.
    pub async fn charts(&self, query: &str) -> Result<Selection> {
        let query = query.trim();
        let kind = match query {
            "albums" => "albums",
            "playlists" => "playlists",
            _ => "songs",
        };
        let genre = query
            .strip_prefix("genre:")
            .map(str::trim)
            .filter(|name| !name.is_empty());
        if kind != "songs" {
            let data = self.chart_data(kind, None).await?;
            let item = data.first().ok_or_else(|| anyhow!("Чарт пуст."))?;
            let id = item["id"].as_str().context("Некорректный чарт.")?;
            ensure!(valid_catalog_id(id), "Некорректный чарт.");
            let name = item["attributes"]["name"].as_str().unwrap_or("чарт");
            let tracks = self
                .tracks(
                    format!("catalog/{}/{kind}/{id}/tracks", self.storefront),
                    vec![("limit", "100")],
                )
                .await?;
            ensure!(!tracks.is_empty(), "Чарт пуст.");
            return Ok(Selection::tracks(tracks, "charts", Some(name.into())));
        }
        let (genre_id, display) = match genre {
            Some(name) => {
                let canonical = genre_alias(name).map(|(c, _, _)| c).unwrap_or(name);
                let display = genre_alias(name).map(|(_, _, genitive)| genitive);
                (self.genre_id(canonical).await?, display)
            }
            None => (None, None),
        };
        let tracks = self.chart_songs(genre_id.as_deref()).await?;
        ensure!(!tracks.is_empty(), "Чарт пуст.");
        let name = match display {
            Some(display) => format!("чарт {display}"),
            None => "чарты".into(),
        };
        Ok(Selection::tracks(tracks, "charts", Some(name)))
    }
    async fn chart_data(&self, kind: &str, genre: Option<&str>) -> Result<Vec<Value>> {
        let params: Vec<(&str, &str)> = match genre {
            Some(id) => vec![("types", kind), ("limit", "25"), ("genre", id)],
            None => vec![("types", kind), ("limit", "25")],
        };
        let data = self
            .api(
                &format!("catalog/{}/charts", self.storefront),
                Method::GET,
                &params,
            )
            .await?;
        // `results.<type>` is an array of chart groups ("most-played" and
        // friends), each with its own `data`; a genre filter keeps the same
        // shape. Flatten them all into one list.
        let mut items = vec![];
        for group in data["results"][kind].as_array().into_iter().flatten() {
            for item in group["data"].as_array().into_iter().flatten() {
                items.push(item.clone());
            }
        }
        Ok(items)
    }
    async fn chart_songs(&self, genre: Option<&str>) -> Result<Vec<Track>> {
        Ok(self
            .chart_data("songs", genre)
            .await?
            .iter()
            .filter_map(Track::parse)
            .collect())
    }

    /// Top songs of a genre. Unknown genres fall back to a matching playlist,
    /// which keeps words like «шансон» useful.
    pub async fn genre(&self, query: &str) -> Result<Selection> {
        let query = query.trim();
        let Some((canonical, display, _)) = genre_alias(query) else {
            return self.playlist(query).await;
        };
        if let Some(id) = self.genre_id(canonical).await? {
            let tracks = self.chart_songs(Some(&id)).await?;
            if !tracks.is_empty() {
                return Ok(Selection::tracks(
                    tracks,
                    "genre",
                    Some(display.to_string()),
                ));
            }
        }
        match self.playlist(query).await {
            Ok(selection) if !selection.tracks.is_empty() => Ok(selection),
            _ => bail!("Не нашла жанр «{query}» в Apple Music."),
        }
    }
    async fn genre_list(&self) -> Result<Vec<(String, String)>> {
        if let Some(cached) = self.genres.lock().await.clone() {
            return Ok(cached);
        }
        let data = self
            .api(
                &format!("catalog/{}/genres", self.storefront),
                Method::GET,
                &[("limit", "100")],
            )
            .await?;
        let list: Vec<(String, String)> = data["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|genre| {
                Some((
                    genre["id"].as_str()?.to_string(),
                    genre["attributes"]["name"].as_str()?.to_string(),
                ))
            })
            .collect();
        *self.genres.lock().await = Some(list.clone());
        Ok(list)
    }
    async fn genre_id(&self, canonical: &str) -> Result<Option<String>> {
        let target = normalize(canonical);
        Ok(self
            .genre_list()
            .await?
            .into_iter()
            .find(|(_, name)| normalize(name) == target)
            .map(|(id, _)| id))
    }

    /// "Для тебя": Apple's Made for You playlists, mixed round-robin. Falls
    /// back to the personal station when the account has no mixes.
    pub async fn for_you(&self) -> Result<Selection> {
        let data = self
            .api("me/recommendations", Method::GET, &[("limit", "20")])
            .await?;
        let mut playlists = vec![];
        for group in data["data"].as_array().into_iter().flatten() {
            let title = normalize(
                group["attributes"]["title"]["stringForDisplay"]
                    .as_str()
                    .unwrap_or(""),
            );
            if !(title.contains("made for you") || title.contains("для тебя")) {
                continue;
            }
            for item in group["relationships"]["contents"]["data"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if item["type"] == "playlists" {
                    if let Some(id) = item["id"].as_str().filter(|id| valid_catalog_id(id)) {
                        playlists.push(id.to_string());
                    }
                }
            }
        }
        let mut collected = vec![];
        for id in playlists.iter().take(4) {
            let tracks = self
                .tracks(
                    format!("catalog/{}/playlists/{id}/tracks", self.storefront),
                    vec![("limit", "50")],
                )
                .await?;
            if !tracks.is_empty() {
                collected.push(tracks);
            }
        }
        let tracks = interleave(collected, 150);
        if !tracks.is_empty() {
            return Ok(Selection::tracks(
                tracks,
                "for_you",
                Some("музыку для тебя".into()),
            ));
        }
        let station = self.personal_station().await?;
        self.radio_selection(station, "for_you").await
    }

    /// The last album, playlist or station from the listening history.
    pub async fn recent(&self) -> Result<Selection> {
        let data = self
            .api("me/recent/played", Method::GET, &[("limit", "10")])
            .await?;
        for item in data["data"].as_array().into_iter().flatten() {
            let kind = item["type"].as_str().unwrap_or("");
            let id = item["id"].as_str().unwrap_or("");
            if !valid_catalog_id(id) {
                continue;
            }
            let name = item["attributes"]["name"].as_str().unwrap_or("").to_string();
            let tracks = match kind {
                "albums" => {
                    self.tracks(
                        format!("catalog/{}/albums/{id}/tracks", self.storefront),
                        vec![("limit", "100")],
                    )
                    .await
                    .unwrap_or_default()
                }
                "playlists" if id.starts_with("pl.") => {
                    self.tracks(
                        format!("catalog/{}/playlists/{id}/tracks", self.storefront),
                        vec![("limit", "100")],
                    )
                    .await
                    .unwrap_or_default()
                }
                "playlists" if id.starts_with("p.") => {
                    self.tracks(
                        format!("me/library/playlists/{id}/tracks"),
                        vec![("limit", "100")],
                    )
                    .await
                    .unwrap_or_default()
                }
                "stations" if valid_station_id(id) => {
                    if let Ok(tracks) = self.station_tracks(id, 10).await {
                        if !tracks.is_empty() {
                            return Ok(Selection::radio(
                                Station {
                                    id: id.into(),
                                    name: name.clone(),
                                    live: false,
                                },
                                tracks,
                                "recent",
                            ));
                        }
                    }
                    vec![]
                }
                "songs" => Track::parse(item).into_iter().collect(),
                _ => vec![],
            };
            if !tracks.is_empty() {
                return Ok(Selection::tracks(
                    tracks,
                    "recent",
                    Some(if name.is_empty() {
                        "недавно прослушанное".into()
                    } else {
                        name
                    }),
                ));
            }
        }
        bail!("Apple Music пока не отдала недавно прослушанное.")
    }

    /// A user playlist by name; the catalog is the fallback.
    pub async fn playlist(&self, query: &str) -> Result<Selection> {
        if let Ok(lists) = self.library_playlists_raw().await {
            let mut chosen: Option<(i64, &str, &str)> = None;
            for (id, name) in &lists {
                let score = name_score(query, name);
                if chosen.is_none_or(|(best, _, _)| score > best) {
                    chosen = Some((score, id, name));
                }
            }
            if let Some((score, id, name)) = chosen {
                if score >= 400 {
                    let tracks = self
                        .tracks(
                            format!("me/library/playlists/{id}/tracks"),
                            vec![("limit", "100")],
                        )
                        .await?;
                    if !tracks.is_empty() {
                        return Ok(Selection::tracks(
                            tracks,
                            "library_playlist",
                            Some(name.to_string()),
                        ));
                    }
                }
            }
        }
        self.catalog_playlist(query).await
    }
    async fn catalog_playlist(&self, query: &str) -> Result<Selection> {
        let data = self.search(query, "playlists").await?;
        let item = best_in(&data["results"], "playlists", query)
            .ok_or_else(|| anyhow!("Не нашла плейлист «{query}»."))?;
        let id = item["id"].as_str().context("Некорректный плейлист.")?;
        ensure!(valid_catalog_id(id), "Некорректный плейлист.");
        let name = item["attributes"]["name"]
            .as_str()
            .unwrap_or("плейлист")
            .to_string();
        let tracks = self
            .tracks(
                format!("catalog/{}/playlists/{id}/tracks", self.storefront),
                vec![("limit", "100")],
            )
            .await?;
        ensure!(!tracks.is_empty(), "Плейлист пуст.");
        Ok(Selection::tracks(tracks, "playlist", Some(name)))
    }
    async fn library_playlists_raw(&self) -> Result<Vec<(String, String)>> {
        let data = self
            .api("me/library/playlists", Method::GET, &[("limit", "100")])
            .await?;
        Ok(data["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|playlist| {
                if playlist["type"] != "library-playlists" {
                    return None;
                }
                Some((
                    playlist["id"].as_str()?.to_string(),
                    playlist["attributes"]["name"].as_str()?.to_string(),
                ))
            })
            .collect())
    }
    pub async fn library_playlist(&self, query: &str) -> Result<Selection> {
        if let Ok(lists) = self.library_playlists_raw().await {
            let mut chosen: Option<(i64, &str, &str)> = None;
            for (id, name) in &lists {
                let score = name_score(query, name);
                if chosen.is_none_or(|(best, _, _)| score > best) {
                    chosen = Some((score, id, name));
                }
            }
            if let Some((score, id, name)) = chosen {
                if score >= 300 {
                    let tracks = self
                        .tracks(
                            format!("me/library/playlists/{id}/tracks"),
                            vec![("limit", "100")],
                        )
                        .await?;
                    ensure!(!tracks.is_empty(), "В вашем плейлисте нет песен.");
                    return Ok(Selection::tracks(
                        tracks,
                        "library_playlist",
                        Some(name.to_string()),
                    ));
                }
            }
        }
        bail!("Не нашла ваш плейлист «{query}».")
    }
    pub async fn library_playlists(&self) -> Result<Selection> {
        let lists = self.library_playlists_raw().await?;
        ensure!(!lists.is_empty(), "В медиатеке нет плейлистов.");
        let mut collected = vec![];
        let mut total = 0;
        for (id, _) in lists.iter().take(25) {
            let tracks = self
                .tracks(
                    format!("me/library/playlists/{id}/tracks"),
                    vec![("limit", "100")],
                )
                .await?;
            total += tracks.len();
            if !tracks.is_empty() {
                collected.push(tracks);
            }
            if total >= 200 {
                break;
            }
        }
        let tracks = interleave(collected, 200);
        ensure!(!tracks.is_empty(), "В плейлистах медиатеки нет песен.");
        Ok(Selection::tracks(
            tracks,
            "library_playlists",
            Some("мои плейлисты".into()),
        ))
    }
    pub async fn library_albums(&self) -> Result<Selection> {
        let data = self
            .api("me/library/albums", Method::GET, &[("limit", "20")])
            .await?;
        let ids: Vec<String> = data["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|album| album["id"].as_str().map(str::to_string))
            .collect();
        ensure!(!ids.is_empty(), "В медиатеке нет альбомов.");
        let mut collected = vec![];
        let mut total = 0;
        for id in ids.iter().take(12) {
            if !valid_catalog_id(id) {
                continue;
            }
            let tracks = self
                .tracks(
                    format!("me/library/albums/{id}/tracks"),
                    vec![("limit", "100")],
                )
                .await?;
            total += tracks.len();
            if !tracks.is_empty() {
                collected.push(tracks);
            }
            if total >= 150 {
                break;
            }
        }
        let tracks = interleave(collected, 200);
        ensure!(!tracks.is_empty(), "В альбомах медиатеки нет песен.");
        Ok(Selection::tracks(
            tracks,
            "library_albums",
            Some("мои альбомы".into()),
        ))
    }
    pub async fn library_artists(&self) -> Result<Selection> {
        let data = self
            .api("me/library/artists", Method::GET, &[("limit", "20")])
            .await?;
        let names: Vec<String> = data["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|artist| artist["attributes"]["name"].as_str().map(str::to_string))
            .collect();
        ensure!(!names.is_empty(), "В медиатеке нет исполнителей.");
        let mut collected = vec![];
        for name in names.iter().take(5) {
            let found = self.search(name, "artists").await?;
            let Some(item) = best_in(&found["results"], "artists", name) else {
                continue;
            };
            let Some(id) = item["id"]
                .as_str()
                .filter(|id| id.chars().all(|c| c.is_ascii_digit()))
            else {
                continue;
            };
            let tracks = self
                .tracks(
                    format!(
                        "catalog/{}/artists/{id}/view/top-songs",
                        self.storefront
                    ),
                    vec![("limit", "10")],
                )
                .await?;
            if !tracks.is_empty() {
                collected.push(tracks);
            }
        }
        let tracks = interleave(collected, 100);
        ensure!(!tracks.is_empty(), "Не нашла песни ваших исполнителей.");
        Ok(Selection::tracks(
            tracks,
            "library_artists",
            Some("моих исполнителей".into()),
        ))
    }
    pub async fn artist_albums(&self, query: &str) -> Result<Selection> {
        let (id, name) = self.artist_named(query).await?;
        let data = self
            .api(
                &format!("catalog/{}/artists/{id}/albums", self.storefront),
                Method::GET,
                &[("limit", "20")],
            )
            .await?;
        let albums = data["data"].as_array().cloned().unwrap_or_default();
        ensure!(!albums.is_empty(), "У этого исполнителя нет альбомов.");
        let mut collected = vec![];
        let mut total = 0;
        for album in albums.iter().take(10) {
            let Some(album_id) = album["id"]
                .as_str()
                .filter(|id| id.chars().all(|c| c.is_ascii_digit()))
            else {
                continue;
            };
            let tracks = self
                .tracks(
                    format!("catalog/{}/albums/{album_id}/tracks", self.storefront),
                    vec![("limit", "100")],
                )
                .await?;
            total += tracks.len();
            if !tracks.is_empty() {
                collected.push(tracks);
            }
            if total >= 150 {
                break;
            }
        }
        let tracks = interleave(collected, 200);
        ensure!(!tracks.is_empty(), "Не нашла песни этого исполнителя.");
        Ok(Selection::tracks(
            tracks,
            "artist_albums",
            Some(format!("все песни {name}")),
        ))
    }

    fn playback(&self, url: &str) -> reqwest::RequestBuilder {
        self.http
            .post(url)
            .bearer_auth(&self.config.apple_app_token)
            .header("media-user-token", &self.config.apple_user_token)
            .header("origin", "https://music.apple.com")
            .header("referer", "https://music.apple.com/")
            .header("user-agent", "Mozilla/5.0")
    }
    async fn asset(&self, id: &str) -> Result<(String, Vec<u8>)> {
        let data: Value = response(
            self.playback("https://play.music.apple.com/WebObjects/MZPlay.woa/wa/webPlayback")
                .json(&json!({"salableAdamId":id}))
                .send()
                .await,
        )
        .await?
        .json()
        .await?;
        ensure!(
            data.get("failureType").is_none(),
            "Apple Music не разрешил воспроизведение."
        );
        let meta = &data["songList"][0];
        let asset = meta["assets"]
            .as_array()
            .and_then(|v| v.iter().find(|x| x["flavor"] == "28:ctrp256"))
            .context("No supported AAC asset")?;
        let mut url = reqwest::Url::parse(asset["URL"].as_str().context("Missing asset URL")?)?;
        let re = regex::Regex::new(r#"#EXT-X-KEY:.*?URI="([^"]+)""#)?;
        let mut uri = None;
        for _ in 0..4 {
            let text = response(self.http.get(url.clone()).send().await)
                .await?
                .text()
                .await?;
            if let Some(m) = re.captures(&text) {
                uri = Some(m[1].to_string());
            }
            let next = text
                .lines()
                .map(str::trim)
                .find(|s| !s.is_empty() && !s.starts_with('#'))
                .context("Empty playlist")?;
            url = url.join(next)?;
            if uri.is_some() {
                break;
            }
        }
        let uri = uri.context("No protection header")?;
        let key_id = B64.decode(uri.split_once(',').context("Invalid protection header")?.1)?;
        let key_pem = tokio::fs::read_to_string(self.private.join("private_key.pem")).await?;
        let key = RsaPrivateKey::from_pkcs1_pem(&key_pem)
            .or_else(|_| RsaPrivateKey::from_pkcs8_pem(&key_pem))
            .context("Invalid authorized client key")?;
        let device = Device::new(
            DeviceType::ANDROID,
            SecurityLevel::L3,
            key,
            &tokio::fs::read(self.private.join("client_id.bin")).await?,
        )
        .map_err(|_| anyhow!("Invalid authorized client profile"))?;
        let mut init = vec![8, 1, 18];
        put_len(&mut init, key_id.len());
        init.extend_from_slice(&key_id);
        let mut pssh_box = ((32 + init.len()) as u32).to_be_bytes().to_vec();
        pssh_box.extend(b"pssh");
        pssh_box.extend([0u8; 4]);
        pssh_box.extend([
            0xed, 0xef, 0x8b, 0xa9, 0x79, 0xd6, 0x4a, 0xce, 0xa3, 0xc8, 0x27, 0xdc, 0xd5, 0x1d,
            0x21, 0xed,
        ]);
        pssh_box.extend((init.len() as u32).to_be_bytes());
        pssh_box.extend(init);
        let pssh = Pssh::from_bytes(&pssh_box).map_err(|_| anyhow!("Invalid PSSH"))?;
        let request = Cdm::new(device)
            .open()
            .get_license_request(pssh, LicenseType::STREAMING)
            .map_err(|_| anyhow!("License request failed"))?;
        let challenge = B64.encode(
            request
                .challenge()
                .map_err(|_| anyhow!("License challenge failed"))?,
        );
        let license_url = meta["hls-key-server-url"]
            .as_str()
            .context("Missing license URL")?;
        ensure!(
            reqwest::Url::parse(license_url)?.scheme() == "https",
            "Invalid license URL"
        );
        let license:Value=response(self.playback(license_url).json(&json!({"challenge":challenge,"key-system":"com.widevine.alpha","uri":uri,"adamId":id,"isLibrary":false,"user-initiated":true})).send().await).await?.json().await?;
        let encoded = license["license"]
            .as_str()
            .context("Apple Music не выдал лицензию подписки.")?;
        let keys = request
            .get_keys(&B64.decode(encoded)?)
            .map_err(|_| anyhow!("License validation failed"))?;
        let key = keys
            .content_key(&key_id)
            .or_else(|_| keys.first_of_type(widevine::KeyType::CONTENT))
            .map_err(|_| anyhow!("No licensed content key"))?
            .key
            .clone();
        Ok((url.to_string(), key))
    }
    pub async fn prepare(&self, t: &Track) -> Result<PathBuf> {
        ensure!(
            !t.id.is_empty() && t.id.bytes().all(|x| x.is_ascii_digit()),
            "Invalid track ID"
        );
        let _lock = self.prepare_gate.lock().await;
        let destination = self.cache.join(format!("{}.m4a", t.id));
        if tokio::fs::metadata(&destination)
            .await
            .map(|x| x.len() > 1000)
            .unwrap_or(false)
        {
            return Ok(destination);
        }
        let (url, key) = self.asset(&t.id).await?;
        let input = self.cache.join(format!("{}.download", t.id));
        let output = self.cache.join(format!("{}.part.m4a", t.id));
        let _temporary = TemporaryAudio {
            input: input.clone(),
            output: output.clone(),
        };
        let result: Result<()> = async {
            let r = response(self.http.get(&url).send().await).await?;
            let mut stream = r.bytes_stream();
            let mut file = tokio::fs::File::create(&input).await?;
            let mut size = 0u64;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| anyhow!(e.without_url()))?;
                size += chunk.len() as u64;
                ensure!(
                    size <= self.config.max_download_bytes,
                    "Аудиофайл слишком большой."
                );
                file.write_all(&chunk).await?;
            }
            file.flush().await?;
            drop(file);
            let mut command = tokio::process::Command::new(&self.config.ffmpeg);
            command
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-decryption_key",
                    &hex::encode(key),
                    "-i",
                ])
                .arg(&input)
                .args(["-vn", "-c:a", "copy", "-movflags", "+faststart"])
                .arg(&output)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            let result = tokio::time::timeout(Duration::from_secs(60), command.output()).await??;
            ensure!(
                result.status.success(),
                "Не удалось подготовить AAC: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            );
            tokio::fs::rename(&output, &destination).await?;
            Ok(())
        }
        .await;
        let _ = tokio::fs::remove_file(input).await;
        let _ = tokio::fs::remove_file(output).await;
        result?;
        Ok(destination)
    }
    pub async fn trim(&self, keep: &[String]) -> Result<()> {
        let Ok(_lock) = self.prepare_gate.try_lock() else {
            return Ok(());
        };
        let mut entries = tokio::fs::read_dir(&self.cache).await?;
        while let Some(entry) = entries.next_entry().await? {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some("m4a")
                && p.file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit()))
                && !keep
                    .iter()
                    .any(|id| p.file_stem().and_then(|s| s.to_str()) == Some(id))
            {
                let _ = tokio::fs::remove_file(p).await;
            }
        }
        Ok(())
    }
}
fn put_len(out: &mut Vec<u8>, mut n: usize) {
    while n >= 128 {
        out.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
/// Apple ranks popular collaborations above the requested song, so a spoken
/// "dua lipa go easy" returns "Sweetest Pie" first. Score names against the
/// request and follow the title the user actually asked for.
const EXACT: i64 = 1000;
fn name_score(query: &str, name: &str) -> i64 {
    let q = normalize(query);
    let n = normalize(name);
    if n.is_empty() || q.is_empty() {
        return 0;
    }
    if n == q {
        return EXACT;
    }
    if n.len() >= 3 && q.contains(&n) {
        return 500 + n.len() as i64;
    }
    if q.len() >= 3 && n.contains(&q) {
        return 400;
    }
    let words = q.split_whitespace().collect::<Vec<_>>();
    n.split_whitespace()
        .filter(|word| word.len() > 2 && words.contains(word))
        .count() as i64
        * 50
}
fn smart_track(query: &str, songs: &[Value]) -> Option<Track> {
    let wanted = normalize(query);
    songs
        .iter()
        .take(12)
        .find(|item| {
            normalize(item["attributes"]["name"].as_str().unwrap_or("")) == wanted
                && item["attributes"]["isAppleDigitalMaster"].as_bool() == Some(true)
        })
        .and_then(Track::parse)
}

/// Pick a recording for a lyric search.
///
/// Apple ranks by lyric relevance, but a cover whose *title* repeats the line
/// can outrank the original. Within the first results prefer an Apple Digital
/// Master, the earliest release and an artist that appears more than once, while
/// keeping Apple's ordering as the main signal. An unrelated old song far down
/// the list cannot win because each position costs points.
fn lyrics_track(songs: &[Value]) -> Option<Track> {
    let candidates = songs
        .iter()
        .enumerate()
        .take(12)
        .filter(|(_, item)| item["attributes"]["hasLyrics"].as_bool() != Some(false))
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return songs.first().and_then(Track::parse);
    }
    let oldest = candidates
        .iter()
        .filter_map(|(_, item)| item["attributes"]["releaseDate"].as_str())
        .min();
    let mut artists: HashMap<String, i64> = HashMap::new();
    for (_, item) in &candidates {
        if let Some(artist) = item["attributes"]["artistName"].as_str() {
            *artists.entry(artist.to_lowercase()).or_default() += 1;
        }
    }
    let best = candidates.iter().max_by_key(|(index, item)| {
        let attributes = &item["attributes"];
        let mut score = 300 - (*index as i64) * 15;
        if attributes["isAppleDigitalMaster"].as_bool() == Some(true) {
            score += 40;
        }
        if attributes["hasLyrics"].as_bool() == Some(true) {
            score += 10;
        }
        let artist = attributes["artistName"]
            .as_str()
            .unwrap_or("")
            .to_lowercase();
        score += artists.get(&artist).copied().unwrap_or(0) * 5;
        if let (Some(date), Some(oldest)) =
            (attributes["releaseDate"].as_str(), oldest)
        {
            if date == oldest {
                score += 20;
            }
        }
        let title = attributes["name"].as_str().unwrap_or("");
        score -= title.split_whitespace().count() as i64 * 3;
        score
    })?;
    Track::parse(best.1)
}

pub fn best_track(query: &str, tracks: &[Track]) -> Option<Track> {
    let normalized = normalize(query);
    let words = normalized.split_whitespace().collect::<Vec<_>>();
    tracks
        .iter()
        .enumerate()
        .max_by_key(|(index, track)| {
            let artist_hits = normalize(&track.artist)
                .split_whitespace()
                .filter(|word| word.len() > 2 && words.iter().any(|w| w == word))
                .count() as i64;
            (
                name_score(query, &track.title) + artist_hits * 10,
                // Earlier results win ties, keeping Apple's own ordering.
                std::cmp::Reverse(*index),
            )
        })
        .map(|(_, track)| track.clone())
}
pub fn normalize(s: &str) -> String {
    s.to_lowercase()
        .replace('ё', "е")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn valid_catalog_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}
/// Pick the best matching resource of one type from a search response.
fn best_in<'a>(results: &'a Value, resource: &str, query: &str) -> Option<&'a Value> {
    let items = results[resource]["data"].as_array()?;
    items
        .iter()
        .enumerate()
        .max_by_key(|(index, item)| {
            (
                name_score(query, item["attributes"]["name"].as_str().unwrap_or("")),
                std::cmp::Reverse(*index),
            )
        })
        .map(|(_, item)| item)
}
fn best_index(query: &str, results: &Value, resource: &str) -> Option<usize> {
    let items = results[resource]["data"].as_array()?;
    items
        .iter()
        .enumerate()
        .max_by_key(|(index, item)| {
            (
                name_score(query, item["attributes"]["name"].as_str().unwrap_or("")),
                std::cmp::Reverse(*index),
            )
        })
        .map(|(index, _)| index)
}
/// Stations are named "Rock Station", "Rock y Alternativo Station" and so on.
/// Prefer the plain "<query> Station" and push language variants down.
fn station_score(query: &str, name: &str) -> i64 {
    let q = normalize(query);
    let n = normalize(name);
    let mut score = name_score(query, name);
    if n == format!("{q} station") {
        score += 200;
    } else if n.starts_with(&q) && n.ends_with("station") {
        score += 100;
    }
    for noise in [
        "spanish",
        "turkish",
        "hindi",
        "arabic",
        "alternativo",
        "j rock",
        "k rock",
        "brasil",
        "mexico",
        "latin",
    ] {
        if n.contains(noise) {
            score -= 300;
        }
    }
    score
}
fn best_station(query: &str, stations: &[Station]) -> Option<Station> {
    stations
        .iter()
        .filter(|station| !station.live)
        .enumerate()
        .max_by_key(|(index, station)| (station_score(query, &station.name), std::cmp::Reverse(*index)))
        .map(|(_, station)| station.clone())
}
fn collect_stations(value: &Value, out: &mut Vec<Station>) {
    let mut push = |item: &Value| {
        if item["type"] != "stations" {
            return;
        }
        let Some(station) = Station::parse(item) else {
            return;
        };
        if !out.iter().any(|old| old.id == station.id) {
            out.push(station);
        }
    };
    for item in value["data"].as_array().into_iter().flatten() {
        push(item);
        for nested in item["relationships"]["contents"]["data"]
            .as_array()
            .into_iter()
            .flatten()
        {
            push(nested);
        }
    }
}
/// Round-robin several lists, dropping duplicates and capping the result.
fn interleave(mut lists: Vec<Vec<Track>>, limit: usize) -> Vec<Track> {
    let mut out = vec![];
    let mut seen = HashSet::new();
    let mut index = 0;
    loop {
        let mut advanced = false;
        for list in &mut lists {
            if let Some(track) = list.get(index) {
                advanced = true;
                if seen.insert(track.id.clone()) {
                    out.push(track.clone());
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
        if !advanced {
            return out;
        }
        index += 1;
    }
}
/// Russian and English names of Apple Music genres: the catalog name, what a
/// station announces ("Включаю рок") and the genitive for charts ("чарт рока").
pub fn genre_alias(query: &str) -> Option<(&'static str, &'static str, &'static str)> {
    const GENRES: &[(&[&str], &str, &str, &str)] = &[
        (
            &["рок", "року", "рока", "rock", "рок н ролл", "rock n roll"],
            "Rock",
            "рок",
            "рока",
        ),
        (
            &["поп", "попа", "попу", "попса", "попсу", "попсятина", "pop"],
            "Pop",
            "поп",
            "попа",
        ),
        (
            &["джаз", "джаза", "джазу", "jazz"],
            "Jazz",
            "джаз",
            "джаза",
        ),
        (
            &[
                "классика",
                "классику",
                "классики",
                "классическая",
                "классическую",
                "классической",
                "классическая музыка",
                "классическую музыку",
                "классической музыки",
                "classical",
            ],
            "Classical",
            "классика",
            "классики",
        ),
        (
            &[
                "хип хоп",
                "хип хопа",
                "хипхоп",
                "рэп",
                "рэпа",
                "рэпу",
                "рэпчик",
                "рэпчина",
                "рэпчину",
                "реп",
                "hip hop",
                "rap",
            ],
            "Hip-Hop/Rap",
            "хип-хоп",
            "хип-хопа",
        ),
        (
            &[
                "электроника",
                "электронику",
                "электроники",
                "электронная музыка",
                "электронную музыку",
                "электронной музыки",
                "электронная",
                "электронную",
                "электронной",
                "электронщина",
                "электронщину",
                "электро",
                "electronic",
                "edm",
            ],
            "Electronic",
            "электроника",
            "электроники",
        ),
        (
            &[
                "танцевальная музыка",
                "танцевальную музыку",
                "танцевальной музыки",
                "танцевальная",
                "танцевальную",
                "танцевальной",
                "клубная музыка",
                "клубную музыку",
                "клубная",
                "клубную",
                "клубной",
                "клубняк",
                "данс",
                "dance",
            ],
            "Dance",
            "танцевальная музыка",
            "танцевальной музыки",
        ),
        (
            &[
                "r b",
                "r&b",
                "ритм н блюз",
                "ритм-н-блюз",
                "соул",
                "соула",
                "soul",
            ],
            "R&B/Soul",
            "соул",
            "соула",
        ),
        (
            &[
                "метал",
                "металл",
                "метала",
                "металла",
                "тяжелая музыка",
                "тяжелую музыку",
                "тяжелой музыки",
                "тяжелая",
                "тяжелую",
                "тяжелое",
                "тяжмет",
                "тяжеляк",
                "потяжелее",
                "пожестче",
                "metal",
            ],
            "Metal",
            "метал",
            "метала",
        ),
        (&["кантри", "country"], "Country", "кантри", "кантри"),
        (
            &["блюз", "блюза", "blues"],
            "Blues",
            "блюз",
            "блюза",
        ),
        (&["регги", "reggae"], "Reggae", "регги", "регги"),
        (
            &["латина", "латину", "латины", "латино", "latin"],
            "Latin",
            "латина",
            "латины",
        ),
        (
            &["k pop", "kpop", "кей поп", "кпоп", "к поп", "k-pop"],
            "K-Pop",
            "k-pop",
            "k-pop",
        ),
        (
            &[
                "саундтрек",
                "саундтреки",
                "саундтреков",
                "soundtrack",
                "музыка из фильмов",
                "музыку из фильмов",
                "музыки из фильмов",
                "музыка из игр",
                "музыку из игр",
            ],
            "Soundtrack",
            "саундтреки",
            "саундтреков",
        ),
        (
            &[
                "христианская музыка",
                "христианскую музыку",
                "christian",
                "госпел",
            ],
            "Christian",
            "христианская музыка",
            "христианской музыки",
        ),
        (
            &[
                "детская музыка",
                "детскую музыку",
                "детская",
                "для детей",
                "children",
            ],
            "Children’s Music",
            "детская музыка",
            "детской музыки",
        ),
        (
            &[
                "новогодняя музыка",
                "новогоднюю музыку",
                "новогодние песни",
                "рождественская музыка",
                "christmas",
            ],
            "Christmas",
            "новогодняя музыка",
            "новогодней музыки",
        ),
        (
            &[
                "авторская песня",
                "авторскую песню",
                "авторская музыка",
                "singer songwriter",
                "singer-songwriter",
            ],
            "Singer/Songwriter",
            "авторская песня",
            "авторской песни",
        ),
        (
            &[
                "мировая музыка",
                "мировую музыку",
                "world",
                "worldwide",
                "этно",
                "этническая музыка",
            ],
            "Worldwide",
            "мировая музыка",
            "мировой музыки",
        ),
        (
            &[
                "альтернатива",
                "альтернативу",
                "альтернативы",
                "alternative",
                "инди",
                "indie",
            ],
            "Alternative",
            "альтернатива",
            "альтернативы",
        ),
    ];
    let find = |query: &str| -> Option<(&'static str, &'static str, &'static str)> {
        GENRES
            .iter()
            .find(|(aliases, _, _, _)| aliases.iter().any(|alias| normalize(alias) == query))
            .map(|(_, canonical, display, genitive)| (*canonical, *display, *genitive))
    };
    let query = normalize(query);
    if let Some(alias) = find(&query) {
        return Some(alias);
    }
    // "рок-музыку", "музыку в стиле джаз", "чарт рок-музыки".
    let mut stripped = query;
    loop {
        let before = stripped.clone();
        for prefix in ["музыку ", "музыка ", "жанр ", "в стиле "] {
            if let Some(rest) = stripped.strip_prefix(prefix) {
                stripped = rest.trim().to_string();
            }
        }
        for suffix in [" музыку", " музыка", " музыки", " песни", " трек", " треки"] {
            if let Some(rest) = stripped.strip_suffix(suffix) {
                stripped = rest.trim().to_string();
            }
        }
        if stripped == before {
            break;
        }
    }
    find(&stripped)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requested_title_beats_a_popular_collaboration() {
        let tracks = vec![
            Track {
                id: "1".into(),
                title: "Sweetest Pie".into(),
                artist: "Megan Thee Stallion & Dua Lipa".into(),
                duration: 0.,
            },
            Track {
                id: "2".into(),
                title: "Go Easy".into(),
                artist: "Dua Lipa".into(),
                duration: 0.,
            },
        ];
        assert_eq!(best_track("dua lipa go easy", &tracks).unwrap().id, "2");
        assert_eq!(best_track("sweetest pie", &tracks).unwrap().id, "1");
        assert_eq!(best_track("go easy", &tracks).unwrap().id, "2");
    }
    #[test]
    fn uploaded_file_is_not_a_catalog_track() {
        assert!(
            Track::parse(&json!({"type":"library-songs","id":"i.local","attributes":{}})).is_none()
        );
    }
    #[test]
    fn library_uses_catalog_id() {
        assert_eq!(
            Track::parse(
                &json!({"type":"library-songs","attributes":{"playParams":{"catalogId":"12"}}})
            )
            .unwrap()
            .id,
            "12"
        );
    }
    #[test]
    fn normalization_handles_cyrillic() {
        assert_eq!(normalize("Ёлка — LIVE"), "елка live");
    }

    fn song(
        id: &str,
        name: &str,
        artist: &str,
        date: &str,
        master: bool,
        lyrics: bool,
    ) -> Value {
        json!({
            "id": id,
            "type": "songs",
            "attributes": {
                "name": name,
                "artistName": artist,
                "releaseDate": date,
                "isAppleDigitalMaster": master,
                "hasLyrics": lyrics
            }
        })
    }

    #[test]
    fn lyrics_pick_the_original_over_a_title_matching_cover() {
        let songs = vec![
            song(
                "1",
                "Hello From the Other Side",
                "Jennifer Henderson",
                "2015-11-11",
                false,
                true,
            ),
            song("2", "Hello", "Adele", "2015-10-23", true, true),
            song("3", "Hello", "Adele", "2015-10-23", true, true),
        ];
        let track = lyrics_track(&songs).unwrap();
        assert_eq!(track.id, "2");
        assert_eq!(track.artist, "Adele");
    }

    #[test]
    fn lyrics_keep_the_first_master_for_an_original() {
        let songs = vec![
            song("1", "Africa", "Toto", "1982-10-01", true, true),
            song("2", "Africa", "Alan Whole", "2020-01-01", false, true),
        ];
        assert_eq!(lyrics_track(&songs).unwrap().id, "1");
    }

    #[test]
    fn smart_mode_prefers_a_master_title_and_falls_back_to_lyrics() {
        let songs = vec![
            song(
                "1",
                "Hello From the Other Side",
                "Jennifer Henderson",
                "2015-11-11",
                false,
                true,
            ),
            song("2", "Hello", "Adele", "2015-10-23", true, true),
        ];
        assert!(smart_track("hello from the other side", &songs).is_none());
        assert_eq!(lyrics_track(&songs).unwrap().id, "2");

        let africa = vec![
            song("3", "Africa", "Toto", "1982-10-01", true, true),
            song("4", "Africa", "Some Cover", "2020-01-01", false, true),
        ];
        assert_eq!(smart_track("Africa", &africa).unwrap().id, "3");
    }

    #[test]
    fn lyrics_skip_results_without_lyrics() {
        let songs = vec![
            song("1", "Hello", "Nobody", "2010-01-01", true, false),
            song("2", "Hello", "Adele", "2015-10-23", true, true),
        ];
        assert_eq!(lyrics_track(&songs).unwrap().id, "2");
    }
}

#[cfg(test)]
mod priority_tests {
    use super::*;
    #[tokio::test]
    async fn slow_request_does_not_serialize_other_network_responses() {
        let gate = Arc::new(Mutex::new(
            tokio::time::Instant::now() - Duration::from_secs(1),
        ));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let first_gate = gate.clone();
        let first = tokio::spawn(async move {
            paced(&first_gate, async {
                let _ = started_tx.send(());
                let _ = release_rx.await;
            })
            .await;
        });
        started_rx.await.unwrap();
        let at = tokio::time::Instant::now();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), paced(&gate, async { 42 }))
                .await
                .unwrap(),
            42
        );
        assert!(at.elapsed() >= Duration::from_millis(250));
        assert!(!first.is_finished());
        let _ = release_tx.send(());
        first.await.unwrap();
    }
    #[tokio::test]
    async fn cancelled_prefetch_removes_partial_files() {
        let directory =
            std::env::temp_dir().join(format!("apple-prefetch-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir(&directory).await.unwrap();
        let input = directory.join("12.download");
        let output = directory.join("12.part.m4a");
        tokio::fs::write(&input, b"partial").await.unwrap();
        tokio::fs::write(&output, b"partial").await.unwrap();
        let (first, second) = (input.clone(), output.clone());
        let (tx, rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _temporary = TemporaryAudio {
                input: first,
                output: second,
            };
            let _ = tx.send(());
            std::future::pending::<()>().await;
        });
        rx.await.unwrap();
        task.abort();
        let _ = task.await;
        assert!(!input.exists() && !output.exists());
        tokio::fs::remove_dir(directory).await.unwrap();
    }
}

#[cfg(test)]
mod browse_tests {
    use super::*;
    #[test]
    fn genre_names_in_russian_and_english() {
        assert_eq!(genre_alias("рок").unwrap().0, "Rock");
        assert_eq!(genre_alias("Рок-музыку").unwrap().0, "Rock");
        assert_eq!(genre_alias("хип-хоп").unwrap().0, "Hip-Hop/Rap");
        assert_eq!(genre_alias("классическую музыку").unwrap().0, "Classical");
        assert_eq!(genre_alias("K-Pop").unwrap().0, "K-Pop");
        assert_eq!(genre_alias("соул").unwrap().0, "R&B/Soul");
        assert_eq!(genre_alias("шансон"), None);
    }
    #[test]
    fn station_scoring_prefers_the_plain_station() {
        let stations = vec![
            Station {
                id: "ra.1".into(),
                name: "Rock in Spanish Station".into(),
                live: false,
            },
            Station {
                id: "ra.2".into(),
                name: "Rock & Alternative".into(),
                live: true,
            },
            Station {
                id: "ra.3".into(),
                name: "Rock Station".into(),
                live: false,
            },
            Station {
                id: "ra.4".into(),
                name: "Classic Rock Station".into(),
                live: false,
            },
        ];
        assert_eq!(best_station("рок", &stations).unwrap().id, "ra.3");
        assert_eq!(best_station("Rock", &stations).unwrap().id, "ra.3");
        assert!(
            station_score("Rock", "Rock Station")
                > station_score("Rock", "Rock in Spanish Station")
        );
        // Live stations can never be selected for track playback.
        assert!(!best_station("Rock & Alternative", &stations).unwrap().live);
    }
    #[test]
    fn station_ids_must_be_station_urls() {
        assert!(valid_station_id("ra.978194965"));
        assert!(valid_station_id("ra.u-4eb6"));
        assert!(!valid_station_id("978194965"));
        assert!(!valid_station_id("ra.https://evil"));
    }
    #[test]
    fn interleave_round_robins_and_drops_duplicates() {
        let track = |id: &str| Track {
            id: id.into(),
            title: id.into(),
            artist: String::new(),
            duration: 0.,
        };
        let merged = interleave(
            vec![vec![track("1"), track("3")], vec![track("2"), track("3")]],
            10,
        );
        assert_eq!(
            merged.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["1", "2", "3"]
        );
    }
}

//! TMDB 手动搜索与连通性自检：`POST /api/v1/video/tmdb/search`、`POST /api/v1/video/tmdb/test`
//! （迁移自 `routes/scrape.ts` 对应片段与 `tmdb.ts#parseTmdbQuery/resolveTmdbQuery/searchTmdb`）。

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Value, json};

use crate::discover_remote::{TmdbConfig, is_configured, tmdb_get};
use crate::video::scrape_settings::{tmdb_api_key_of, tmdb_config_of};

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn num_value(n: f64) -> Value {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        json!(n as i64)
    } else if n.is_finite() {
        json!(n)
    } else {
        json!(0)
    }
}

fn year_of(date: Option<&Value>) -> Value {
    let text = js_string(date);
    let b = text.as_bytes();
    if b.len() >= 4 && b[..4].iter().all(|c| c.is_ascii_digit()) {
        json!(text[..4].parse::<i64>().unwrap_or(0))
    } else {
        Value::Null
    }
}

fn first_non_null<'a>(r: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    for k in keys {
        if let Some(v) = r.get(*k)
            && !v.is_null()
        {
            return Some(v);
        }
    }
    None
}

fn str_trim(v: Option<&Value>) -> String {
    js_string(v).trim().to_string()
}

fn score_of(v: Option<&Value>) -> Value {
    let n = js_number(v);
    if n.is_finite() && n > 0.0 {
        num_value(n)
    } else {
        Value::Null
    }
}

fn candidate_full(r: &Value, media_type: &str) -> Value {
    let id_n = js_number(r.get("id"));
    let tmdb_id = if !id_n.is_finite() || id_n == 0.0 {
        0
    } else if id_n.fract() == 0.0 {
        id_n as i64
    } else {
        id_n.round() as i64
    };
    let title = str_trim(first_non_null(r, &["title", "name"]));
    let original = str_trim(first_non_null(r, &["original_title", "original_name"]));
    let date = first_non_null(r, &["release_date", "first_air_date"]);
    let score = score_of(r.get("vote_average"));
    let overview = str_trim(r.get("overview"));
    let poster = r
        .get("poster_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| Value::String(s.to_string()))
        .unwrap_or(Value::Null);
    let year = year_of(date);
    // 与响应 schema VideoTmdbCandidate 对齐（Fastify 响应序列化按 schema 字段输出，不含 popularity）。
    json!({
        "tmdbId": tmdb_id,
        "mediaType": media_type,
        "title": title,
        "originalTitle": original,
        "year": year,
        "score": score,
        "overview": overview,
        "posterPath": poster,
    })
}

fn candidate_of(data: &Value, media_type: &str) -> Option<Value> {
    let id = js_number(data.get("id"));
    if !id.is_finite() || id == 0.0 {
        return None;
    }
    Some(candidate_full(data, media_type))
}

fn to_candidates(payload: &Value, media_type: &str) -> Vec<Value> {
    let Some(results) = payload.get("results").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    results
        .iter()
        .take(20)
        .map(|r| candidate_full(r, media_type))
        .collect()
}

fn search_tmdb(
    cfg: &TmdbConfig,
    query: &str,
    media_type: &str,
    year: Option<i64>,
) -> Result<Vec<Value>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let mut params: Vec<(&str, String)> = vec![
        ("query", q.to_string()),
        ("include_adult", "false".to_string()),
    ];
    if let Some(y) = year
        && y > 1800
    {
        if media_type == "tv" {
            params.push(("first_air_date_year", y.to_string()));
        } else {
            params.push(("year", y.to_string()));
        }
    }
    let payload = tmdb_get(cfg, &format!("/search/{media_type}"), &params)?;
    Ok(to_candidates(&payload, media_type))
}

fn candidate_by_id(cfg: &TmdbConfig, id: i64, media_type: &str) -> Result<Option<Value>, String> {
    match tmdb_get(cfg, &format!("/{media_type}/{id}"), &[]) {
        Ok(data) => Ok(candidate_of(&data, media_type)),
        Err(msg) => {
            if msg.contains("HTTP 404") {
                Ok(None)
            } else {
                Err(msg)
            }
        }
    }
}

fn find_by_imdb(cfg: &TmdbConfig, imdb_id: &str, prefer: &str) -> Result<Vec<Value>, String> {
    let payload = tmdb_get(
        cfg,
        &format!("/find/{imdb_id}"),
        &[("external_source", "imdb_id".to_string())],
    )?;
    let pick = |key: &str, media_type: &str| -> Vec<Value> {
        let rows = payload
            .get(key)
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]);
        rows.iter()
            .take(3)
            .filter_map(|r| candidate_of(r, media_type))
            .collect()
    };
    let movies = pick("movie_results", "movie");
    let tvs = pick("tv_results", "tv");
    let mut out = Vec::new();
    if prefer == "tv" {
        out.extend(tvs);
        out.extend(movies);
    } else {
        out.extend(movies);
        out.extend(tvs);
    }
    Ok(out)
}

#[derive(Debug, PartialEq)]
enum QueryRef {
    Text(String),
    Imdb(String),
    Id {
        tmdb_id: i64,
        media_type: Option<&'static str>,
    },
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn parse_digits_prefix(b: &[u8], start: usize, max: usize) -> Option<(i64, usize)> {
    let mut i = start;
    while i < b.len() && b[i].is_ascii_digit() && i - start < max {
        i += 1;
    }
    let n = i - start;
    if n == 0 {
        return None;
    }
    let text = std::str::from_utf8(&b[start..i]).ok()?;
    Some((text.parse::<i64>().ok()?, i))
}

fn find_imdb(q: &str) -> Option<String> {
    let b = q.as_bytes();
    let mut i = 0usize;
    while i + 1 < b.len() {
        if (b[i] == b't' || b[i] == b'T')
            && (b[i + 1] == b't' || b[i + 1] == b'T')
            && (i == 0 || !is_word_byte(b[i - 1]))
        {
            // 6..=10 位数字且后面是词边界
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_digit() && j - (i + 2) <= 10 {
                j += 1;
            }
            let n = j - (i + 2);
            if (6..=10).contains(&n) && (j == b.len() || !is_word_byte(b[j])) {
                return Some(q[i..j].to_ascii_lowercase());
            }
        }
        i += 1;
    }
    None
}

fn find_link(q: &str) -> Option<(i64, Option<&'static str>)> {
    let b = q.as_bytes();
    let starts_ci = |i: usize, pat: &[u8]| -> bool {
        b.len() >= i + pat.len() && b[i..i + pat.len()].eq_ignore_ascii_case(pat)
    };
    let mut i = 0usize;
    while i < b.len() {
        let (tag_len, media): (usize, Option<&'static str>) = if starts_ci(i, b"movie/") {
            (5usize, Some("movie"))
        } else if starts_ci(i, b"tv/") {
            (2usize, Some("tv"))
        } else {
            i += 1;
            continue;
        };
        if i > 0 && is_word_byte(b[i - 1]) {
            i += 1;
            continue;
        }
        let digits_start = i + tag_len + 1;
        if let Some((id, end)) = parse_digits_prefix(b, digits_start, 9)
            && (end == b.len() || !is_word_byte(b[end]))
        {
            return Some((id, media));
        }
        i += 1;
    }
    None
}

fn parse_prefix(q: &str) -> Option<(i64, Option<&'static str>)> {
    let low = q.to_ascii_lowercase();
    let (tag_len, media): (usize, Option<&'static str>) = if low.starts_with("tmdb") {
        (4, None)
    } else if low.starts_with("movie") {
        (5, Some("movie"))
    } else if low.starts_with("tv") {
        (2, Some("tv"))
    } else {
        return None;
    };
    let rest = &q[tag_len..];
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(':').or_else(|| rest.strip_prefix('：'))?;
    let rest = rest.trim_start();
    if rest.is_empty() || rest.len() > 9 || !rest.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((rest.parse::<i64>().ok()?, media))
}

fn parse_tmdb_query(raw: &str) -> QueryRef {
    let q = raw.trim();
    if q.is_empty() {
        return QueryRef::Text(String::new());
    }
    if let Some(imdb) = find_imdb(q) {
        return QueryRef::Imdb(imdb);
    }
    if let Some((id, media)) = find_link(q) {
        return QueryRef::Id {
            tmdb_id: id,
            media_type: media,
        };
    }
    if let Some((id, media)) = parse_prefix(q) {
        return QueryRef::Id {
            tmdb_id: id,
            media_type: media,
        };
    }
    if q.len() <= 9 && !q.is_empty() && q.bytes().all(|c| c.is_ascii_digit()) {
        return QueryRef::Id {
            tmdb_id: q.parse::<i64>().unwrap_or(0),
            media_type: None,
        };
    }
    QueryRef::Text(q.to_string())
}

fn resolve_tmdb_query(
    cfg: &TmdbConfig,
    raw: &str,
    media_type: &str,
    year: Option<i64>,
) -> Result<Vec<Value>, String> {
    match parse_tmdb_query(raw) {
        QueryRef::Text(q) => search_tmdb(cfg, &q, media_type, year),
        QueryRef::Imdb(imdb) => find_by_imdb(cfg, &imdb, media_type),
        QueryRef::Id {
            tmdb_id,
            media_type: parsed_media,
        } => {
            let types: Vec<&str> = match parsed_media {
                Some(t) => vec![t],
                None => {
                    if media_type == "tv" {
                        vec!["tv", "movie"]
                    } else {
                        vec!["movie", "tv"]
                    }
                }
            };
            for t in types {
                if let Some(hit) = candidate_by_id(cfg, tmdb_id, t)? {
                    return Ok(vec![hit]);
                }
            }
            if parsed_media.is_none() {
                return search_tmdb(cfg, raw.trim(), media_type, year);
            }
            Ok(Vec::new())
        }
    }
}

async fn tmdb_search(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let q = js_string(body.get("q")).trim().to_string();
    if q.is_empty() {
        return error_response(&ApiError::code(ErrorCode::BadRequest, "q required"), &rid);
    }
    let cfg = tmdb_config_of(&state);
    if !is_configured(&cfg) {
        return json_ok(json!({ "items": [], "configured": false }));
    }
    let media = if body.get("mediaType").and_then(|v| v.as_str()) == Some("tv") {
        "tv"
    } else {
        "movie"
    };
    let year = body.get("year").and_then(|v| v.as_i64());
    let res = tokio::task::spawn_blocking(move || resolve_tmdb_query(&cfg, &q, media, year)).await;
    match res {
        Ok(Ok(items)) => json_ok(json!({ "items": items, "configured": true })),
        Ok(Err(e)) => internal(&rid, e),
        Err(e) => internal(&rid, e),
    }
}

async fn tmdb_test(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let input_key = js_string(body.get("apiKey")).trim().to_string();
    let key = if input_key.is_empty() {
        tmdb_api_key_of(&state)
    } else {
        input_key
    };
    if key.is_empty() {
        return json_ok(json!({
            "ok": false,
            "message": "未配置 TMDB API Key",
            "latencyMs": 0,
        }));
    }
    let mut cfg = tmdb_config_of(&state);
    cfg.api_key = key;
    let started = Instant::now();
    let res = tokio::task::spawn_blocking(move || tmdb_get(&cfg, "/movie/550", &[])).await;
    let latency_ms = started.elapsed().as_millis() as i64;
    match res {
        Ok(Ok(r)) => {
            let title = js_string(r.get("title")).trim().to_string();
            let message = if title.is_empty() {
                "连接成功".to_string()
            } else {
                format!("连接成功：{title}")
            };
            json_ok(json!({ "ok": true, "message": message, "latencyMs": latency_ms }))
        }
        Ok(Err(msg)) => {
            let low = msg.to_ascii_lowercase();
            let unauthorized =
                low.contains("401") || low.contains("unauthorized") || low.contains("api key");
            let message = if unauthorized {
                "Key 无效或被拒绝（401）".to_string()
            } else {
                format!("连接失败：{msg}")
            };
            json_ok(json!({ "ok": false, "message": message, "latencyMs": latency_ms }))
        }
        Err(e) => internal(&rid, e),
    }
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/tmdb/search", post(tmdb_search))
        .route("/api/v1/video/tmdb/test", post(tmdb_test))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tmdb_query_cases() {
        assert_eq!(parse_tmdb_query("  "), QueryRef::Text(String::new()));
        assert_eq!(
            parse_tmdb_query("Hello World"),
            QueryRef::Text("Hello World".into())
        );
        assert_eq!(
            parse_tmdb_query("https://www.imdb.com/title/tt0137523/"),
            QueryRef::Imdb("tt0137523".into())
        );
        assert_eq!(
            parse_tmdb_query("https://www.themoviedb.org/tv/1399-game"),
            QueryRef::Id {
                tmdb_id: 1399,
                media_type: Some("tv")
            }
        );
        assert_eq!(
            parse_tmdb_query("movie:550"),
            QueryRef::Id {
                tmdb_id: 550,
                media_type: Some("movie")
            }
        );
        assert_eq!(
            parse_tmdb_query("TMDB：123"),
            QueryRef::Id {
                tmdb_id: 123,
                media_type: None
            }
        );
        assert_eq!(
            parse_tmdb_query("1984"),
            QueryRef::Id {
                tmdb_id: 1984,
                media_type: None
            }
        );
        assert_eq!(
            parse_tmdb_query("tt12345"),
            QueryRef::Text("tt12345".into())
        );
        // 非 \b 前缀（前面是单词字符）不认链接
        assert_eq!(
            parse_tmdb_query("xmovie/550"),
            QueryRef::Text("xmovie/550".into())
        );
    }

    #[test]
    fn candidate_mapping_cases() {
        let data = json!({
            "id": 550,
            "title": " Fight Club ",
            "original_title": null,
            "original_name": " Orig ",
            "release_date": "1999-10-15",
            "first_air_date": "2000-01-01",
            "vote_average": 8.4,
            "overview": null,
            "poster_path": "/p.jpg",
            "popularity": 99.5
        });
        let c = candidate_full(&data, "movie");
        assert_eq!(c["tmdbId"], 550);
        assert_eq!(c["title"], "Fight Club");
        assert_eq!(c["originalTitle"], "Orig");
        assert_eq!(c["year"], 1999);
        assert_eq!(c["score"], 8.4);
        assert_eq!(c["overview"], "");
        assert_eq!(c["posterPath"], "/p.jpg");
        assert!(c.get("popularity").is_none());
        let payload = json!({ "results": [
            { "id": 0, "title": "Zero" },
            { "id": 2, "name": "Two", "first_air_date": "abc", "vote_average": 0, "poster_path": "" }
        ]});
        let list = to_candidates(&payload, "tv");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["tmdbId"], 0);
        assert_eq!(list[1]["title"], "Two");
        assert_eq!(list[1]["year"], Value::Null);
        assert_eq!(list[1]["score"], Value::Null);
        assert_eq!(list[1]["posterPath"], Value::Null);
        assert!(candidate_of(&json!({ "id": 0 }), "movie").is_none());
    }
}

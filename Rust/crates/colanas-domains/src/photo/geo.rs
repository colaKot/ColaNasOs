//! photo 地理辅助：geohash 编码/解码与 GeoNames 最近地名（对齐 `photo/geo/{geohash,places}.ts`）。
use std::sync::{LazyLock, Mutex};

use rusqlite::{Connection, OpenFlags};

const BASE32: &[u8; 32] = b"0123456789bcdefghjkmnpqrstuvwxyz";
const MAX_DISTANCE_KM: f64 = 30.0;

pub fn lat_bits_of(precision: i32) -> i32 {
    (5 * precision) / 2
}

pub fn lng_bits_of(precision: i32) -> i32 {
    (5 * precision + 1) / 2
}

fn cell_size_of(precision: i32) -> (f64, f64) {
    (
        180.0 / 2f64.powi(lat_bits_of(precision)),
        360.0 / 2f64.powi(lng_bits_of(precision)),
    )
}

fn encode_indices(lat_idx: i64, lng_idx: i64, precision: i32) -> String {
    let lat_bits = lat_bits_of(precision);
    let lng_bits = lng_bits_of(precision);
    let total = 5 * precision;
    let mut out = String::new();
    let mut acc: i32 = 0;
    let mut used: i32 = 0;
    for i in 0..total {
        let bit = if i % 2 == 0 {
            let pos = lng_bits - 1 - i / 2;
            ((lng_idx >> pos) & 1) as i32
        } else {
            let pos = lat_bits - 1 - i / 2;
            ((lat_idx >> pos) & 1) as i32
        };
        acc = (acc << 1) | bit;
        used += 1;
        if used == 5 {
            out.push(BASE32[acc as usize] as char);
            acc = 0;
            used = 0;
        }
    }
    out
}

pub fn encode(lat: f64, lng: f64, precision: i32) -> String {
    if !lat.is_finite() || !lng.is_finite() || !(1..=12).contains(&precision) {
        return String::new();
    }
    let lat_bits = lat_bits_of(precision);
    let lng_bits = lng_bits_of(precision);
    let (cell_lat, cell_lng) = cell_size_of(precision);
    let max_lat = (1i64 << lat_bits) - 1;
    let max_lng = (1i64 << lng_bits) - 1;
    let lat_idx = (((lat + 90.0) / cell_lat).floor() as i64).clamp(0, max_lat);
    let lng_idx = (((lng + 180.0) / cell_lng).floor() as i64).clamp(0, max_lng);
    encode_indices(lat_idx, lng_idx, precision)
}

pub fn decode_center(hash: &str) -> Option<(f64, f64)> {
    let text = hash.trim().to_lowercase();
    if text.is_empty() {
        return None;
    }
    let (mut min_lat, mut max_lat) = (-90.0, 90.0);
    let (mut min_lng, mut max_lng) = (-180.0, 180.0);
    for (i, ch) in text.chars().enumerate() {
        let idx = BASE32.iter().position(|&b| b as char == ch)? as i32;
        for bit in (0..=4).rev() {
            let on = (idx >> bit) & 1;
            if (i as i32 * 5 + (4 - bit)) % 2 == 0 {
                let mid = (min_lng + max_lng) / 2.0;
                if on == 1 {
                    min_lng = mid;
                } else {
                    max_lng = mid;
                }
            } else {
                let mid = (min_lat + max_lat) / 2.0;
                if on == 1 {
                    min_lat = mid;
                } else {
                    max_lat = mid;
                }
            }
        }
    }
    Some(((min_lat + max_lat) / 2.0, (min_lng + max_lng) / 2.0))
}

pub fn haversine_km(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    let r = 6371.0;
    let d_lat = (lat2 - lat1) * std::f64::consts::PI / 180.0;
    let d_lng = (lng2 - lng1) * std::f64::consts::PI / 180.0;
    let a = (d_lat / 2.0).sin().powi(2)
        + (lat1 * std::f64::consts::PI / 180.0).cos()
            * (lat2 * std::f64::consts::PI / 180.0).cos()
            * (d_lng / 2.0).sin().powi(2);
    2.0 * r * a.sqrt().min(1.0).asin()
}

static GEO_DB: LazyLock<Mutex<Option<Connection>>> = LazyLock::new(|| {
    let mut files: Vec<String> = Vec::new();
    if let Ok(env) = std::env::var("COLANAS_GEONAMES") {
        let t = env.trim();
        if !t.is_empty() {
            files.push(t.to_string());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        files.push(
            cwd.join("vendor")
                .join("geo")
                .join("geonames.sqlite")
                .to_string_lossy()
                .to_string(),
        );
        files.push(
            cwd.join("data")
                .join("geonames.sqlite")
                .to_string_lossy()
                .to_string(),
        );
    }
    let mut conn = None;
    for file in files {
        if !std::path::Path::new(&file).exists() {
            continue;
        }
        if let Ok(c) = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY) {
            let _ = c.busy_timeout(std::time::Duration::from_millis(2000));
            conn = Some(c);
            break;
        }
    }
    Mutex::new(conn)
});

fn nearest_place_info(
    geohash: &str,
    lat: Option<f64>,
    lng: Option<f64>,
    locale: &str,
) -> Option<String> {
    let hash: String = geohash.trim().to_lowercase().chars().take(8).collect();
    if hash.is_empty() {
        return None;
    }
    let has_point = lat.is_some_and(|v| v.is_finite() && v.abs() <= 90.0)
        && lng.is_some_and(|v| v.is_finite() && v.abs() <= 180.0)
        && !(lat.unwrap_or(0.0) == 0.0 && lng.unwrap_or(0.0) == 0.0);
    let lang_text = locale.trim();
    let lang = if lang_text.is_empty() {
        "zh".to_string()
    } else {
        let first = lang_text
            .split(['-', '_'])
            .next()
            .unwrap_or("")
            .to_lowercase();
        if first.is_empty() {
            "zh".to_string()
        } else {
            first
        }
    };
    let guard = GEO_DB.lock().ok()?;
    let conn = guard.as_ref()?;
    let hlen = hash.chars().count().min(8);
    for len in (3..=hlen).rev() {
        let column = match len {
            3 => "geohash3",
            4 => "geohash4",
            5 => "geohash5",
            6 => "geohash6",
            7 => "geohash7",
            8 => "geohash",
            _ => continue,
        };
        let prefix: String = hash.chars().take(len).collect();
        let (t_lat, t_lng) = if has_point {
            (lat.unwrap_or(0.0), lng.unwrap_or(0.0))
        } else {
            match decode_center(&prefix) {
                Some(c) => c,
                None => continue,
            }
        };
        let lng_weight = (t_lat * std::f64::consts::PI / 180.0).cos().powi(2);
        let sql = format!(
            "SELECT COALESCE(i_req.name, i_def.name) AS local_name,
                    COALESCE(i_en.name, i_def.name, i_req.name) AS en_name,
                    g.country_code AS country_code,
                    g.latitude AS latitude,
                    g.longitude AS longitude
               FROM geonames g
               LEFT JOIN geoname_i18n i_req ON i_req.geonameid = g.geonameid AND i_req.lang = ?1
               LEFT JOIN geoname_i18n i_en  ON i_en.geonameid  = g.geonameid AND i_en.lang  = 'en'
               LEFT JOIN geoname_i18n i_def ON i_def.geonameid = g.geonameid AND i_def.lang = 'und'
              WHERE g.{column} = ?2
              ORDER BY (g.latitude - ?3) * (g.latitude - ?3)
                     + (g.longitude - ?5) * (g.longitude - ?5) * ?7
              LIMIT 5"
        );
        let mut st = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(_) => return None,
        };
        let mapped = match st.query_map(
            rusqlite::params![lang, prefix, t_lat, t_lat, t_lng, t_lng, lng_weight],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                    r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                ))
            },
        ) {
            Ok(m) => m,
            Err(_) => return None,
        };
        let mut rows = Vec::new();
        for r in mapped.flatten() {
            rows.push(r);
        }
        if rows.is_empty() {
            continue;
        }
        let mut rejected = false;
        for (local_raw, en_raw, r_lat, r_lng) in rows {
            let local_name = local_raw.unwrap_or_default().trim().to_string();
            let en_name = en_raw.unwrap_or_default().trim().to_string();
            if local_name.is_empty() && en_name.is_empty() {
                continue;
            }
            let d_km = haversine_km(t_lat, t_lng, r_lat, r_lng);
            if d_km.is_finite() && d_km > MAX_DISTANCE_KM {
                rejected = true;
                break;
            }
            let name = if lang == "zh" {
                if local_name
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fa5}').contains(&c))
                {
                    local_name
                } else {
                    String::new()
                }
            } else if !local_name.is_empty() {
                local_name
            } else {
                en_name
            };
            if !name.is_empty() {
                return Some(name);
            }
        }
        if rejected {
            break;
        }
    }
    None
}

pub fn nearest_place_name(
    geohash: &str,
    lat: Option<f64>,
    lng: Option<f64>,
    locale: &str,
) -> String {
    nearest_place_info(geohash, lat, lng, locale).unwrap_or_default()
}

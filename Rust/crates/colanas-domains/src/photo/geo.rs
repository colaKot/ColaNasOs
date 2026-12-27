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

pub fn nearest_place_info(
    geohash: &str,
    lat: Option<f64>,
    lng: Option<f64>,
    locale: &str,
) -> Option<(String, String)> {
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
                    r.get::<_, Option<String>>(2)?,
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
        for (local_raw, en_raw, country_raw, r_lat, r_lng) in rows {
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
                return Some((name, country_raw.unwrap_or_default().trim().to_uppercase()));
            }
        }
        if rejected {
            break;
        }
    }
    None
}

pub fn places_available() -> bool {
    GEO_DB.lock().map(|g| g.is_some()).unwrap_or(false)
}

pub fn precision_for_bounds(lat_span: f64, lng_span: f64, cell_target: f64) -> i32 {
    let target = {
        let t = if cell_target.is_finite() && cell_target.trunc() != 0.0 {
            cell_target.trunc()
        } else {
            600.0
        };
        t.max(1.0)
    };
    if !lat_span.is_finite() || !lng_span.is_finite() {
        return 2;
    }
    for p in (3..=7).rev() {
        let (cell_lat, cell_lng) = cell_size_of(p);
        let cells = (lat_span / cell_lat + 1.0).ceil() * (lng_span / cell_lng + 1.0).ceil();
        if cells <= target {
            return p;
        }
    }
    2
}

pub fn covering_cells(
    min_lat: f64,
    min_lng: f64,
    max_lat: f64,
    max_lng: f64,
    precision: i32,
) -> Result<Vec<String>, ()> {
    if !(1..=7).contains(&precision) {
        return Err(());
    }
    let (cell_lat, cell_lng) = cell_size_of(precision);
    let lat_bits = lat_bits_of(precision);
    let lng_bits = lng_bits_of(precision);
    let max_lat_idx = (1i64 << lat_bits) - 1;
    let max_lng_idx = (1i64 << lng_bits) - 1;
    let lat_start = (((min_lat + 90.0) / cell_lat).floor() as i64).clamp(0, max_lat_idx);
    let lat_end = (((max_lat + 90.0) / cell_lat).floor() as i64).clamp(0, max_lat_idx);
    let lng_start = (((min_lng + 180.0) / cell_lng).floor() as i64).clamp(0, max_lng_idx);
    let lng_end = (((max_lng + 180.0) / cell_lng).floor() as i64).clamp(0, max_lng_idx);
    let rows = lat_end - lat_start + 1;
    let cols = lng_end - lng_start + 1;
    if rows * cols > 1_000_000 {
        return Err(());
    }
    let mut out = Vec::new();
    for li in lat_start..=lat_end {
        for gi in lng_start..=lng_end {
            out.push(encode_indices(li, gi, precision));
        }
    }
    Ok(out)
}

fn country_name_zh(code: &str) -> String {
    let key = code.trim().to_uppercase();
    if key.is_empty() {
        return String::new();
    }
    let name = match key.as_str() {
        "CN" => "中国",
        "HK" => "中国香港",
        "MO" => "中国澳门",
        "TW" => "中国台湾",
        "JP" => "日本",
        "KR" => "韩国",
        "KP" => "朝鲜",
        "SG" => "新加坡",
        "MY" => "马来西亚",
        "ID" => "印度尼西亚",
        "TH" => "泰国",
        "VN" => "越南",
        "PH" => "菲律宾",
        "KH" => "柬埔寨",
        "LA" => "老挝",
        "MM" => "缅甸",
        "BN" => "文莱",
        "IN" => "印度",
        "NP" => "尼泊尔",
        "BT" => "不丹",
        "LK" => "斯里兰卡",
        "MV" => "马尔代夫",
        "PK" => "巴基斯坦",
        "BD" => "孟加拉国",
        "MN" => "蒙古",
        "KZ" => "哈萨克斯坦",
        "RU" => "俄罗斯",
        "US" => "美国",
        "CA" => "加拿大",
        "MX" => "墨西哥",
        "BR" => "巴西",
        "AR" => "阿根廷",
        "CL" => "智利",
        "PE" => "秘鲁",
        "GB" => "英国",
        "IE" => "爱尔兰",
        "FR" => "法国",
        "DE" => "德国",
        "IT" => "意大利",
        "ES" => "西班牙",
        "PT" => "葡萄牙",
        "NL" => "荷兰",
        "BE" => "比利时",
        "CH" => "瑞士",
        "AT" => "奥地利",
        "SE" => "瑞典",
        "NO" => "挪威",
        "DK" => "丹麦",
        "FI" => "芬兰",
        "IS" => "冰岛",
        "PL" => "波兰",
        "CZ" => "捷克",
        "HU" => "匈牙利",
        "GR" => "希腊",
        "TR" => "土耳其",
        "AE" => "阿联酋",
        "SA" => "沙特阿拉伯",
        "IL" => "以色列",
        "EG" => "埃及",
        "ZA" => "南非",
        "AU" => "澳大利亚",
        "NZ" => "新西兰",
        "FJ" => "斐济",
        "GU" => "关岛",
        _ => "",
    };
    name.to_string()
}

struct ChinaDivision {
    adcode: i64,
    name: String,
    level: String,
    parent: Option<i64>,
    parent_name: String,
    lat: f64,
    lng: f64,
    bbox: Option<[f64; 4]>,
}

struct ChinaData {
    items: Vec<ChinaDivision>,
    districts: Vec<usize>,
    cities: Vec<usize>,
    by_code: std::collections::HashMap<i64, usize>,
}

static CHINA_DATA: LazyLock<Option<ChinaData>> = LazyLock::new(|| {
    let mut files: Vec<String> = Vec::new();
    if let Ok(env) = std::env::var("COLANAS_CHINA_DIVISIONS") {
        let t = env.trim();
        if !t.is_empty() {
            files.push(t.to_string());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        files.push(
            cwd.join("vendor")
                .join("geo")
                .join("china-divisions.json")
                .to_string_lossy()
                .to_string(),
        );
        files.push(
            cwd.join("data")
                .join("china-divisions.json")
                .to_string_lossy()
                .to_string(),
        );
    }
    for file in files {
        if !std::path::Path::new(&file).exists() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&file) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let Some(arr) = val.get("items").and_then(|v| v.as_array()) else {
            continue;
        };
        if arr.is_empty() {
            continue;
        }
        let mut items = Vec::with_capacity(arr.len());
        for it in arr {
            let adcode = it.get("adcode").and_then(|v| v.as_i64()).unwrap_or(0);
            let name = it
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let level = it
                .get("level")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let parent = it.get("parent").and_then(|v| v.as_i64());
            let parent_name = it
                .get("parentName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let lat = it.get("lat").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let lng = it.get("lng").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let bbox = it.get("bbox").and_then(|v| v.as_array()).and_then(|a| {
                if a.len() == 4 {
                    Some([
                        a[0].as_f64()?,
                        a[1].as_f64()?,
                        a[2].as_f64()?,
                        a[3].as_f64()?,
                    ])
                } else {
                    None
                }
            });
            items.push(ChinaDivision {
                adcode,
                name,
                level,
                parent,
                parent_name,
                lat,
                lng,
                bbox,
            });
        }
        let mut by_code = std::collections::HashMap::new();
        for (i, it) in items.iter().enumerate() {
            by_code.insert(it.adcode, i);
        }
        let districts = items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.level == "district")
            .map(|(idx, _)| idx)
            .collect();
        let cities = items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.level == "city")
            .map(|(idx, _)| idx)
            .collect();
        return Some(ChinaData {
            items,
            districts,
            cities,
            by_code,
        });
    }
    None
});

fn in_bbox(bbox: &Option<[f64; 4]>, lat: f64, lng: f64) -> bool {
    match bbox {
        Some(b) => lng >= b[0] && lng <= b[2] && lat >= b[1] && lat <= b[3],
        None => false,
    }
}

fn to_china_location(data: &ChinaData, item: &ChinaDivision) -> (String, String, String) {
    let parent = item.parent.and_then(|p| data.by_code.get(&p));
    let mut province = item.parent_name.clone();
    let mut city = item.parent_name.clone();
    if let Some(pidx) = parent {
        let p = &data.items[*pidx];
        if p.level == "city" {
            city = p.name.clone();
            province = p.parent_name.clone();
        } else {
            province = p.name.clone();
            city = p.name.clone();
        }
    }
    let district = if item.level == "district" {
        item.name.clone()
    } else {
        String::new()
    };
    (province, city, district)
}

pub fn locate_in_china(lat: f64, lng: f64) -> Option<(String, String, String)> {
    let Some(data) = CHINA_DATA.as_ref() else {
        return None;
    };
    if !lat.is_finite()
        || !lng.is_finite()
        || lat.abs() > 90.0
        || lng.abs() > 180.0
        || (lat == 0.0 && lng == 0.0)
    {
        return None;
    }
    let mut best: Option<usize> = None;
    let mut best_km = f64::INFINITY;
    for &idx in &data.districts {
        let item = &data.items[idx];
        if !in_bbox(&item.bbox, lat, lng) {
            continue;
        }
        let km = haversine_km(lat, lng, item.lat, item.lng);
        if km < best_km {
            best = Some(idx);
            best_km = km;
        }
    }
    if best.is_none() {
        for &idx in &data.cities {
            let item = &data.items[idx];
            let km = haversine_km(lat, lng, item.lat, item.lng);
            if km < best_km {
                best = Some(idx);
                best_km = km;
            }
        }
    }
    if best.is_none() && !data.districts.is_empty() {
        for &idx in &data.districts {
            let item = &data.items[idx];
            let km = haversine_km(lat, lng, item.lat, item.lng);
            if km < best_km {
                best = Some(idx);
                best_km = km;
            }
        }
    }
    let idx = best?;
    if best_km > 80.0 {
        return None;
    }
    Some(to_china_location(data, &data.items[idx]))
}

pub fn china_place_path(lat: f64, lng: f64) -> String {
    let Some((province, city, district)) = locate_in_china(lat, lng) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    for part in [province, city, district] {
        if part.is_empty() {
            continue;
        }
        if parts.last().is_some_and(|p| *p == part) {
            continue;
        }
        parts.push(part);
    }
    parts.join(" ")
}

pub fn describe_place(
    geohash: &str,
    lat: Option<f64>,
    lng: Option<f64>,
    locale: Option<&str>,
) -> String {
    if let (Some(la), Some(ln)) = (lat, lng) {
        let path = china_place_path(la, ln);
        if !path.is_empty() {
            return path;
        }
    }
    let Some((name, country)) = nearest_place_info(geohash, lat, lng, locale.unwrap_or("")) else {
        return String::new();
    };
    if country == "CN" {
        return name;
    }
    country_name_zh(&country)
}

pub fn nearest_place_name(
    geohash: &str,
    lat: Option<f64>,
    lng: Option<f64>,
    locale: &str,
) -> String {
    nearest_place_info(geohash, lat, lng, locale)
        .map(|x| x.0)
        .unwrap_or_default()
}

/// 省级 + 地级市清单（对齐 `listChinaRegions`）：`[{province, cities:[...]}]`。
pub fn list_china_regions() -> Vec<serde_json::Value> {
    let Some(data) = CHINA_DATA.as_ref() else {
        return Vec::new();
    };
    data.items
        .iter()
        .filter(|i| i.level == "province")
        .map(|p| {
            let cities: Vec<String> = data
                .items
                .iter()
                .filter(|i| i.level == "city" && i.parent == Some(p.adcode))
                .map(|i| i.name.clone())
                .collect();
            let cities = if cities.is_empty() {
                vec![p.name.clone()]
            } else {
                cities
            };
            serde_json::json!({"province": p.name, "cities": cities})
        })
        .collect()
}

/// 地名三元组（对齐 `journey/naming.ts` 的 `PlaceNames`）。
#[derive(Debug, Clone, Default)]
pub struct PlaceNames {
    pub name: String,
    pub city: String,
    pub province: String,
}

/// 对齐 `placeNamesOf(lat, lng, geohash5)`。
pub fn place_names_of(lat: f64, lng: f64, geohash5: &str) -> PlaceNames {
    if !lat.is_finite() || !lng.is_finite() || (lat == 0.0 && lng == 0.0) {
        return PlaceNames::default();
    }
    if let Some((province, city, district)) = locate_in_china(lat, lng) {
        let name = if !district.is_empty() {
            district
        } else if !city.is_empty() {
            city.clone()
        } else {
            province.clone()
        };
        let city_out = if !city.is_empty() {
            city
        } else {
            province.clone()
        };
        return PlaceNames {
            name,
            city: city_out,
            province,
        };
    }
    let country = describe_place(geohash5, Some(lat), Some(lng), Some("zh-CN"));
    if country.is_empty() {
        PlaceNames::default()
    } else {
        PlaceNames {
            name: country.clone(),
            city: String::new(),
            province: country,
        }
    }
}

/// 站点展示名：能到区就「市 · 区」，只到市就「市」，都没有就空串。
pub fn stop_label_of(p: &PlaceNames) -> String {
    if !p.name.is_empty() && !p.city.is_empty() && p.name != p.city {
        format!("{} · {}", p.city, p.name)
    } else if !p.name.is_empty() {
        p.name.clone()
    } else if !p.city.is_empty() {
        p.city.clone()
    } else {
        p.province.clone()
    }
}

/// 标题模板（六种形态，对齐 `tripTitleOf`）。
#[allow(clippy::too_many_arguments)]
pub fn trip_title_of(
    origin: &PlaceNames,
    destination: &PlaceNames,
    km: f64,
    days: i64,
    stops: i64,
    one_day: bool,
    same_city: bool,
    start_at: i64,
    local_offset: i64,
) -> String {
    let o = if !origin.city.is_empty() {
        origin.city.clone()
    } else {
        origin.name.clone()
    };
    let d = if !destination.city.is_empty() {
        destination.city.clone()
    } else {
        destination.name.clone()
    };
    if !o.is_empty() && !d.is_empty() && !same_city {
        return format!("{o} → {d}");
    }
    if !o.is_empty() && !d.is_empty() && km >= 80.0 {
        return format!("{o} → {d}");
    }
    if !o.is_empty() && one_day {
        return if !d.is_empty() && d != o {
            format!("{o} · {d}一日")
        } else {
            format!("{o} · 一日往返")
        };
    }
    if !o.is_empty() && stops <= 1 {
        return if !d.is_empty() && d != o {
            format!("{o} · {d}")
        } else {
            o
        };
    }
    if !o.is_empty() && !d.is_empty() {
        return format!("{o} · {d}");
    }
    if !o.is_empty() {
        return o;
    }
    let (y, m, day) = crate::photo::util::ymd_local(start_at, local_offset);
    format!("{y:04}-{m:02}-{day:02} · {days} 天")
}

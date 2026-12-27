//! 相册底图源配置（对齐 `photo/map.ts` 的 BUILTIN_TILE_SERVERS / tileServerById）。
use colanas_core::json_util::js_string;
use colanas_http::state::KernelState;
use serde_json::Value;

#[derive(Clone)]
pub struct TileServer {
    pub id: String,
    pub name: String,
    pub url: String,
    pub coordinate: String,
    pub max_level: i64,
}

pub fn builtin_tile_servers() -> Vec<TileServer> {
    vec![
        TileServer {
            id: "esri".into(),
            name: "Esri 卫星".into(),
            url: "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}".into(),
            coordinate: "WGS-84".into(),
            max_level: 19,
        },
        TileServer {
            id: "carto-dark".into(),
            name: "CARTO 深色".into(),
            url: "https://basemaps.cartocdn.com/dark_all/{z}/{x}/{y}.png".into(),
            coordinate: "WGS-84".into(),
            max_level: 19,
        },
        TileServer {
            id: "amap-vec".into(),
            name: "高德中文标注".into(),
            url: "https://webrd01.is.autonavi.com/appmaptile?lang=zh_cn&size=1&scale=1&style=8&x={x}&y={y}&z={z}".into(),
            coordinate: "GCJ-02".into(),
            max_level: 18,
        },
        TileServer {
            id: "amap-sat".into(),
            name: "高德卫星".into(),
            url: "https://webst01.is.autonavi.com/appmaptile?style=6&x={x}&y={y}&z={z}".into(),
            coordinate: "GCJ-02".into(),
            max_level: 18,
        },
        TileServer {
            id: "osm".into(),
            name: "OpenStreetMap".into(),
            url: "https://tile.openstreetmap.org/{z}/{x}/{y}.png".into(),
            coordinate: "WGS-84".into(),
            max_level: 19,
        },
    ]
}

pub fn default_tile_server() -> TileServer {
    builtin_tile_servers()
        .into_iter()
        .find(|s| s.id == "amap-vec")
        .unwrap()
}

fn obj_str(obj: &serde_json::Map<String, Value>, key: &str, default: &str) -> String {
    match obj.get(key) {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Null) | None | Some(Value::String(_)) => default.to_string(),
        Some(other) => js_string(Some(other)),
    }
}

fn merge_saved(mut base: TileServer, saved: &serde_json::Map<String, Value>) -> TileServer {
    if let Some(url) = saved.get("url").and_then(|v| v.as_str())
        && !url.is_empty()
    {
        base.url = url.to_string();
    }
    if let Some(c) = saved.get("coordinate")
        && !c.is_null()
    {
        base.coordinate = js_string(Some(c));
    }
    if let Some(n) = saved.get("maxLevel").and_then(|v| v.as_f64())
        && n.is_finite()
    {
        base.max_level = n as i64;
    }
    base.id = obj_str(saved, "id", "custom");
    base.name = obj_str(saved, "name", "自定义底图");
    base
}

pub fn current_tile_server(state: &KernelState) -> TileServer {
    let base = default_tile_server();
    if let Some(saved) = state.config.get("photo.map.tileServer")
        && let Some(obj) = saved.as_object()
        && obj
            .get("url")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty())
    {
        return merge_saved(base, obj);
    }
    base
}

pub fn tile_server_by_id(state: &KernelState, id: Option<&str>) -> Option<TileServer> {
    let id = id.unwrap_or("").trim();
    if id.is_empty() {
        return Some(current_tile_server(state));
    }
    if let Some(b) = builtin_tile_servers().into_iter().find(|s| s.id == id) {
        return Some(b);
    }
    if let Some(custom) = state.config.get("photo.map.tileServerCustom")
        && let Some(obj) = custom.as_object()
        && obj
            .get("url")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty())
    {
        let cid = obj_str(obj, "id", "custom");
        if cid == id {
            return Some(merge_saved(default_tile_server(), obj));
        }
    }
    None
}

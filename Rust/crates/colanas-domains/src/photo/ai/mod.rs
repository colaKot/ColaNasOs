//! photo AI 桥（P4-T2）：配置 / sidecar NDJSON / 人脸 / 向量 / 语义 / 视觉分析。
pub mod config;
pub mod faces;
pub mod photo_vector;
pub mod semantic;
pub mod settings;
pub mod sidecar;
pub mod vision;

pub async fn on_shutdown() {
    sidecar::stop_sidecar().await;
}
